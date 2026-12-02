// SPDX-License-Identifier: Apache-2.0

//! `albumen faces export` reads photo roots and writes unnamed face candidates.
//!
//! Each `--root` is opened read-only. `faces.csv` and `crops/` go to `--out`.
//! Model files and embeddings go to the data folder. This module is compiled
//! with `--features onnx`.

use std::path::PathBuf;

use albumen_ingest::{platform_dirs, IngestError};
use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Write unnamed face candidates from read-only photo roots.
    ///
    /// JPEG and PNG are read. HEIC and video are skipped with a reason.
    /// The capture year is EXIF DateTimeOriginal, or `undated` when that tag
    /// is absent. Clustering uses SFace cosine similarity 0.363 within a year.
    /// The CSV `name` column is left blank. Embeddings stay in the data folder.
    Export {
        /// Photo directory. Repeat for each root. Never written.
        #[arg(long, required = true, value_name = "DIR")]
        root: Vec<PathBuf>,
        /// Directory for faces.csv and crops/. Refused when it is inside a root.
        #[arg(long, value_name = "DIR")]
        out: PathBuf,
        /// Folder for models and embeddings.
        ///
        /// Default: `ALBUMEN_HOME`, or the platform data directory.
        #[arg(long, value_name = "DIR")]
        data_dir: Option<PathBuf>,
    },
}

pub fn run(command: Command) -> Result<(), IngestError> {
    match command {
        Command::Export {
            root,
            out,
            data_dir,
        } => export(root, out, data_dir),
    }
}

fn export(roots: Vec<PathBuf>, out: PathBuf, data_dir: Option<PathBuf>) -> Result<(), IngestError> {
    let data_dir = match data_dir {
        Some(path) => path,
        None => default_data_dir()?,
    };
    let report = albumen_mcp::faces::export_onnx(&roots, &out, &data_dir, &mut |line| {
        eprintln!("albumen: {line}");
    })
    .map_err(|message| IngestError::Store {
        operation: "faces-export",
        filename: out.display().to_string(),
        message,
    })?;
    println!("faces export");
    println!("  roots: {}", roots.len());
    println!("  stills: {}", report.stills);
    println!("  faces: {}", report.faces);
    println!("  clusters: {}", report.clusters);
    println!("  cosine_threshold: {:.3}", report.threshold);
    println!("  csv: {}", report.csv.display());
    println!("  crops: {}", report.crops.display());
    println!("  embeddings: {}", report.embeddings.display());
    println!("  data: {}", data_dir.display());
    println!("  photo roots: unchanged");
    Ok(())
}

fn default_data_dir() -> Result<PathBuf, IngestError> {
    if let Ok(home) = std::env::var("ALBUMEN_HOME") {
        if !home.is_empty() {
            return Ok(PathBuf::from(home));
        }
    }
    Ok(platform_dirs()?.1)
}
