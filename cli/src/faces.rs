// SPDX-License-Identifier: Apache-2.0

//! `albumen faces export` reads photo roots and writes unnamed face candidates.
//!
//! Each `--root` is opened read-only. `faces.csv` and `crops/` go to `--out`.
//! Model files and embeddings go to the data folder. This module is compiled
//! with `--features onnx`.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use albumen_ingest::{platform_dirs, IngestError};
use albumen_mcp::faces::export::{corner_means, decode_still};
use clap::Subcommand;

#[derive(Debug, Subcommand)]
pub enum Command {
    /// Write unnamed face candidates from read-only photo roots.
    ///
    /// JPEG and PNG are read on every platform. On macOS, HEIC, CR3, and DNG
    /// are read through ImageIO. Elsewhere those stills are counted and skipped.
    /// Video is skipped. The capture year is EXIF DateTimeOriginal, or
    /// `undated` when that tag is absent. Clustering is average linkage at
    /// cosine 0.363 within a year, so one bridging face does not chain two
    /// groups. The CSV `name` column is left blank. Embeddings stay in the
    /// data folder.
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
        /// Unused with `--crops-only`.
        #[arg(long, value_name = "DIR")]
        data_dir: Option<PathBuf>,
        /// Write missing crops from faces.csv. Does not detect or cluster.
        ///
        /// Reads `<out>/faces.csv` unless `--csv` is set. An existing crop
        /// file is left unchanged. New crops go under `<out>/crops`.
        #[arg(long)]
        crops_only: bool,
        /// CSV to read with `--crops-only`. Default: `<out>/faces.csv`.
        #[arg(long, value_name = "FILE", requires = "crops_only")]
        csv: Option<PathBuf>,
    },
    /// Print the decoded size and corner colors of stills. Writes nothing.
    ///
    /// Does not load YuNet or SFace and does not use the network. Each file
    /// is opened read-only. The two colors are the mean RGB of the top-left
    /// and bottom-right 10% of the oriented image.
    DecodeCheck {
        /// Still files.
        #[arg(required = true, value_name = "FILE")]
        files: Vec<PathBuf>,
    },
}

pub fn run(command: Command) -> Result<(), IngestError> {
    match command {
        Command::Export {
            root,
            out,
            data_dir,
            crops_only,
            csv,
        } => export(root, out, data_dir, crops_only, csv),
        Command::DecodeCheck { files } => decode_check(&files),
    }
}

fn decode_check(files: &[PathBuf]) -> Result<(), IngestError> {
    let mut failed = 0u32;
    for path in files {
        match describe_still(path) {
            Ok(line) => println!("{line}"),
            Err(err) => {
                eprintln!("albumen: {}: {err}", path.display());
                failed += 1;
            }
        }
    }
    if failed == 0 {
        Ok(())
    } else {
        Err(IngestError::Store {
            operation: "faces-decode-check",
            filename: files
                .first()
                .map(|path| path.display().to_string())
                .unwrap_or_default(),
            message: format!("{failed} stills were not decoded"),
        })
    }
}

fn describe_still(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|err| err.to_string())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|err| err.to_string())?;
    let ext = path.extension().and_then(|ext| ext.to_str()).unwrap_or("");
    let still = decode_still(&bytes, ext)?;
    let means = corner_means(&still.image);
    let tl = means.top_left;
    let br = means.bottom_right;
    Ok(format!(
        "{}\t{}x{}\ttl {},{},{}\tbr {},{},{}",
        path.display(),
        means.width,
        means.height,
        tl[0],
        tl[1],
        tl[2],
        br[0],
        br[1],
        br[2]
    ))
}

fn export(
    roots: Vec<PathBuf>,
    out: PathBuf,
    data_dir: Option<PathBuf>,
    crops_only: bool,
    csv: Option<PathBuf>,
) -> Result<(), IngestError> {
    if crops_only {
        return export_crops_only(roots, out, csv);
    }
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
    println!("  linkage: average");
    if report.skipped_heic > 0 {
        println!("  skipped_heic: {}", report.skipped_heic);
    }
    if report.skipped_cr3 > 0 {
        println!("  skipped_cr3: {}", report.skipped_cr3);
    }
    if report.skipped_dng > 0 {
        println!("  skipped_dng: {}", report.skipped_dng);
    }
    println!("  csv: {}", report.csv.display());
    println!("  crops: {}", report.crops.display());
    println!("  embeddings: {}", report.embeddings.display());
    println!("  data: {}", data_dir.display());
    println!("  photo roots: unchanged");
    Ok(())
}

fn export_crops_only(
    roots: Vec<PathBuf>,
    out: PathBuf,
    csv: Option<PathBuf>,
) -> Result<(), IngestError> {
    let csv = csv.unwrap_or_else(|| out.join("faces.csv"));
    let report = albumen_mcp::faces::export::write_missing_crops(&roots, &out, &csv, &mut |line| {
        eprintln!("albumen: {line}");
    })
    .map_err(|message| IngestError::Store {
        operation: "faces-crops",
        filename: out.display().to_string(),
        message,
    })?;
    println!("faces crops");
    println!("  roots: {}", roots.len());
    println!("  written: {}", report.written);
    println!("  kept: {}", report.kept);
    println!("  skipped: {}", report.skipped);
    println!("  csv: {}", csv.display());
    println!("  crops: {}", report.crops.display());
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
