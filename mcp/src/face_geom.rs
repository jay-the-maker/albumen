// SPDX-License-Identifier: Apache-2.0

#![cfg_attr(not(feature = "onnx"), allow(dead_code))]

//! YuNet decode and SFace alignment, matching OpenCV's FaceDetectorYN
//! and FaceRecognizerSF. Those are what the opencv_zoo YuNet and SFace
//! classes call.

use image::{Rgb, RgbImage};

const STRIDES: [i32; 3] = [8, 16, 32];
pub(crate) const SCORE_THRESHOLD: f32 = 0.9;
pub(crate) const NMS_THRESHOLD: f32 = 0.3;
pub(crate) const TOP_K: usize = 5000;
pub(crate) const YUNET_INPUT: u32 = 640;

const TEMPLATE: [[f64; 2]; 5] = [
    [38.2946, 51.6963],
    [73.5318, 51.5014],
    [56.0252, 71.7366],
    [41.5493, 92.3655],
    [70.7299, 92.2041],
];
const TEMPLATE_MEAN: [f64; 2] = [56.0262, 71.9008];

#[derive(Clone, Debug)]
pub(crate) struct Detection {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
    #[cfg_attr(not(feature = "onnx"), allow(dead_code))]
    pub landmarks: [[f32; 2]; 5],
    pub score: f32,
}

pub(crate) struct NamedTensor<'a> {
    pub name: &'a str,
    pub data: &'a [f32],
    pub shape: &'a [usize],
}

/// BGR NCHW blob for the fixed 640×640 YuNet input.
///
/// The photo keeps its aspect ratio and sits at the top left. The scale
/// maps canvas pixels back to the original image. Values stay 0–255.
#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn yunet_blob(image: &RgbImage) -> (Vec<f32>, f32) {
    let (width, height) = image.dimensions();
    let longer = width.max(height).max(1) as f32;
    let scale = YUNET_INPUT as f32 / longer;
    let new_w = ((width as f32) * scale)
        .round()
        .clamp(1.0, YUNET_INPUT as f32) as u32;
    let new_h = ((height as f32) * scale)
        .round()
        .clamp(1.0, YUNET_INPUT as f32) as u32;
    let resized =
        image::imageops::resize(image, new_w, new_h, image::imageops::FilterType::Triangle);
    let side = YUNET_INPUT as usize;
    let mut blob = vec![0.0f32; side * side * 3];
    let plane = side * side;
    for y in 0..new_h {
        for x in 0..new_w {
            let pixel = resized.get_pixel(x, y);
            let offset = y as usize * side + x as usize;
            blob[offset] = pixel[2] as f32;
            blob[plane + offset] = pixel[1] as f32;
            blob[plane * 2 + offset] = pixel[0] as f32;
        }
    }
    (blob, scale)
}

pub(crate) fn decode_yunet(outputs: &[NamedTensor<'_>], pad_w: u32, pad_h: u32) -> Vec<Detection> {
    let mut found = Vec::new();
    for (index, stride) in STRIDES.iter().copied().enumerate() {
        let Some(cls) = tensor(outputs, &format!("cls_{stride}")) else {
            continue;
        };
        let Some(obj) = tensor(outputs, &format!("obj_{stride}")) else {
            continue;
        };
        let Some(bbox) = tensor(outputs, &format!("bbox_{stride}")) else {
            continue;
        };
        let Some(kps) = tensor(outputs, &format!("kps_{stride}")) else {
            continue;
        };
        let _ = index;
        let cols = (pad_w as i32) / stride;
        let rows = (pad_h as i32) / stride;
        if cols <= 0 || rows <= 0 {
            continue;
        }
        let anchors = (rows * cols) as usize;
        let cls = per_anchor(cls, anchors, 1);
        let obj = per_anchor(obj, anchors, 1);
        let bbox = per_anchor(bbox, anchors, 4);
        let kps = per_anchor(kps, anchors, 10);
        if cls.len() < anchors
            || obj.len() < anchors
            || bbox.len() < anchors * 4
            || kps.len() < anchors * 10
        {
            continue;
        }
        for row in 0..rows {
            for col in 0..cols {
                let slot = (row * cols + col) as usize;
                let cls_score = cls[slot].clamp(0.0, 1.0);
                let obj_score = obj[slot].clamp(0.0, 1.0);
                let score = (cls_score * obj_score).sqrt();
                if score < SCORE_THRESHOLD {
                    continue;
                }
                let cx = (col as f32 + bbox[slot * 4]) * stride as f32;
                let cy = (row as f32 + bbox[slot * 4 + 1]) * stride as f32;
                let w = bbox[slot * 4 + 2].exp() * stride as f32;
                let h = bbox[slot * 4 + 3].exp() * stride as f32;
                let mut landmarks = [[0.0f32; 2]; 5];
                for point in 0..5 {
                    landmarks[point][0] = (kps[slot * 10 + point * 2] + col as f32) * stride as f32;
                    landmarks[point][1] =
                        (kps[slot * 10 + point * 2 + 1] + row as f32) * stride as f32;
                }
                found.push(Detection {
                    x: cx - w / 2.0,
                    y: cy - h / 2.0,
                    w,
                    h,
                    landmarks,
                    score,
                });
            }
        }
    }
    nms(found)
}

pub(crate) fn align_face(image: &RgbImage, landmarks: [[f32; 2]; 5]) -> RgbImage {
    let src = landmarks.map(|point| [point[0] as f64, point[1] as f64]);
    let forward = similarity(&src);
    let inverse = invert_affine(forward);
    let mut aligned = RgbImage::from_pixel(112, 112, Rgb([0, 0, 0]));
    let (width, height) = image.dimensions();
    for y in 0..112 {
        for x in 0..112 {
            let src_x = inverse[0] * x as f64 + inverse[1] * y as f64 + inverse[2];
            let src_y = inverse[3] * x as f64 + inverse[4] * y as f64 + inverse[5];
            if let Some(pixel) = bilinear(image, width, height, src_x, src_y) {
                aligned.put_pixel(x, y, pixel);
            }
        }
    }
    aligned
}

/// RGB NCHW blob, values 0–255. OpenCV swaps BGR to RGB and does not
/// subtract a mean; the graph expects that range.
#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn sface_blob(aligned: &RgbImage) -> Vec<f32> {
    let mut blob = vec![0.0f32; 3 * 112 * 112];
    let plane = 112 * 112;
    for y in 0..112 {
        for x in 0..112 {
            let pixel = aligned.get_pixel(x, y);
            let offset = y as usize * 112 + x as usize;
            blob[offset] = pixel[0] as f32;
            blob[plane + offset] = pixel[1] as f32;
            blob[plane * 2 + offset] = pixel[2] as f32;
        }
    }
    blob
}

#[cfg_attr(not(feature = "onnx"), allow(dead_code))]
pub(crate) fn l2_normalize(values: &mut [f32]) {
    let norm = values.iter().map(|value| value * value).sum::<f32>().sqrt();
    if norm > 0.0 {
        for value in values {
            *value /= norm;
        }
    }
}

fn tensor<'a>(outputs: &'a [NamedTensor<'a>], name: &str) -> Option<&'a NamedTensor<'a>> {
    outputs.iter().find(|tensor| tensor.name == name)
}

fn per_anchor(tensor: &NamedTensor<'_>, anchors: usize, values: usize) -> Vec<f32> {
    let shape = tensor.shape;
    if shape.last().copied() == Some(values) {
        return tensor.data.to_vec();
    }
    if let Some(channel) = shape.iter().position(|dim| *dim == values) {
        if channel + 1 < shape.len() {
            let spatial: usize = shape[channel + 1..].iter().product();
            if spatial == anchors && tensor.data.len() >= values * spatial {
                let mut out = vec![0.0f32; anchors * values];
                for slot in 0..anchors {
                    for value in 0..values {
                        out[slot * values + value] = tensor.data[value * spatial + slot];
                    }
                }
                return out;
            }
        }
    }
    tensor.data.to_vec()
}

fn nms(mut found: Vec<Detection>) -> Vec<Detection> {
    found.sort_by(|left, right| right.score.total_cmp(&left.score));
    found.truncate(TOP_K);
    let mut kept = Vec::new();
    for detection in found {
        if kept
            .iter()
            .any(|other| iou(other, &detection) >= NMS_THRESHOLD)
        {
            continue;
        }
        kept.push(detection);
    }
    kept
}

fn iou(left: &Detection, right: &Detection) -> f32 {
    let x1 = left.x.max(right.x);
    let y1 = left.y.max(right.y);
    let x2 = (left.x + left.w).min(right.x + right.w);
    let y2 = (left.y + left.h).min(right.y + right.h);
    let inter = (x2 - x1).max(0.0) * (y2 - y1).max(0.0);
    let union = left.w * left.h + right.w * right.h - inter;
    if union <= 0.0 {
        0.0
    } else {
        inter / union
    }
}

fn bilinear(image: &RgbImage, width: u32, height: u32, x: f64, y: f64) -> Option<Rgb<u8>> {
    if x < 0.0 || y < 0.0 || x >= f64::from(width) - 1.0 || y >= f64::from(height) - 1.0 {
        return None;
    }
    let x0 = x.floor() as u32;
    let y0 = y.floor() as u32;
    let x1 = x0 + 1;
    let y1 = y0 + 1;
    let dx = (x - f64::from(x0)) as f32;
    let dy = (y - f64::from(y0)) as f32;
    let p00 = image.get_pixel(x0, y0);
    let p10 = image.get_pixel(x1, y0);
    let p01 = image.get_pixel(x0, y1);
    let p11 = image.get_pixel(x1, y1);
    let mut pixel = [0u8; 3];
    for channel in 0..3 {
        let top = f32::from(p00[channel]) * (1.0 - dx) + f32::from(p10[channel]) * dx;
        let bottom = f32::from(p01[channel]) * (1.0 - dx) + f32::from(p11[channel]) * dx;
        pixel[channel] = (top * (1.0 - dy) + bottom * dy).round().clamp(0.0, 255.0) as u8;
    }
    Some(Rgb(pixel))
}

/// Maps source landmarks onto the 112×112 SFace template.
fn similarity(src: &[[f64; 2]; 5]) -> [f64; 6] {
    let src_mean = [
        src.iter().map(|point| point[0]).sum::<f64>() / 5.0,
        src.iter().map(|point| point[1]).sum::<f64>() / 5.0,
    ];
    let mut src_demean = [[0.0; 2]; 5];
    let mut dst_demean = [[0.0; 2]; 5];
    for point in 0..5 {
        src_demean[point][0] = src[point][0] - src_mean[0];
        src_demean[point][1] = src[point][1] - src_mean[1];
        dst_demean[point][0] = TEMPLATE[point][0] - TEMPLATE_MEAN[0];
        dst_demean[point][1] = TEMPLATE[point][1] - TEMPLATE_MEAN[1];
    }
    let mut a00 = 0.0;
    let mut a01 = 0.0;
    let mut a10 = 0.0;
    let mut a11 = 0.0;
    for point in 0..5 {
        a00 += dst_demean[point][0] * src_demean[point][0];
        a01 += dst_demean[point][0] * src_demean[point][1];
        a10 += dst_demean[point][1] * src_demean[point][0];
        a11 += dst_demean[point][1] * src_demean[point][1];
    }
    a00 /= 5.0;
    a01 /= 5.0;
    a10 /= 5.0;
    a11 /= 5.0;
    let (u, s, vt) = svd2(a00, a01, a10, a11);
    let mut d = [1.0, 1.0];
    if a00 * a11 - a01 * a10 < 0.0 {
        d[1] = -1.0;
    }
    let det_u = u[0] * u[3] - u[1] * u[2];
    let det_vt = vt[0] * vt[3] - vt[1] * vt[2];
    let mut t = [[0.0; 3]; 2];
    let smax = s[0].max(s[1]);
    let tol = smax * 2.0 * f64::from(f32::MIN);
    let rank = usize::from(s[0] > tol) + usize::from(s[1] > tol);
    if rank == 1 && det_u * det_vt > 0.0 {
        let uvt = matmul(u, vt);
        t[0][0] = uvt[0];
        t[0][1] = uvt[1];
        t[1][0] = uvt[2];
        t[1][1] = uvt[3];
    } else {
        if rank == 1 {
            d[1] = -1.0;
        }
        let dvt = [d[0] * vt[0], d[0] * vt[1], d[1] * vt[2], d[1] * vt[3]];
        let product = matmul(u, dvt);
        t[0][0] = product[0];
        t[0][1] = product[1];
        t[1][0] = product[2];
        t[1][1] = product[3];
    }
    let mut var = 0.0;
    for point in src_demean {
        var += point[0] * point[0] + point[1] * point[1];
    }
    var /= 5.0;
    let scale = if var == 0.0 {
        1.0
    } else {
        (s[0] * d[0] + s[1] * d[1]) / var
    };
    let ts0 = t[0][0] * src_mean[0] + t[0][1] * src_mean[1];
    let ts1 = t[1][0] * src_mean[0] + t[1][1] * src_mean[1];
    t[0][2] = TEMPLATE_MEAN[0] - scale * ts0;
    t[1][2] = TEMPLATE_MEAN[1] - scale * ts1;
    [
        t[0][0] * scale,
        t[0][1] * scale,
        t[0][2],
        t[1][0] * scale,
        t[1][1] * scale,
        t[1][2],
    ]
}

fn invert_affine(m: [f64; 6]) -> [f64; 6] {
    let det = m[0] * m[4] - m[1] * m[3];
    if det.abs() < 1e-12 {
        return [1.0, 0.0, 0.0, 0.0, 1.0, 0.0];
    }
    let ia = m[4] / det;
    let ib = -m[1] / det;
    let ic = -m[3] / det;
    let id = m[0] / det;
    let itx = -(ia * m[2] + ib * m[5]);
    let ity = -(ic * m[2] + id * m[5]);
    [ia, ib, itx, ic, id, ity]
}

fn matmul(left: [f64; 4], right: [f64; 4]) -> [f64; 4] {
    [
        left[0] * right[0] + left[1] * right[2],
        left[0] * right[1] + left[1] * right[3],
        left[2] * right[0] + left[3] * right[2],
        left[2] * right[1] + left[3] * right[3],
    ]
}

/// A = U * diag(s) * Vt, singular values descending.
fn svd2(a00: f64, a01: f64, a10: f64, a11: f64) -> ([f64; 4], [f64; 2], [f64; 4]) {
    let ata00 = a00 * a00 + a10 * a10;
    let ata01 = a00 * a01 + a10 * a11;
    let ata11 = a01 * a01 + a11 * a11;
    let trace = ata00 + ata11;
    let det = ata00 * ata11 - ata01 * ata01;
    let disc = (trace * trace * 0.25 - det).max(0.0).sqrt();
    let l0 = (trace * 0.5 + disc).max(0.0);
    let l1 = (trace * 0.5 - disc).max(0.0);
    let s = [l0.sqrt(), l1.sqrt()];
    let v0 = eigenvector(ata00, ata01, ata11, l0);
    let v1 = orthogonal(v0, eigenvector(ata00, ata01, ata11, l1));
    let vt = [v0[0], v0[1], v1[0], v1[1]];
    let u0 = apply_a(a00, a01, a10, a11, v0, s[0]);
    let u1 = apply_a(a00, a01, a10, a11, v1, s[1]);
    let u1 = orthogonal(u0, u1);
    let u = [u0[0], u1[0], u0[1], u1[1]];
    (u, s, vt)
}

fn eigenvector(ata00: f64, ata01: f64, ata11: f64, lambda: f64) -> [f64; 2] {
    let x = ata00 - lambda;
    let y = ata11 - lambda;
    if ata01.abs() > x.abs() {
        normalize2([-ata01, x])
    } else if ata01.abs() > y.abs() {
        normalize2([y, -ata01])
    } else if x.abs() >= y.abs() {
        normalize2([-ata01, x])
    } else {
        normalize2([y, -ata01])
    }
}

fn apply_a(a00: f64, a01: f64, a10: f64, a11: f64, v: [f64; 2], singular: f64) -> [f64; 2] {
    if singular < 1e-12 {
        return [1.0, 0.0];
    }
    normalize2([
        (a00 * v[0] + a01 * v[1]) / singular,
        (a10 * v[0] + a11 * v[1]) / singular,
    ])
}

fn orthogonal(first: [f64; 2], second: [f64; 2]) -> [f64; 2] {
    let dot = first[0] * second[0] + first[1] * second[1];
    let mut next = [second[0] - dot * first[0], second[1] - dot * first[1]];
    let norm = (next[0] * next[0] + next[1] * next[1]).sqrt();
    if norm < 1e-8 {
        next = [-first[1], first[0]];
    }
    normalize2(next)
}

fn normalize2(v: [f64; 2]) -> [f64; 2] {
    let norm = (v[0] * v[0] + v[1] * v[1]).sqrt();
    if norm < 1e-12 {
        [1.0, 0.0]
    } else {
        [v[0] / norm, v[1] / norm]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_template_sized_face_stays_put() {
        let landmarks = TEMPLATE.map(|point| [point[0] as f32, point[1] as f32]);
        let mut image = RgbImage::from_pixel(112, 112, Rgb([0, 0, 0]));
        image.put_pixel(56, 72, Rgb([255, 0, 0]));
        let aligned = align_face(&image, landmarks);
        let pixel = aligned.get_pixel(56, 72);
        assert!(pixel[0] > 200, "{pixel:?}");
    }

    #[test]
    fn one_anchor_decodes_to_a_box() {
        let cls = [1.0f32];
        let obj = [1.0f32];
        let bbox = [0.5f32, 0.5, 0.0, 0.0];
        let kps = [0.0f32; 10];
        let outputs = [
            NamedTensor {
                name: "cls_8",
                data: &cls,
                shape: &[1, 1, 1],
            },
            NamedTensor {
                name: "obj_8",
                data: &obj,
                shape: &[1, 1, 1],
            },
            NamedTensor {
                name: "bbox_8",
                data: &bbox,
                shape: &[1, 1, 4],
            },
            NamedTensor {
                name: "kps_8",
                data: &kps,
                shape: &[1, 1, 10],
            },
        ];
        let faces = decode_yunet(&outputs, 8, 8);
        assert_eq!(faces.len(), 1);
        assert!((faces[0].score - 1.0).abs() < 1e-5);
        assert!((faces[0].x - 0.0).abs() < 1e-4, "{}", faces[0].x);
        assert!((faces[0].w - 8.0).abs() < 1e-4, "{}", faces[0].w);
    }
}
