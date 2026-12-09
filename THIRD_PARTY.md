# Third-party components

Yappatone is licensed under GPL-3.0-or-later. It includes or uses the following:

| Component | Use | License |
|---|---|---|
| [Slint](https://slint.dev) | User interface | GPL-3.0 (used under its GPL option) |
| [Lucide](https://lucide.dev) icons (`app/assets/icons`) | Icons | ISC |
| [Bricolage Grotesque](https://github.com/ateliertriay/bricolage) (`app/assets/fonts`) | Interface font, as "Yappatone Sans/Display" | SIL OFL 1.1 |
| [Doto](https://github.com/oliverlalan/Doto) (`app/assets/fonts`) | Display font, as "Yappatone Dots" | SIL OFL 1.1 |
| [JetBrains Mono](https://github.com/JetBrains/JetBrainsMono) (`app/assets/fonts`) | Script editor font | SIL OFL 1.1 |
| [cpal](https://github.com/RustAudio/cpal) | Audio input/output | Apache-2.0 |
| [Symphonia](https://github.com/pdeljanov/Symphonia) | Audio decoding | MPL-2.0 |
| [Rubato](https://github.com/HEnquist/rubato), [RealFFT](https://github.com/HEnquist/realfft) | Resampling, FFT | MIT |
| [mlua](https://github.com/mlua-rs/mlua) with [Luau](https://luau.org) | Scripting | MIT |
| [ureq](https://github.com/algesten/ureq), [rustls](https://github.com/rustls/rustls) | HTTPS | MIT / Apache-2.0 / ISC |
| [nnnoiseless](https://github.com/jneem/nnnoiseless) (port of Xiph's [RNNoise](https://github.com/xiph/rnnoise), model included) | Noise suppression | BSD-3-Clause |

The full list of Rust dependencies and their licenses is in `Cargo.lock`; `cargo license` prints it.

## Downloaded or user-supplied at run time

Yappatone doesn't bundle these. It downloads them from their projects when you ask (into its own data folder), or you install them yourself:

| Component | Use | License |
|---|---|---|
| [Vosk](https://alphacephei.com/vosk/) library and model | Offline speech recognition | Apache-2.0 |
| [OpenSAPI4](https://github.com/phyce/OpenSAPI4) | SAPI4 voices (program) | MIT; the voice data comes with its release, not with Yappatone |
| [Piper](https://github.com/rhasspy/piper) and its voices | Neural text to speech | MIT; voices have their own licenses |
| [eSpeak NG](https://github.com/espeak-ng/espeak-ng) | Text to speech (on Linux and macOS, the copy that comes with Piper) | GPL-3.0 |
| Google Translate's speech | Text to speech (online) | Google's terms of service |
| [Myinstants](https://www.myinstants.com), [Freesound](https://freesound.org) | Finding sounds online | Each sound has its own license; check it before you share |
