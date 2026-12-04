"""Reproducible audio-only CLAP packages. Build tools never ship with SC Desk.

Python 3.12, torch 2.8.0 CPU, transformers 4.57.3, onnx 1.19.1,
onnxruntime 1.22.1, onnxconverter-common 1.16.0.
Run with --output .tools/wave-models. See docs/wave-models.md.
"""
import argparse
import hashlib
import json
import shutil
import time
from pathlib import Path

import numpy as np
import onnx
import onnxruntime as ort
import torch
from huggingface_hub import hf_hub_download
from onnxconverter_common import float16
from onnxruntime.quantization import QuantType, quantize_dynamic
from transformers import ClapAudioModelWithProjection, ClapFeatureExtractor

SOURCE = "laion/clap-htsat-unfused"
REVISION = "8fa0f1c6d0433df6e97c127f64b2a1d6c0dcda8a"


class Audio(torch.nn.Module):
    def __init__(self, model):
        super().__init__()
        self.model = model

    def forward(self, input_features):
        x = self.model(input_features=input_features).audio_embeds
        return torch.nn.functional.normalize(x, dim=-1)


def main():
    parser = argparse.ArgumentParser()
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument("--audio-dir", type=Path)
    args = parser.parse_args()
    out = args.output.resolve()
    out.mkdir(parents=True, exist_ok=True)
    torch.set_num_threads(2)
    print("Loading official CLAP audio weights", flush=True)
    model = Audio(ClapAudioModelWithProjection.from_pretrained(SOURCE, revision=REVISION, use_safetensors=False)).eval()
    extractor = ClapFeatureExtractor.from_pretrained(SOURCE, revision=REVISION)
    # Identical filter bank used by the Rust front end; stored as f32 for compactness.
    # rand_trunc (unfused) uses the Slaney bank in the official extractor.
    bank = extractor.mel_filters_slaney.astype("<f4")
    bank.tofile(out / "clap-mel-slaney.f32")
    t = np.arange(480000, dtype=np.float32) / 48000
    signals = [
        0.15 * np.sin(2 * np.pi * f * t) for f in (110, 440, 2200)
    ]
    signals += [np.random.default_rng(42).normal(0, .08, len(t)).astype(np.float32)]
    if args.audio_dir:
        import soundfile as sf
        from scipy.signal import resample_poly
        from math import gcd
        for path in sorted(args.audio_dir.iterdir()):
            if path.suffix.lower() not in (".wav", ".mp3", ".flac", ".ogg"):
                continue
            audio, rate = sf.read(path, dtype="float32", always_2d=True)
            audio = audio.mean(axis=1)[:rate*10]
            audio = resample_poly(audio, 48000//gcd(rate,48000), rate//gcd(rate,48000)).astype(np.float32)
            signals.append(audio)
    inputs = [extractor(s, sampling_rate=48000, return_tensors="pt", truncation="rand_trunc")["input_features"] for s in signals]
    # One input/reference pair is also consumed by the Rust integration test.
    signals[1].astype("<f4").tofile(out / "test-pcm.f32")
    inputs[1].numpy().astype("<f4").tofile(out / "test-features.f32")
    paths = {"clap_int8": out / "clap-audio-int8.onnx", "clap_fp16": out / "clap-audio-fp16.onnx", "clap_fp32": out / "clap-audio-fp32.onnx"}
    if not paths["clap_fp32"].exists():
        print("Exporting audio encoder and projection", flush=True)
        torch.onnx.export(model, (inputs[0],), str(paths["clap_fp32"]), input_names=["input_features"], output_names=["embedding"], opset_version=17, dynamo=False)
    if not paths["clap_fp16"].exists():
        print("Converting FP16", flush=True)
        m = float16.convert_float_to_float16(onnx.load(str(paths["clap_fp32"])), keep_io_types=True)
        onnx.save(m, str(paths["clap_fp16"]))
    if not paths["clap_int8"].exists():
        print("Quantizing linear/attention weights INT8 (convolutions stay float)", flush=True)
        quantize_dynamic(str(paths["clap_fp32"]), str(paths["clap_int8"]), weight_type=QuantType.QInt8, op_types_to_quantize=["MatMul", "Gemm"], per_channel=True)
    options = ort.SessionOptions()
    options.intra_op_num_threads = 2
    options.inter_op_num_threads = 1
    options.log_severity_level = 3
    model.eval()
    with torch.inference_mode():
        reference = [model(x).numpy().ravel() for x in inputs]
    reference[1].astype("<f4").tofile(out / "test-embedding.f32")
    report = {}
    for key, path in paths.items():
        session = ort.InferenceSession(str(path), options, providers=["CPUExecutionProvider"])
        sims, timings = [], []
        for x, target in zip(inputs, reference):
            started = time.perf_counter()
            result = session.run(None, {"input_features": x.numpy()})[0].ravel()
            timings.append(round((time.perf_counter() - started) * 1000))
            sims.append(float(np.dot(target, result) / (np.linalg.norm(target) * np.linalg.norm(result))))
        report[key] = {"bytes": path.stat().st_size, "cosine_to_pytorch_synthetic": sims, "inference_ms": timings}
        print(key, report[key], flush=True)
        if min(sims) < .97:
            raise RuntimeError(f"{key}: export/quantization deviates too much on smoke fixtures")
    capi = Path(ort.__file__).parent / "capi"
    shutil.copy2(capi / "onnxruntime.dll", out / "onnxruntime-1.22.1.dll")
    # No GPU provider, Python, PyTorch or text tower in the distributed package.
    revision = Path(hf_hub_download(SOURCE, "config.json", revision=REVISION)).parent.name
    manifest = {"source": SOURCE, "revision": revision, "files": []}
    for key, path in list(paths.items()) + [("runtime", out / "onnxruntime-1.22.1.dll")]:
        manifest["files"].append({"id": key, "file": path.name, "bytes": path.stat().st_size, "sha256": hashlib.sha256(path.read_bytes()).hexdigest()})
    (out / "manifest.json").write_text(json.dumps(manifest, indent=2), encoding="utf-8")
    (out / "validation.json").write_text(json.dumps(report, indent=2), encoding="utf-8")
    print("Manifest and validation written", flush=True)


if __name__ == "__main__":
    main()
