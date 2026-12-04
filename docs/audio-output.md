# Native audio output

The desktop native decoder feeds linear EQ, track normalization and optional reverb into a shared mixer. Crossfades and previews enter the same mixer. One linked peak guard follows the complete mix; the old EQ and effect tanh stages have been removed.

The guard uses 5 ms of lookahead, an 80 ms gain release and a −1 dBFS sample ceiling. Channels share one gain to preserve the stereo image. Samples below the ceiling pass unchanged when no preceding overload is releasing. This is a sample-peak guard, **not** a claim of certified final-output true-peak compliance. The mixer follows the output device's advertised default channel count and rate; Rodio can internally fall back to another format if a device rejects its default.

Track normalization uses [ebur128 0.1.11](https://github.com/sdroege/ebur128/tree/0.1.11), under the [MIT license](licenses/ebur128-MIT.txt). It measures integrated LUFS with gating and an oversampled source true peak, in blocks during the existing decoding pass. It aims at −14 LUFS, bounds the loudness adjustment to −12/+6 dB, and further reduces gain when required to keep the **unprocessed source** below −1 dBTP. High-crest-factor music can remain quieter rather than being compressed to reach the target. EQ, reverb, resampling and mixed tracks may change intersample peaks after that source measurement.

This processing does not recover information lost in a lossy source or make it lossless. Protected tracks played through SoundCloud's web widget use a separate browser audio path and do not inherit the native DSP chain. Device profiles remain the existing per-device EQ presets; parametric EQ and loudness-matched A/B comparison remain separate work.

Validation includes stereo linking, unchanged quiet PCM, finite output, sine-wave shape, true peaks above sample peaks, equal music at different levels, silence trimming and live normalization switching. A separate ignored hardware test opens the actual output at **zero volume** and checks play, seek, pause and resume. It does not change system volume or audio-device defaults.
