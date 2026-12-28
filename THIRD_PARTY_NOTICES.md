# Third Party Notices

U.N. Motion is MIT licensed. Some runtime components, development dependencies, and models are third-party software.

This notice is a release checklist as well as an attribution file. If a release package includes a binary or model listed here, keep the corresponding upstream license and notices with the distribution.

## CPAL

Microphone input uses CPAL 0.15.3 (https://github.com/RustAudio/cpal), Apache-2.0.
The Apache-2.0 license text is included in `LICENSES/MediaPipe-Apache-2.0.txt`.

## MediaPipe

The capturer contains the MediaPipe Holistic Landmarker model and a Rust implementation of its processing steps. It contains no MediaPipe C++ code.

- Upstream: https://github.com/google-ai-edge/mediapipe (steps follow v0.10.35)
- Model: `holistic_landmarker.task` (float16), unmodified, from https://storage.googleapis.com/mediapipe-models/holistic_landmarker/holistic_landmarker/float16/latest/holistic_landmarker.task
- SHA256: `e2dab61191e2dcd0a15f943d8e3ed1dce13c82dfa597b9dd39f562975a50c3f8`
- License: Apache-2.0. The model is not relicensed by U.N. Motion.
- Bundled license file: `LICENSES/MediaPipe-Apache-2.0.txt`.

## ccap-rs

U.N. Motion vendors `ccap-rs` for the Windows DirectShow webcam backend.

- Project: ccap-rs / CameraCapture
- Upstream: https://github.com/wysaid/CameraCapture
- License: MIT
- Local path: `third_party/ccap-rs`
- Bundled license file: `LICENSES/ccap-rs-MIT.txt`.

The vendored source is part of this repository through `[patch.crates-io]`. Keep its upstream MIT attribution when distributing source or binaries that use the DirectShow backend.

## Lockfile

The Rust lockfile is tracked intentionally. It is used to audit the exact dependency set for a release.

- Rust dependencies: `Cargo.lock`
- Packaged list with full license texts: added to this file by `cargo xtask make-unpm-package`

The current dependency graph includes permissive licenses and weak-copyleft choices such as EPL-2.0 OR Apache-2.0, MPL-2.0, IJG, and CDLA-Permissive-2.0. `cargo xtask license-report` generates the lockfile-based report, and `cargo xtask make-unpm-package` appends the full license texts to the packaged copy of this file. Before a public binary release, review that report and include any required notices that are not already covered by this file.
