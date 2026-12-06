# Third-party face models

Pinned commit of [opencv/opencv_zoo](https://github.com/opencv/opencv_zoo): `48b10fa505aeb51fbd127fc60a5c660040e823b7` (2026-10-20).

Albumen does not ship these files. A download happens only after an explicit consent flag, and the bytes must match the SHA-256 below.

Both model directories state that every file in the directory, including the ONNX weights, is under the license named here. Both licenses allow use and distribution without a non-commercial limit.

## YuNet face detection

| | |
| --- | --- |
| File | `face_detection_yunet_2023mar.onnx` |
| License | MIT License |
| Text source | `models/face_detection_yunet/LICENSE` |
| License URL | https://github.com/opencv/opencv_zoo/blob/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/LICENSE |
| README | The directory README says: "All files in this directory are licensed under MIT License." |
| Copyright line | Copyright (c) 2020 Shiqi Yu |
| Grant | The MIT text grants the right to "use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the Software." |
| Model URL | https://github.com/opencv/opencv_zoo/blob/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_detection_yunet/face_detection_yunet_2023mar.onnx |
| Commit | `48b10fa505aeb51fbd127fc60a5c660040e823b7` |
| SHA-256 | `8f2383e4dd3cfbb4553ea8718107fc0423210dc964f9f4280604804ed2552fa4` |
| Size | 232589 bytes |

The hash is the SHA-256 of the file bytes at that commit (the Git LFS object), not the hash of the LFS pointer.

## SFace face recognition

| | |
| --- | --- |
| File | `face_recognition_sface_2021dec.onnx` |
| License | Apache License, Version 2.0 |
| Text source | `models/face_recognition_sface/LICENSE` |
| License URL | https://github.com/opencv/opencv_zoo/blob/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/LICENSE |
| README | The directory README says: "All files in this directory are licensed under Apache 2.0 License." |
| Grant | Apache-2.0 section 2 grants a copyright license to reproduce, prepare derivative works, and distribute the work. The license has no non-commercial field-of-use limit. |
| Model URL | https://github.com/opencv/opencv_zoo/blob/48b10fa505aeb51fbd127fc60a5c660040e823b7/models/face_recognition_sface/face_recognition_sface_2021dec.onnx |
| Commit | `48b10fa505aeb51fbd127fc60a5c660040e823b7` |
| SHA-256 | `0ba9fbfa01b5270c96627c4ef784da859931e02f04419c829e83484087c34e79` |
| Size | 38696353 bytes |

The hash is the SHA-256 of the file bytes at that commit (the Git LFS object), not the hash of the LFS pointer.

## ONNX Runtime

The `onnx` feature of `albumen-mcp` links [ort](https://github.com/pykeio/ort) `2.0.0-rc.15`.

| | |
| --- | --- |
| Crate | `ort` 2.0.0-rc.15 |
| License | MIT OR Apache-2.0 |
| Text source | `LICENSE-MIT` and `LICENSE-APACHE` in the ort repository |
| License URL | https://github.com/pykeio/ort/blob/v2.0.0-rc.15/LICENSE-MIT |

`ort` does not vendor the runtime. With the `onnx` feature, `ort-sys` downloads the CPU build of Microsoft ONNX Runtime 1.31.0 at compile time from `https://cdn.pyke.io/0/pyke:ort-rs/ms@1.31.0/`, checks the archive SHA-256 published in ort-sys `build/download/dist.tsv`, and statically links `libonnxruntime`. The feature set is `none` (no CUDA or other accelerator). Default builds do not enable the feature, so they do not fetch the runtime.

ONNX Runtime itself is MIT licensed: https://github.com/microsoft/onnxruntime/blob/main/LICENSE

## Face candidate export

`albumen faces export` is part of the `onnx` feature. It opens each `--root` read-only and writes `faces.csv` plus `crops/<year>/<cluster-id>/` under `--out`. Embeddings and the two model files stay in the data folder: `--data-dir`, or `ALBUMEN_HOME`, or the platform data directory. The first run downloads each missing file from the pinned URL above and refuses to load it when the SHA-256 differs.

JPEG and PNG are decoded on every platform. EXIF orientation is applied before detection, and the CSV box is in that oriented image. On macOS, HEIC, CR3, and DNG stills are decoded with ImageIO, and that same orientation is applied. Elsewhere each of those formats is counted in the log and skipped. Video is not decoded. The capture year is EXIF `DateTimeOriginal`. A file without that tag is `undated`. File mtime is not used.

Clustering is average linkage within one year. The cosine threshold is **0.363**, the pairwise match score in `models/face_recognition_sface/sface.py` at the pinned commit. Two groups merge only when the mean similarity of every face in one group with every face in the other meets that score, so one bridging face does not chain them. Cluster ids look like `2022-c001`. They are unnamed candidates. The CSV `name` column is blank, and the CSV does not contain embeddings. Each cluster keeps at most five representative crops, and a shorter cluster keeps every face it has. Crops are JPEG files under `--out` and are cut from the same oriented decode as the CSV box.

`--crops-only` reads the existing `faces.csv` and writes crops that are not already there. It does not detect, cluster, or load the models. A crop file that is already present is left unchanged.

```bash
cargo build --release --locked -p albumen --features onnx
albumen faces export --root <dir> --out <dir>
albumen faces export --root <dir> --out <dir> --crops-only
```

Repeat `--root` for another photo directory. `--data-dir` selects the folder for the models and embeddings.

## What is not used

Quantized siblings of these files are not the pinned weights. `insightface` weights are not used. Apple Vision is not a backend in this tree.
