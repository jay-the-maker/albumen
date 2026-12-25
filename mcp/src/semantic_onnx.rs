// SPDX-License-Identifier: Apache-2.0

//! CLIP ViT-B/32 through ONNX Runtime. Compiled only with `--features onnx`.
//!
//! The CPU provider runs on every machine. On a Mac the session also registers
//! Core ML and keeps the CPU provider, so the GPU or Neural Engine is used
//! when this runtime can run the graph there.

use std::path::Path;

use image::RgbImage;
use ndarray::{Array2, Array4};
use ort::session::Session;
use ort::value::TensorRef;

use super::clip_tok::{self, Tokenizer};
use super::{Embedder, CLIP_DIM, CLIP_ID, CLIP_VERSION, MERGES, TEXT_MODEL, VISION, VOCAB};

const MEAN: [f32; 3] = [0.48145466, 0.4578275, 0.40821073];
const STD: [f32; 3] = [0.26862954, 0.26130258, 0.27577711];

pub struct ClipEmbedder {
    env: ort::environment::Environment,
    vision: Session,
    text: Session,
    vision_input: String,
    text_input: String,
    vision_output: String,
    text_output: String,
    tokenizer: Tokenizer,
    acceleration: &'static str,
}

impl ClipEmbedder {
    pub fn open(home: &Path, download: bool) -> Result<Self, String> {
        let dir = super::models_dir(home);
        let fetch = |url: &str| download_https(url);
        let vision_path = super::ensure_pinned(&dir, &VISION, download, &fetch)?;
        let text_path = super::ensure_pinned(&dir, &TEXT_MODEL, download, &fetch)?;
        let _vocab = super::ensure_pinned(&dir, &VOCAB, download, &fetch)?;
        let _merges = super::ensure_pinned(&dir, &MERGES, download, &fetch)?;
        let env = ort::init()
            .with_telemetry(false)
            .build()
            .map_err(|err| err.to_string())?;
        let (vision, acceleration) = open_session(&env, &vision_path)?;
        let (text, _) = open_session(&env, &text_path)?;
        let vision_input = input_name(&vision, "pixel_values")?;
        let text_input = input_name(&text, "input_ids")?;
        let vision_output = output_name(&vision, "image_embeds");
        let text_output = output_name(&text, "text_embeds");
        let tokenizer = Tokenizer::load(&dir)?;
        Ok(Self {
            env,
            vision,
            text,
            vision_input,
            text_input,
            vision_output,
            text_output,
            tokenizer,
            acceleration,
        })
    }
}

impl Embedder for ClipEmbedder {
    fn model_id(&self) -> &str {
        CLIP_ID
    }

    fn model_version(&self) -> &str {
        CLIP_VERSION
    }

    fn dim(&self) -> usize {
        CLIP_DIM
    }

    fn acceleration(&self) -> &str {
        self.acceleration
    }

    fn embed_image(&mut self, image: &RgbImage) -> Result<Vec<f32>, String> {
        let pixels = clip_pixels(image);
        let array =
            Array4::from_shape_vec((1, 3, 224, 224), pixels).map_err(|err| err.to_string())?;
        let outputs = self
            .vision
            .run(ort::inputs![self.vision_input.as_str() => TensorRef::from_array_view(&array).map_err(|err| err.to_string())?])
            .map_err(|err| err.to_string())?;
        vector_from(&outputs, &self.vision_output, CLIP_DIM)
    }

    fn embed_text(&mut self, text: &str) -> Result<Vec<f32>, String> {
        let ids = clip_tok::clip_ids(&self.tokenizer, text);
        let array =
            Array2::from_shape_vec((1, ids.len()), ids.to_vec()).map_err(|err| err.to_string())?;
        let outputs = self
            .text
            .run(ort::inputs![self.text_input.as_str() => TensorRef::from_array_view(&array).map_err(|err| err.to_string())?])
            .map_err(|err| err.to_string())?;
        vector_from(&outputs, &self.text_output, CLIP_DIM)
    }
}

fn open_session(
    env: &ort::environment::Environment,
    path: &Path,
) -> Result<(Session, &'static str), String> {
    #[cfg(target_os = "macos")]
    {
        let accelerated = Session::builder(env)
            .map_err(|err| err.to_string())
            .and_then(|builder| {
                builder
                    .with_execution_providers([
                        ort::ep::CoreML::default().build(),
                        ort::ep::CPU::default().build(),
                    ])
                    .map_err(|err| err.to_string())
            })
            .and_then(|builder| {
                builder
                    .commit_from_file(path)
                    .map_err(|err| err.to_string())
            });
        if let Ok(session) = accelerated {
            return Ok((session, "coreml"));
        }
    }
    let session = Session::builder(env)
        .map_err(|err| err.to_string())
        .and_then(|builder| {
            builder
                .commit_from_file(path)
                .map_err(|err| err.to_string())
        })?;
    Ok((session, "cpu"))
}

fn input_name(session: &Session, preferred: &str) -> Result<String, String> {
    if session
        .inputs()
        .iter()
        .any(|input| input.name() == preferred)
    {
        return Ok(preferred.to_string());
    }
    session
        .inputs()
        .first()
        .map(|input| input.name().to_string())
        .ok_or_else(|| "the CLIP model has no input".to_string())
}

fn output_name(session: &Session, preferred: &str) -> String {
    if session
        .outputs()
        .iter()
        .any(|output| output.name() == preferred)
    {
        return preferred.to_string();
    }
    session
        .outputs()
        .first()
        .map(|output| output.name().to_string())
        .unwrap_or_else(|| preferred.to_string())
}

fn vector_from(
    outputs: &ort::session::SessionOutputs,
    name: &str,
    dim: usize,
) -> Result<Vec<f32>, String> {
    let view = outputs[name]
        .try_extract_array::<f32>()
        .map_err(|err| err.to_string())?;
    let data: Vec<f32> = view.iter().copied().collect();
    if data.len() == dim {
        return Ok(data);
    }
    if data.len() > dim && data.len() % dim == 0 {
        let start = data.len() - dim;
        return Ok(data[start..].to_vec());
    }
    Err(format!(
        "the CLIP model returned {} values for a {dim}-dimensional vector",
        data.len()
    ))
}

fn clip_pixels(image: &RgbImage) -> Vec<f32> {
    let (width, height) = image.dimensions();
    let short = width.min(height).max(1);
    let target_w = (224 * width / short).max(224);
    let target_h = (224 * height / short).max(224);
    let resized = image::imageops::resize(
        image,
        target_w,
        target_h,
        image::imageops::FilterType::CatmullRom,
    );
    let x = resized.width().saturating_sub(224) / 2;
    let y = resized.height().saturating_sub(224) / 2;
    let cropped = image::imageops::crop_imm(&resized, x, y, 224, 224).to_image();
    let mut out = vec![0f32; 3 * 224 * 224];
    for (index, pixel) in cropped.pixels().enumerate() {
        let x = index % 224;
        let y = index / 224;
        for channel in 0..3 {
            let value = f32::from(pixel[channel]) / 255.0;
            out[channel * 224 * 224 + y * 224 + x] = (value - MEAN[channel]) / STD[channel];
        }
    }
    out
}

fn download_https(url: &str) -> Result<Vec<u8>, String> {
    let response = ureq::get(url)
        .header("user-agent", "albumen")
        .call()
        .map_err(|err| err.to_string())?;
    response
        .into_body()
        .with_config()
        .limit(120 * 1024 * 1024)
        .read_to_vec()
        .map_err(|err| err.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clip_embeds_synthetic_colors_when_weights_are_present() {
        if std::env::var("ALBUMEN_SEMANTIC_MODEL").ok().as_deref() != Some("1") {
            return;
        }
        let home = std::env::var("ALBUMEN_SEMANTIC_HOME")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|_| std::env::temp_dir().join("albumen-semantic-home"));
        let mut embedder = match ClipEmbedder::open(&home, true) {
            Ok(embedder) => embedder,
            Err(err) => {
                eprintln!("clip model was not embedded: {err}");
                return;
            }
        };
        let red = image::RgbImage::from_pixel(32, 32, image::Rgb([220, 10, 10]));
        let blue = image::RgbImage::from_pixel(32, 32, image::Rgb([10, 10, 220]));
        let red_vec = embedder.embed_image(&red).expect("red");
        let blue_vec = embedder.embed_image(&blue).expect("blue");
        let text = embedder.embed_text("a red square").expect("text");
        assert_eq!(red_vec.len(), CLIP_DIM);
        assert_eq!(text.len(), CLIP_DIM);
        assert_ne!(red_vec, blue_vec);
    }
}
