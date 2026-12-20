// SPDX-License-Identifier: Apache-2.0

//! `albumen export`, `albumen import-takeout`, `albumen import-icloud`,
//! `albumen scan`, `albumen ledger`, `albumen verify-manifest`, `albumen family`,
//! `albumen compare-import`, and `albumen browse`.
//!
//! Export is `copy_verify` across a library. It does not modify sources and
//! it does not overwrite a destination that differs. Without `--apply` or
//! `--execute` it prints the plan and writes nothing. Takeout and iCloud
//! import read the download or library and copy into a directory you choose.
//! Scan only reads the source and writes a JSONL manifest outside that tree.

// IngestError is the library's error. The CLI prints it; it does not reshape it.
#![allow(clippy::result_large_err)]

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use albumen_ingest::{
    default_archive_config_dir, dest, export_tree, import_icloud, import_takeout_with,
    library_lock::{LibraryLock, LibraryLockError},
    parse_manifest, plan_icloud, plan_takeout, platform_dirs, scan_tree, verify_scan_manifest,
    verify_tree, walk_sorted, write_manifest, DirectoryTree, ExportDest, IngestError,
    ManifestEntry, S3Config, S3Store, SourceRoot, WalkControl,
};
use clap::{CommandFactory, Parser, Subcommand};
use clap_complete::Shell;

mod browse;
mod family;
mod gui;
mod receive;

#[derive(Debug, Parser)]
#[command(
    name = "albumen",
    version,
    about = "Bit-exact photo library export, Takeout import, iCloud import, read-only scan, ledger, family namespaces, a read-only import comparison, and a browser for the library on this computer. Export, import, and family writes require --apply or --execute. ledger, platform-dirs, and compare-import create nothing. browse listens on 127.0.0.1."
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Copy the library and sidecars to a directory or s3://bucket/prefix.
    ///
    /// Without `--apply` or `--execute`, print the plan and write nothing.
    Export {
        /// Library root. Files under it are not modified.
        #[arg(long)]
        from: PathBuf,
        /// Destination directory, or s3://bucket/prefix.
        #[arg(long)]
        to: String,
        /// SHA-256 manifest to write. Defaults to <to>/ALBUMEN-MANIFEST.txt for a directory.
        #[arg(long)]
        manifest: Option<PathBuf>,
        /// Copy the files. Without this or `--execute`, print the plan and write nothing.
        #[arg(long)]
        apply: bool,
        /// Same as `--apply`.
        #[arg(long)]
        execute: bool,
    },
    /// Print the platform config and data directories. Creates nothing.
    ///
    /// Linux uses XDG, macOS uses ~/Library/Application Support, and Windows
    /// uses the roaming Known Folder. These paths are not used unless you
    /// pass them to another command.
    PlatformDirs,
    /// Read a library and write a JSONL manifest outside it.
    ///
    /// The source is opened read-only. Scan does not write the source.
    /// A size or mtime change during the read is recorded on that line as
    /// `drift`, with the before and after values. The manifest is refused
    /// when it resolves inside the library. Running the command again
    /// continues after the last complete line.
    Scan {
        /// Library root.
        dir: PathBuf,
        /// JSONL manifest to write. Must not resolve inside the library.
        #[arg(long)]
        manifest: PathBuf,
        /// Ledger directory. Default: under ALBUMEN_HOME or the platform data
        /// directory, keyed by source. Refused inside the source or its parent.
        #[arg(long)]
        ledger: Option<PathBuf>,
    },
    /// Copy a Google Takeout archive or extracted folder into a library.
    ///
    /// The source is opened read-only. Each file is copy-verified. Takeout
    /// JSON stays byte-for-byte beside its original. Capture time and GPS are
    /// written into a new Albumen sidecar and are not written into the
    /// original. Without `--apply` or `--execute`, print the plan and write
    /// nothing. The command exits non-zero when the reconciliation report
    /// does not match.
    ImportTakeout {
        /// Directory of split .zip and .tgz parts, one archive, or an extracted folder.
        #[arg(long)]
        from: PathBuf,
        /// Destination library. Must not be the archive directory.
        #[arg(long)]
        to: PathBuf,
        /// JSONL reconciliation report, outside the archives and the library.
        #[arg(long)]
        report: PathBuf,
        /// Write a new XMP file rendered from each Takeout JSON.
        ///
        /// Off by default. The original's bytes and mtime are not changed.
        #[arg(long)]
        derive_xmp: bool,
        /// Copy the files. Without this or `--execute`, print the plan and write nothing.
        #[arg(long)]
        apply: bool,
        /// Same as `--apply`.
        #[arg(long)]
        execute: bool,
    },
    /// Copy an iCloud Photos download, export, or Photos library.
    ///
    /// The source is opened read-only. A folder of zip parts and Photo Details
    /// CSVs is a multi-part download: the archives are streamed and the CSVs
    /// are copied byte-for-byte. A Photos library database is opened in
    /// SQLite read-only immutable mode. Album, favorite, caption, capture time,
    /// and GPS metadata is written beside the original and is not written back
    /// into the library. Without `--apply` or `--execute`, print the plan and
    /// write nothing. The command exits non-zero when the reconciliation
    /// report does not match.
    ImportIcloud {
        /// Export directory, `.photoslibrary` bundle, or one `.zip`/`.tgz` download.
        #[arg(long)]
        from: PathBuf,
        /// Destination library. Must not overlap the source.
        #[arg(long)]
        to: PathBuf,
        /// JSONL reconciliation report, outside the source and the library.
        #[arg(long)]
        report: PathBuf,
        /// Copy the files. Without this or `--execute`, print the plan and write nothing.
        #[arg(long)]
        apply: bool,
        /// Same as `--apply`.
        #[arg(long)]
        execute: bool,
    },
    /// Per-member namespaces, a signed album manifest, invite, and revoke.
    Family {
        #[command(subcommand)]
        action: family::Command,
    },
    /// Hide or unhide a stored original in a receiver library, on this copy only.
    ///
    /// Writes only `{name}.albumen-tombstone`. Never unlinks the original or
    /// the tombstone. Dry-run unless --apply/--execute.
    Receive {
        #[command(subcommand)]
        action: receive::Command,
    },
    /// List every stored file, every analysis, and every recorded destination.
    ///
    /// The library is opened read-only. The command hashes the files already
    /// in it and reads the logs beside it. It does not open a network connection
    /// and it does not write the library.
    Ledger {
        /// Library root.
        #[arg(long)]
        library: PathBuf,
        /// Extra connection log. The library's own ledger log is always read.
        #[arg(long)]
        connection_log: Option<PathBuf>,
        /// Ledger directory used by an earlier `scan --ledger`.
        #[arg(long)]
        ledger: Option<PathBuf>,
        /// Print JSON. The default is a short text account.
        #[arg(long)]
        json: bool,
    },
    /// Hash the exported files, or a scan manifest, and compare them.
    VerifyManifest {
        #[arg(long)]
        manifest: PathBuf,
        /// Directory or s3://bucket/prefix that was exported. Scan manifests
        /// are compared with a local directory.
        #[arg(long)]
        against: String,
    },
    /// Print a shell completion script to stdout.
    ///
    /// Writes nothing except the script. Redirect it into your shell's
    /// completion directory. The README shows each shell.
    Completions {
        /// Shell to generate the script for.
        shell: Shell,
    },
    /// Compare a reference folder with an import destination. Writes neither tree.
    ///
    /// The report is a SHA-256 multiset, so a flat reference can match a dated
    /// destination. `--since` limits the reference to files whose mtime is at
    /// or after that unix second. The destination is still read in full.
    CompareImport {
        /// Reference folder. Opened read-only.
        #[arg(long)]
        reference: PathBuf,
        /// Albumen destination folder. Opened read-only.
        #[arg(long)]
        destination: PathBuf,
        /// Unix seconds. Older reference files stay out of the multiset.
        #[arg(long)]
        since: Option<i64>,
        /// Undated folder name inside the destination.
        #[arg(long, default_value = "unsorted")]
        undated_folder: String,
        /// Fixed offset for a UTC-only video, such as `-07:00` or `Z`.
        #[arg(long)]
        timezone: Option<String>,
    },
    /// Build or search the visual index kept in the data folder.
    Semantic {
        #[command(subcommand)]
        action: SemanticCommand,
    },
    /// Show the write gate. Calls `apply_check` and writes nothing in the library.
    ///
    /// Listens on 127.0.0.1. Without `--apply` or `--execute`, the page shows
    /// a plan. A name also stays a plan until the page is opened with `confirm=1`.
    Gui {
        /// Library root. Opened for reading. This command does not change it.
        #[arg(long)]
        library: PathBuf,
        /// Port. 0 picks a free port.
        #[arg(long, default_value_t = 0)]
        port: u16,
        /// Same flag as albumen-mcp. Without it, apply_check stays a plan.
        #[arg(long)]
        apply: bool,
        /// Same as `--apply`.
        #[arg(long)]
        execute: bool,
        /// Open the page in a browser.
        #[arg(long)]
        open: bool,
    },
    /// Copy a source tree into an archive layout.
    ///
    /// The source is opened read-only. The default layout is
    /// `YYYY/YYYY-MM-DD/<original name>`. Identical bytes are stored once,
    /// and every source path for that hash is logged. Dot-files, AppleDouble
    /// names, zero-byte files, and partial files are skipped. `--dry-run`
    /// only reads the source. `--resume` continues from the journal in the
    /// data folder. `--preset chronoframe` selects the legacy dated category
    /// layout.
    Archive {
        #[command(subcommand)]
        action: Option<ArchiveAction>,
        /// Saved archive location name from `albumen archive configure`.
        #[arg(long)]
        name: Option<String>,
        /// Folder of originals. Opened read-only.
        #[arg(long)]
        source: Option<PathBuf>,
        /// Directory, mounted share, `s3://bucket/prefix`, or `smb://host/share`.
        #[arg(long)]
        dest: Option<String>,
        /// Include only items captured in these calendar years (repeatable).
        #[arg(long = "year")]
        years: Vec<u16>,
        /// Include only items in these inclusive ISO date ranges `YYYY-MM-DD..YYYY-MM-DD` (repeatable).
        #[arg(long = "range")]
        ranges: Vec<String>,
        /// Also include items with no resolved capture date when filtering by year or range.
        #[arg(long)]
        include_undated: bool,
        /// Read the source and print counts. Writes nothing.
        #[arg(long)]
        dry_run: bool,
        /// Continue from the journal. Verified files are left in place.
        #[arg(long)]
        resume: bool,
        /// `default` or `chronoframe`.
        #[arg(long, default_value = "default")]
        preset: String,
        /// Directory pattern. The original file name is added after it.
        #[arg(long)]
        layout: Option<String>,
        /// `content`, `same-name`, or `none`.
        #[arg(long)]
        dedupe: Option<String>,
        /// `skip` or `copy`.
        #[arg(long)]
        zero_byte: Option<String>,
        /// `albumen` (`name__2.ext`) or `chrono` (`name_1.ext`).
        #[arg(long)]
        collision: Option<String>,
        /// Free space to leave on a directory destination. Default `1G`.
        #[arg(long)]
        reserve: Option<String>,
        /// Albumen data directory for configs and journals. Refused inside the source.
        #[arg(long)]
        data_dir: Option<PathBuf>,
        /// Copy one generated stream of this size and print a rate.
        #[arg(long)]
        synthetic_size: Option<String>,
        /// Extrapolate the measured rate to this size, such as `14.6T`.
        #[arg(long)]
        eta_for: Option<String>,
        /// Zone for a video that stores UTC. `local` is the default. A fixed
        /// offset looks like `-07:00` or `Z`.
        #[arg(long)]
        timezone: Option<String>,
    },
    /// Open the library in the browser on this computer.
    ///
    /// Listens on 127.0.0.1 port 47820 unless `--bind` or `--port` names
    /// another address. `ALBUMEN_BIND` and `ALBUMEN_PORT` apply when the
    /// flags are omitted. A per-session token stays on this machine. The
    /// page is embedded in this binary. Albumen writes its own files in
    /// the data folder and leaves the photo folder as it is.
    Browse {
        /// Photo folder. When omitted, `ALBUMEN_LIBRARY` is used, then the
        /// folder saved in the data folder. When none is saved, the page
        /// asks for one.
        #[arg(long)]
        library: Option<PathBuf>,
        /// Port. Default 47820. 0 picks a free port.
        #[arg(long)]
        port: Option<u16>,
        /// Address to listen on. Default 127.0.0.1. Use 0.0.0.0 to serve
        /// the local network.
        #[arg(long)]
        bind: Option<std::net::IpAddr>,
        /// Print the address and leave the browser closed.
        #[arg(long)]
        no_open: bool,
    },
}

#[derive(Debug, Subcommand)]
enum SemanticCommand {
    /// Read photos and store vectors in the data folder.
    ///
    /// Originals and cached thumbnails are read only. `--download` fetches the
    /// pinned CLIP weights into the data folder and checks their SHA-256.
    /// `--limit` embeds at most that many new photos; run the command again
    /// to continue.
    Index {
        /// Library root. Files under it are not modified.
        #[arg(long)]
        library: PathBuf,
        /// Download the pinned CLIP model into the data folder.
        #[arg(long)]
        download: bool,
        /// Embed at most this many new photos, then stop.
        #[arg(long)]
        limit: Option<usize>,
    },
    /// Find photos whose picture is close to these words.
    Search {
        /// Words to compare with each indexed photo.
        query: String,
        /// Library root. The index is read from the data folder.
        #[arg(long)]
        library: PathBuf,
        /// How many photos to print.
        #[arg(long, default_value_t = 20)]
        limit: usize,
        /// Keep scores at or above this cosine, from 0 to 1.
        #[arg(long)]
        threshold: Option<f32>,
    },
}

/// Albumen's data folder: `ALBUMEN_HOME`, otherwise the platform data directory.
pub(crate) fn library_data_dir() -> PathBuf {
    default_archive_config_dir()
}

/// Refuse a data folder that resolves inside a photo folder, then take the lock.
pub(crate) fn hold_library_lock_for(
    data_dir: &Path,
    source: Option<&Path>,
) -> Result<LibraryLock, IngestError> {
    if let Some(source) = source {
        if source.is_dir() {
            SourceRoot::open(source)?.refuse_inside(data_dir)?;
        }
    }
    hold_library_lock(data_dir)
}

/// Hold `<data_dir>/albumen.lock` for a library-owning or mutating command.
/// The lock lives only in Albumen's data folder.
pub(crate) fn hold_library_lock(data_dir: &Path) -> Result<LibraryLock, IngestError> {
    LibraryLock::acquire(data_dir).map_err(lock_error)
}

fn lock_error(err: LibraryLockError) -> IngestError {
    match err {
        LibraryLockError::InUse { ref data_dir, .. } => IngestError::Store {
            operation: "library",
            filename: data_dir.display().to_string(),
            message: err.to_string(),
        },
        LibraryLockError::Io(inner) => *inner,
    }
}

fn semantic_command(action: SemanticCommand) -> Result<(), IngestError> {
    match action {
        SemanticCommand::Index {
            library,
            download,
            limit,
        } => {
            let _lock = hold_library_lock_for(&library_data_dir(), Some(&library))?;
            let value =
                albumen_mcp::semantic::index(&library, download, limit, true).map_err(|err| {
                    IngestError::Store {
                        operation: "semantic",
                        filename: library.display().to_string(),
                        message: err,
                    }
                })?;
            println!("visual index");
            println!(
                "  model: {} {}",
                value["model_id"].as_str().unwrap_or(""),
                value["model_version"].as_str().unwrap_or("")
            );
            println!("  embedded: {}", value["embedded"].as_u64().unwrap_or(0));
            println!("  kept: {}", value["kept"].as_u64().unwrap_or(0));
            println!("  remaining: {}", value["remaining"].as_u64().unwrap_or(0));
            println!("  count: {}", value["count"].as_u64().unwrap_or(0));
            Ok(())
        }
        SemanticCommand::Search {
            query,
            library,
            limit,
            threshold,
        } => {
            let value = albumen_mcp::semantic::search(&library, &query, limit, threshold).map_err(
                |err| IngestError::Store {
                    operation: "semantic",
                    filename: library.display().to_string(),
                    message: err,
                },
            )?;
            let Some(rows) = value.get("matches").and_then(|matches| matches.as_array()) else {
                return Ok(());
            };
            for row in rows {
                let score = row
                    .get("score")
                    .and_then(|score| score.as_f64())
                    .unwrap_or(0.0);
                let path = row.get("path").and_then(|path| path.as_str()).unwrap_or("");
                println!("{score:.6}\t{path}");
            }
            Ok(())
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("albumen: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), IngestError> {
    let cli = Cli::parse();
    match cli.command {
        Command::Export {
            from,
            to,
            manifest,
            apply,
            execute,
        } => {
            let manifest_path = match manifest {
                Some(path) => path,
                None => default_manifest(&to)?,
            };
            refuse_export_targets(&from, &to, &manifest_path)?;
            if !(apply || execute) {
                return print_export_plan(&from, &to, &manifest_path);
            }
            let _lock = hold_library_lock_for(&library_data_dir(), Some(&from))?;
            albumen_ingest::ledger::anchor(&from, "export");
            let dest = open_target(&to)?;
            let source = SourceRoot::open(&from)?;
            let entries = export_tree(&source, dest.as_ref())?;
            refuse_clobber(&manifest_path, &to, &entries)?;
            write_manifest(&manifest_path, &entries)?;
            println!("exported {} files to {to}", entries.len());
            println!("manifest {}", manifest_path.display());
            Ok(())
        }
        Command::Scan {
            dir,
            manifest,
            ledger,
        } => {
            let _lock = hold_library_lock_for(&library_data_dir(), Some(&dir))?;
            let source = SourceRoot::open(&dir)?;
            if let Some(ledger) = ledger.as_deref() {
                albumen_ingest::ledger::set_ledger_dir(ledger, source.canonical())?;
            }
            let stats = scan_tree(&source, &manifest)?;
            println!(
                "scanned {} files ({} bytes) into {}",
                stats.files,
                stats.bytes,
                manifest.display()
            );
            Ok(())
        }
        Command::ImportTakeout {
            from,
            to,
            report,
            derive_xmp,
            apply,
            execute,
        } => {
            albumen_ingest::family::refuse_shared_write_root(&to)?;
            if !(apply || execute) {
                let plan = plan_takeout(&from, &to, &report)?;
                println!("dry-run: no files written. Pass --apply or --execute to copy.");
                println!("import-takeout");
                println!("  from: {}", from.display());
                println!("  to: {}", to.display());
                println!("  report: {}", report.display());
                println!("  files: {}", plan.files);
                println!("  unmatched: {}", plan.unmatched.len());
                for name in &plan.unmatched {
                    println!("  unmatched-file: {name}");
                }
                for stem in &plan.motion_photos {
                    println!("  motion-photo: {stem}");
                }
                if derive_xmp {
                    println!("  derive-xmp: on --apply");
                }
                return Ok(());
            }
            let data_dir = library_data_dir();
            if to.is_dir() {
                SourceRoot::open(&to)?.refuse_inside(&data_dir)?;
            }
            let _lock = hold_library_lock_for(&data_dir, Some(&from))?;
            let outcome = import_takeout_with(&from, &to, &report, derive_xmp)?;
            println!(
                "imported {} files ({} in, {} unmatched) to {}",
                outcome.count_out,
                outcome.count_in,
                outcome.unmatched,
                to.display()
            );
            println!("report {}", report.display());
            Ok(())
        }
        Command::ImportIcloud {
            from,
            to,
            report,
            apply,
            execute,
        } => {
            albumen_ingest::family::refuse_shared_write_root(&to)?;
            if !(apply || execute) {
                let plan = plan_icloud(&from, &to, &report)?;
                println!("dry-run: no files written. Pass --apply or --execute to copy.");
                println!("import-icloud");
                println!("  from: {}", from.display());
                println!("  to: {}", to.display());
                println!("  report: {}", report.display());
                println!("  files: {}", plan.files);
                println!("  unmatched: {}", plan.unmatched.len());
                for name in &plan.unmatched {
                    println!("  unmatched-file: {name}");
                }
                for stem in &plan.live_photos {
                    println!("  live-photo: {stem}");
                }
                return Ok(());
            }
            let data_dir = library_data_dir();
            if to.is_dir() {
                SourceRoot::open(&to)?.refuse_inside(&data_dir)?;
            }
            let _lock = hold_library_lock_for(&data_dir, Some(&from))?;
            let outcome = import_icloud(&from, &to, &report)?;
            println!(
                "imported {} files ({} in) to {}",
                outcome.count_out,
                outcome.count_in,
                to.display()
            );
            println!("report {}", report.display());
            Ok(())
        }
        Command::Family { action } => {
            let _lock = if family::writes(&action) {
                Some(hold_library_lock(&library_data_dir())?)
            } else {
                None
            };
            family::run(action)
        }
        Command::Receive { action } => {
            let _lock = if receive::writes(&action) {
                Some(hold_library_lock(&library_data_dir())?)
            } else {
                None
            };
            receive::run(action)
        }
        Command::Ledger {
            library,
            connection_log,
            ledger: ledger_dir,
            json,
        } => {
            if let Some(dir) = ledger_dir.as_deref() {
                albumen_ingest::ledger::set_ledger_dir(dir, &library)?;
            }
            let ledger = albumen_ingest::ledger::build(&library, connection_log.as_deref())?;
            if json {
                println!("{}", ledger.to_json()?);
            } else {
                print!("{}", ledger.to_text());
            }
            Ok(())
        }
        Command::PlatformDirs => {
            let (config, data) = platform_dirs()?;
            println!("platform-dirs");
            println!("  config: {}", config.display());
            println!("  data: {}", data.display());
            println!("  creates: nothing");
            Ok(())
        }
        Command::VerifyManifest { manifest, against } => {
            if manifest_is_jsonl(&manifest)? {
                if against.starts_with("s3://") {
                    return Err(IngestError::Store {
                        operation: "verify-manifest",
                        filename: against,
                        message: "a scan manifest is verified against a local directory"
                            .to_string(),
                    });
                }
                let source = SourceRoot::open(Path::new(&against))?;
                verify_scan_manifest(&manifest, &source, &mut |drift| {
                    println!("{} {} {}", drift.kind, drift.path, drift.detail);
                })?;
                println!("verified scan manifest against {against}");
                return Ok(());
            }
            let text = std::fs::read_to_string(&manifest).map_err(|err| IngestError::Io {
                path: manifest.clone(),
                source: err,
            })?;
            let entries = parse_manifest(&text)?;
            let dest = open_target(&against)?;
            let ignore = manifest_ignore(&manifest, &against)?;
            verify_tree(&entries, dest.as_ref(), &ignore)?;
            let count = entries.len() as u64;
            println!("verified {count} files in {against}");
            println!(
                "{{\"summary\":true,\"count_in\":{count},\"count_out\":{count},\"mismatched\":0}}"
            );
            Ok(())
        }
        Command::CompareImport {
            reference,
            destination,
            since,
            undated_folder,
            timezone,
        } => compare_import(reference, destination, since, undated_folder, timezone),
        Command::Completions { shell } => {
            let mut cmd = Cli::command();
            clap_complete::generate(shell, &mut cmd, "albumen", &mut std::io::stdout());
            Ok(())
        }
        Command::Semantic { action } => semantic_command(action),
        Command::Gui {
            library,
            port,
            apply,
            execute,
            open,
        } => {
            let _lock = hold_library_lock_for(&library_data_dir(), Some(&library))?;
            gui::run(library, port, apply || execute, open)
        }
        Command::Browse {
            library,
            port,
            bind,
            no_open,
        } => browse::run(library, port, bind, !no_open),
        Command::Archive {
            action,
            name,
            source,
            dest,
            years,
            ranges,
            include_undated,
            dry_run,
            resume,
            preset,
            layout,
            dedupe,
            zero_byte,
            collision,
            reserve,
            data_dir,
            synthetic_size,
            eta_for,
            timezone,
        } => match action {
            Some(action) => archive_action_command(action),
            None if dry_run => archive_command(
                name,
                source,
                dest,
                years,
                ranges,
                include_undated,
                dry_run,
                resume,
                preset,
                layout,
                dedupe,
                zero_byte,
                collision,
                reserve,
                data_dir,
                synthetic_size,
                eta_for,
                timezone,
            ),
            None => {
                let lock_dir = data_dir.clone().unwrap_or_else(library_data_dir);
                let _lock = hold_library_lock_for(&lock_dir, source.as_deref())?;
                archive_command(
                    name,
                    source,
                    dest,
                    years,
                    ranges,
                    include_undated,
                    dry_run,
                    resume,
                    preset,
                    layout,
                    dedupe,
                    zero_byte,
                    collision,
                    reserve,
                    data_dir,
                    synthetic_size,
                    eta_for,
                    timezone,
                )
            }
        },
    }
}

#[derive(Debug, Subcommand)]
enum ArchiveAction {
    /// Save or update a named archive location in Albumen's data folder.
    Configure {
        /// Safe slug for this archive location (stored as `<data_dir>/archives/<name>.json`).
        #[arg(long)]
        name: String,
        /// Directory, mounted share, `s3://bucket/prefix`, or `smb://host/share`.
        #[arg(long)]
        dest: String,
        /// Keep only items captured in these calendar years (repeatable).
        #[arg(long = "year")]
        years: Vec<u16>,
        /// Keep only items in these inclusive ISO date ranges `YYYY-MM-DD..YYYY-MM-DD` (repeatable).
        #[arg(long = "range")]
        ranges: Vec<String>,
        /// Keep every non-skipped item in the library (default when no year/range is passed).
        #[arg(long)]
        all: bool,
        /// Include items with no resolved capture date when selecting years or ranges.
        #[arg(long)]
        include_undated: bool,
        /// Directory pattern. Default `{YYYY}/{YYYY-MM-DD}`.
        #[arg(long)]
        layout: Option<String>,
        /// `content`, `same-name`, or `none`. Default `content`.
        #[arg(long)]
        dedupe: Option<String>,
        /// Free space to leave on a directory destination. Default `1G`.
        #[arg(long)]
        reserve: Option<String>,
        /// Zone for a video that stores UTC. `local` is the default.
        #[arg(long)]
        timezone: Option<String>,
        /// Albumen data directory where configs live. Default: the platform data folder.
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// List configured archive locations.
    List {
        /// Albumen data directory where configs live.
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
    /// Print one configured archive location.
    Show {
        /// Name of the archive location.
        #[arg(long)]
        name: String,
        /// Albumen data directory where configs live.
        #[arg(long)]
        data_dir: Option<PathBuf>,
    },
}

fn archive_action_command(action: ArchiveAction) -> Result<(), IngestError> {
    use albumen_ingest::{
        build_selection_from_flags, default_archive_config_dir, format_archive_config,
        list_archive_configs, load_archive_config, parse_size, save_archive_config,
        ArchiveLocationConfig,
    };
    match action {
        ArchiveAction::Configure {
            name,
            dest,
            years,
            ranges,
            all,
            include_undated,
            layout,
            dedupe,
            reserve,
            timezone,
            data_dir,
        } => {
            let config_dir = data_dir.unwrap_or_else(default_archive_config_dir);
            let _lock = hold_library_lock(&config_dir)?;
            let mut config = ArchiveLocationConfig::new(name, dest)?;
            config.selection = build_selection_from_flags(all, &years, &ranges, include_undated)?;
            if let Some(layout) = layout {
                config.layout = layout;
            }
            if let Some(dedupe) = dedupe {
                config.dedupe = dedupe;
            }
            if let Some(reserve) = reserve {
                config.reserve_bytes = parse_size(&reserve)?;
            }
            if let Some(timezone) = timezone {
                config.timezone = timezone;
            }
            let path = save_archive_config(&config_dir, &config)?;
            println!("configured archive '{}' at {}", config.name, path.display());
            println!("{}", format_archive_config(&config));
            Ok(())
        }
        ArchiveAction::List { data_dir } => {
            let config_dir = data_dir.unwrap_or_else(default_archive_config_dir);
            let configs = list_archive_configs(&config_dir)?;
            if configs.is_empty() {
                println!("no archive locations configured");
            } else {
                for cfg in configs {
                    println!("{}\t{}\t{}", cfg.name, cfg.dest, cfg.selection.summary());
                }
            }
            Ok(())
        }
        ArchiveAction::Show { name, data_dir } => {
            let config_dir = data_dir.unwrap_or_else(default_archive_config_dir);
            let config = load_archive_config(&config_dir, &name)?;
            println!("{}", format_archive_config(&config));
            Ok(())
        }
    }
}

fn archive_zone(text: &str) -> Result<Option<i32>, IngestError> {
    if text.eq_ignore_ascii_case("local") {
        return Ok(None);
    }
    albumen_ingest::import_dest::parse_offset(text)
        .map(Some)
        .map_err(|err| IngestError::Store {
            operation: "archive",
            filename: text.to_string(),
            message: err.to_string(),
        })
}

#[allow(clippy::too_many_arguments)]
fn archive_command(
    name: Option<String>,
    source: Option<PathBuf>,
    dest: Option<String>,
    years: Vec<u16>,
    ranges: Vec<String>,
    include_undated: bool,
    dry_run: bool,
    resume: bool,
    preset: String,
    layout: Option<String>,
    dedupe: Option<String>,
    zero_byte: Option<String>,
    collision: Option<String>,
    reserve: Option<String>,
    data_dir: Option<PathBuf>,
    synthetic_size: Option<String>,
    eta_for: Option<String>,
    timezone: Option<String>,
) -> Result<(), IngestError> {
    use albumen_ingest::{
        build_selection_from_flags, default_archive_config_dir, format_report, load_archive_config,
        parse_size, run_archive, ArchiveOptions, ArchiveRules, MetadataDates, Preset, VolumeFree,
    };
    let source = source.ok_or_else(|| IngestError::Store {
        operation: "archive",
        filename: "--source".to_string(),
        message: "--source is required when running an archive sync".to_string(),
    })?;
    let loaded = if let Some(ref archive_name) = name {
        let config_dir = data_dir.clone().unwrap_or_else(default_archive_config_dir);
        Some(load_archive_config(&config_dir, archive_name)?)
    } else {
        None
    };
    let dest = match (dest, loaded.as_ref()) {
        (Some(d), _) => d,
        (None, Some(cfg)) => cfg.dest.clone(),
        (None, None) => {
            return Err(IngestError::Store {
                operation: "archive",
                filename: "--dest".to_string(),
                message: "pass --dest or --name <archive-location>".to_string(),
            });
        }
    };
    let effective_layout = layout.or_else(|| loaded.as_ref().map(|c| c.layout.clone()));
    let effective_dedupe = dedupe.or_else(|| loaded.as_ref().map(|c| c.dedupe.clone()));
    let mut rules = ArchiveRules::preset(Preset::parse(&preset)?).apply_flags(
        effective_layout,
        effective_dedupe.as_deref(),
        zero_byte.as_deref(),
        collision.as_deref(),
    )?;
    let has_inline_selection = !years.is_empty() || !ranges.is_empty() || include_undated;
    rules.selection = if has_inline_selection {
        build_selection_from_flags(false, &years, &ranges, include_undated)?
    } else if let Some(ref cfg) = loaded {
        cfg.selection.clone()
    } else {
        albumen_ingest::ArchiveSelection::All
    };
    let timezone = timezone
        .or_else(|| loaded.as_ref().map(|c| c.timezone.clone()))
        .unwrap_or_else(|| "local".to_string());
    let reserve_bytes = match (reserve, loaded.as_ref()) {
        (Some(text), _) => parse_size(&text)?,
        (None, Some(cfg)) => cfg.reserve_bytes,
        (None, None) => parse_size("1G")?,
    };
    let meta_home = data_dir.clone().unwrap_or_else(default_archive_config_dir);
    let journal_dir = if let Some(path) = data_dir {
        if let Some(ref archive_name) = name {
            path.join("journals").join(archive_name)
        } else {
            path
        }
    } else if synthetic_size.is_some() {
        std::env::temp_dir().join(format!("albumen-archive-{}", std::process::id()))
    } else if let Some(ref archive_name) = name {
        albumen_ingest::ledger::directory(&source)
            .join("archive")
            .join(archive_name)
    } else {
        albumen_ingest::ledger::directory(&source).join("archive")
    };
    let data_dir = journal_dir;
    let dates = MetadataDates {
        policy: rules.date_policy,
        zone_offset: archive_zone(&timezone)?,
    };
    let space = VolumeFree;
    let synthetic_bytes = synthetic_size.as_deref().map(parse_size).transpose()?;
    let eta_for = eta_for.as_deref().map(parse_size).transpose()?;
    let options = ArchiveOptions {
        source: &source,
        dest: &dest,
        rules,
        dry_run,
        resume,
        reserve_bytes,
        data_dir: &data_dir,
        user_meta_dir: Some(&meta_home),
        dates: &dates,
        space: &space,
        control: None,
        synthetic_bytes,
        eta_for,
    };
    let report = run_archive(&options, &mut |event| match event {
        albumen_ingest::ArchiveEvent::Skipped { source, reason } => {
            println!("skipped {source} {reason}");
        }
        albumen_ingest::ArchiveEvent::Stored {
            source,
            stored,
            sha256,
        } => {
            println!("stored {stored} from {source} {sha256}");
        }
        albumen_ingest::ArchiveEvent::Duplicate {
            source,
            stored,
            sha256,
        } => {
            println!("duplicate {source} -> {stored} {sha256}");
        }
        albumen_ingest::ArchiveEvent::Stopped => println!("stopped"),
        albumen_ingest::ArchiveEvent::Progress { mib_s, eta } => {
            println!("throughput: {mib_s} MiB/s eta: {eta}");
        }
    })?;
    println!("{}", format_report(&report));
    Ok(())
}

fn compare_import(
    reference: PathBuf,
    destination: PathBuf,
    since: Option<i64>,
    undated_folder: String,
    timezone: Option<String>,
) -> Result<(), IngestError> {
    use albumen_ingest::import_dest::{
        compare_trees, parse_offset, summary, CivilDay, CompareOptions, ExifToolClocks,
    };
    let dest_offset_seconds = match timezone {
        Some(text) => Some(parse_offset(&text).map_err(|err| IngestError::Store {
            operation: "compare-import",
            filename: text,
            message: err.to_string(),
        })?),
        None => None,
    };
    let options = CompareOptions {
        undated_folder,
        since_unix_secs: since,
        dest_offset_seconds,
        today: CivilDay::today_utc(),
    };
    let report =
        compare_trees(&reference, &destination, &options, &ExifToolClocks).map_err(|err| {
            IngestError::Store {
                operation: "compare-import",
                filename: reference.display().to_string(),
                message: err.to_string(),
            }
        })?;
    print!("{}", summary(&report));
    println!(
        "{}",
        serde_json::to_string_pretty(&report).map_err(|err| IngestError::Store {
            operation: "compare-import",
            filename: String::new(),
            message: err.to_string(),
        })?
    );
    Ok(())
}

fn refuse_export_targets(from: &Path, to: &str, manifest: &Path) -> Result<(), IngestError> {
    let source = SourceRoot::open(from)?;
    if !to.starts_with("s3://") {
        let dest = Path::new(to);
        source.refuse_destination(dest)?;
        albumen_ingest::family::refuse_shared_write_root(dest)?;
    }
    source.refuse_destination(manifest)
}

fn print_export_plan(from: &Path, to: &str, manifest: &Path) -> Result<(), IngestError> {
    if !from.is_dir() {
        return Err(IngestError::NotAFile(from.to_path_buf()));
    }
    println!(
        "dry-run: no files written and no network connections opened. Pass --apply or --execute to copy."
    );
    println!("export");
    println!("  from: {}", from.display());
    println!("  to: {to}");
    println!("  manifest: {}", manifest.display());
    if to.starts_with("s3://") {
        println!("  network: on --apply, connect to ALBUMEN_S3_ENDPOINT and write objects");
    } else {
        println!("  network: none");
    }
    let source = SourceRoot::open(from)?;
    let mut files = 0u64;
    let mut bytes = 0u64;
    walk_sorted(from, None, &mut |relative| {
        let full = from.join(relative);
        let len = source
            .metadata_nofollow(&full)
            .map(|meta| meta.len())
            .unwrap_or(0);
        println!("  {relative}");
        files += 1;
        bytes += len;
        WalkControl::Continue
    })?;
    println!("  files: {files}");
    println!("  bytes: {bytes}");
    Ok(())
}

fn manifest_is_jsonl(path: &Path) -> Result<bool, IngestError> {
    let mut file = std::fs::File::open(path).map_err(|err| IngestError::Io {
        path: path.to_path_buf(),
        source: err,
    })?;
    let mut buf = [0u8; 64];
    let n = std::io::Read::read(&mut file, &mut buf).map_err(|err| IngestError::Io {
        path: path.to_path_buf(),
        source: err,
    })?;
    let text = String::from_utf8_lossy(&buf[..n]);
    Ok(text.trim_start().starts_with('{'))
}

fn open_target(spec: &str) -> Result<Box<dyn ExportDest>, IngestError> {
    if let Some(rest) = spec.strip_prefix("s3://") {
        let (bucket, prefix) = split_s3(rest)?;
        let mut config = S3Config::from_env()?;
        config.bucket = bucket;
        config.prefix = prefix;
        let store = S3Store::connect(config)?;
        Ok(Box::new(store))
    } else {
        dest::create_dir_all(Path::new(spec))?;
        Ok(Box::new(DirectoryTree::new(spec)))
    }
}

fn split_s3(rest: &str) -> Result<(String, String), IngestError> {
    let rest = rest.trim_end_matches('/');
    if rest.is_empty() || rest.contains(' ') {
        return Err(IngestError::Store {
            operation: "s3",
            filename: rest.to_string(),
            message: "expected s3://bucket or s3://bucket/prefix".to_string(),
        });
    }
    let (bucket, prefix) = match rest.split_once('/') {
        Some((bucket, prefix)) => (bucket.to_string(), prefix.to_string()),
        None => (rest.to_string(), String::new()),
    };
    if bucket.is_empty() || prefix.contains("//") || prefix.split('/').any(|part| part == "..") {
        return Err(IngestError::UnsafeFilename {
            filename: rest.to_string(),
        });
    }
    Ok((bucket, prefix))
}

fn default_manifest(to: &str) -> Result<PathBuf, IngestError> {
    if to.starts_with("s3://") {
        return Err(IngestError::Store {
            operation: "manifest",
            filename: to.to_string(),
            message: "pass --manifest when exporting to S3".to_string(),
        });
    }
    Ok(Path::new(to).join("ALBUMEN-MANIFEST.txt"))
}

fn refuse_clobber(manifest: &Path, to: &str, entries: &[ManifestEntry]) -> Result<(), IngestError> {
    if to.starts_with("s3://") {
        return Ok(());
    }
    let root = Path::new(to);
    let Ok(relative) = manifest.strip_prefix(root) else {
        return Ok(());
    };
    let relative = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    if entries.iter().any(|entry| entry.relative_path == relative) {
        return Err(IngestError::AlreadyExists {
            filename: relative,
            destination: manifest.display().to_string(),
        });
    }
    Ok(())
}

fn manifest_ignore(manifest: &Path, against: &str) -> Result<Vec<String>, IngestError> {
    if against.starts_with("s3://") {
        return Ok(Vec::new());
    }
    let root = Path::new(against);
    let Ok(relative) = manifest.strip_prefix(root) else {
        return Ok(Vec::new());
    };
    if relative.as_os_str().is_empty() {
        return Ok(Vec::new());
    }
    let text = relative
        .components()
        .map(|component| component.as_os_str().to_string_lossy())
        .collect::<Vec<_>>()
        .join("/");
    Ok(vec![text])
}
