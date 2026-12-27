# Third-party models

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

## CLIP visual search

Albumen does not ship these files. A download happens only after `--download` or `"download": true`, and each file must match the SHA-256 and size below. The weights are the quantized ONNX export of OpenAI CLIP ViT-B/32.

| | |
| --- | --- |
| Model | CLIP ViT-B/32 |
| Export | [Xenova/clip-vit-base-patch32](https://huggingface.co/Xenova/clip-vit-base-patch32) |
| Commit | `6b7c523703ae26e39be4b03774966f8571c7f523` |
| License | MIT License |
| License URL | https://github.com/openai/CLIP/blob/main/LICENSE |
| Card | The model card on Hugging Face names the license as MIT. |
| Grant | The MIT text grants the right to use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of the software. |

| File | Bytes | SHA-256 |
| --- | --- | --- |
| `vision_model_quantized.onnx` | 89117001 | `583fd1110a514667812fee7d684952aaf82a99b959760c8d7dca7e0ab9839299` |
| `text_model_quantized.onnx` | 64504507 | `73baab855d406190da9faa498cfedf65f15cf309f4cc7385b7b032e6d08e5c3a` |
| `vocab.json` | 862328 | `5047b556ce86ccaf6aa22b3ffccfc52d391ea4accdab9c2f2407da5b742d4363` |
| `merges.txt` | 524619 | `9fd691f7c8039210e0fced15865466c65820d09b63988b0174bfe25de299051a` |

The four files together are 155008455 bytes. They are stored in `ALBUMEN_HOME/models`. The visual index that refers to them is stored beside that folder and records this commit as its model version.

The `onnx` feature links ONNX Runtime as described below. That build runs on CPU everywhere. On a Mac it also registers Core ML and keeps the CPU provider, so the GPU or Neural Engine is used when the runtime can run the graph there.
`deny.toml` allows two crates that arrive with this pin and sit outside the MIT, Apache-2.0, and Zlib list. `hmac-sha256` is ISC, pulled in by `ort-sys`. `webpki-roots` is CDLA-Permissive-2.0, pulled in by `ureq`. The runtime is still downloaded at compile time. Vendoring that runtime is the review that retires those two exceptions.

```license-exceptions
hmac-sha256
webpki-roots
```

## What is not used

Quantized siblings of these files are not the pinned weights. `insightface` weights are not used. Apple Vision is not a backend in this tree.
