# Audio test fixtures

Synthetic 440 Hz signals generated with FFmpeg, with no third-party recordings.

- `flac24.mp4`: 0.15 seconds, 44.1 kHz, stereo, 24-bit FLAC in MP4. Amplitude is 0.000001, below a 16-bit PCM step, so the decoder regression detects accidental 16-bit quantization. Generated with `aevalsrc=0.000001*sin(2*PI*440*t):s=44100:d=0.15`, `-sample_fmt s32 -bits_per_raw_sample 24 -c:a flac -strict experimental`.
- `aac.mp4`: 0.15 seconds, 44.1 kHz, stereo AAC in MP4, used to reject a false Lossless label when the source falls back to AAC.
