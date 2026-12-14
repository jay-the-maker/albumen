// SPDX-License-Identifier: Apache-2.0

//! Compare a fresh run with `baseline.json`, or print one without comparing.
//!
//! `--check` is the default. It fails when the median is more than 10 percent
//! worse than the baseline, and it refuses a library size the baseline was
//! not recorded at. `--measure` prints the run and does not compare.
//! `--write-baseline` replaces the file. `--takeout` times a generated
//! 100,000-member Takeout import and is not part of `--check`.
//! `--throughput` imports 1,000 synthetic files of about 5 MB through
//! `copy_verify` and compares that rate with a raw durable write.

use std::env;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::process::ExitCode;

use albumen_bench::{
    load_baseline, measure, measure_icloud, measure_takeout, measure_throughput, optional_rate,
    phase_cpu_line, phase_share_line, regression_problems, scale_problems, throughput_problems,
    to_json, Report, DEFAULT_COPY_BYTES, DEFAULT_COPY_FILES, DEFAULT_SEARCH_ITEMS,
    DEFAULT_TAKEOUT_ITEMS, DEFAULT_THROUGHPUT_BYTES, DEFAULT_THROUGHPUT_FILES,
    TAKEOUT_BUDGET_SECONDS, THROUGHPUT_RATIO_FLOOR,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("albumen-bench: {err}");
            ExitCode::from(1)
        }
    }
}

fn run() -> Result<(), String> {
    let args = env::args().skip(1).collect::<Vec<_>>();
    let invocation = parse(&args)?;
    let (search_items, copy_files, copy_bytes) = config_from_env()?;
    match invocation.mode {
        Mode::Check => {
            let baseline = load_baseline(&invocation.baseline)?;
            let probe = Report {
                search_items,
                copy_files,
                copy_bytes_each: copy_bytes,
                copy_verify_mb_s: 0.0,
                copy_verify_items_s: 0.0,
                search_cold_ms: 0.0,
                search_warm_p50_ms: 0.0,
                search_warm_p95_ms: 0.0,
                mcp_browse_p50_ms: 0.0,
                copy_verify_vs_plain: 0.0,
                search_cold_vs_exif: 0.0,
                search_warm_p50_vs_hash: 0.0,
                search_warm_p95_vs_hash: 0.0,
                browse_vs_walk: 0.0,
            };
            let mismatch = scale_problems(&baseline, &probe);
            if !mismatch.is_empty() {
                return Err(mismatch.join("\n"));
            }
            let observed = measure(search_items, copy_files, copy_bytes)?;
            print_report(&observed)?;
            let problems = regression_problems(&baseline, &observed);
            if !problems.is_empty() {
                return Err(problems.join("\n"));
            }
            eprintln!(
                "albumen-bench: within 10 percent of {}",
                invocation.baseline.display()
            );
        }
        Mode::Measure => {
            let observed = measure(search_items, copy_files, copy_bytes)?;
            print_report(&observed)?;
        }
        Mode::Write => {
            let observed = measure(search_items, copy_files, copy_bytes)?;
            let text = pretty(&observed)?;
            fs::write(&invocation.baseline, format!("{text}\n"))
                .map_err(|err| format!("write {}: {err}", invocation.baseline.display()))?;
            print_report(&observed)?;
            eprintln!("wrote {}", invocation.baseline.display());
        }
        Mode::Takeout => {
            let items = env_u64("ALBUMEN_TAKEOUT_ITEMS", DEFAULT_TAKEOUT_ITEMS)?;
            let scale = measure_takeout(items)?;
            let text =
                serde_json::to_string_pretty(&scale.to_json()).map_err(|err| err.to_string())?;
            println!("{text}");
            io::stdout().flush().map_err(|err| err.to_string())?;
            if !scale.reconciled() {
                return Err(format!(
                    "takeout reconciliation failed: count_in {} count_out {} mismatched {}",
                    scale.count_in, scale.count_out, scale.mismatched
                ));
            }
            if scale.seconds > TAKEOUT_BUDGET_SECONDS {
                return Err(format!(
                    "takeout import of {} items took {:.1}s, budget is {:.0}s",
                    scale.items, scale.seconds, TAKEOUT_BUDGET_SECONDS
                ));
            }
        }
        Mode::Icloud => {
            let items = env_u64("ALBUMEN_TAKEOUT_ITEMS", DEFAULT_TAKEOUT_ITEMS)?;
            let scale = measure_icloud(items)?;
            let text =
                serde_json::to_string_pretty(&scale.to_json()).map_err(|err| err.to_string())?;
            println!("{text}");
            io::stdout().flush().map_err(|err| err.to_string())?;
            if !scale.reconciled() {
                return Err(format!(
                    "icloud reconciliation failed: count_in {} count_out {} mismatched {}",
                    scale.count_in, scale.count_out, scale.mismatched
                ));
            }
            if scale.seconds > TAKEOUT_BUDGET_SECONDS {
                return Err(format!(
                    "icloud import of {} items took {:.1}s, budget is {:.0}s",
                    scale.items, scale.seconds, TAKEOUT_BUDGET_SECONDS
                ));
            }
        }
        Mode::Semantic => {
            let report = albumen_mcp::semantic::bench_search(300_000, 512, 10)?;
            println!(
                "{{\"rows\":{},\"dim\":{},\"limit\":{},\"millis\":{:.3},\"best_index\":{},\"best_score\":{}}}",
                report.rows,
                report.dim,
                report.limit,
                report.millis,
                report.best_index,
                report.best_score
            );
            if report.best_index != 0 || (report.best_score - 1.0).abs() > 0.0001 {
                return Err(format!(
                    "semantic search ranked {} at {}",
                    report.best_index, report.best_score
                ));
            }
            if report.millis >= 200.0 {
                return Err(format!(
                    "300k visual search took {:.1} ms, budget is 200 ms",
                    report.millis
                ));
            }
        }
        Mode::Throughput => {
            let files = env_u64("ALBUMEN_THROUGHPUT_FILES", DEFAULT_THROUGHPUT_FILES)?;
            let bytes = env_u64("ALBUMEN_THROUGHPUT_BYTES", DEFAULT_THROUGHPUT_BYTES)?;
            let allow_small =
                env::var("ALBUMEN_THROUGHPUT_ALLOW_SMALL").ok().as_deref() == Some("1");
            if !allow_small
                && (files < DEFAULT_THROUGHPUT_FILES || bytes < DEFAULT_THROUGHPUT_BYTES)
            {
                return Err(
                    "the throughput gate uses 1000 files of 5000000 bytes. Set ALBUMEN_THROUGHPUT_ALLOW_SMALL=1 for a smaller smoke run."
                        .to_string(),
                );
            }
            let leg = env::var("ALBUMEN_THROUGHPUT_LEG")
                .unwrap_or_else(|_| std::env::consts::OS.to_string());
            let report = measure_throughput(&leg, files, bytes)?;
            let text =
                serde_json::to_string_pretty(&report.to_json()).map_err(|err| err.to_string())?;
            println!("{text}");
            io::stdout().flush().map_err(|err| err.to_string())?;
            eprintln!(
                "import-throughput leg={} disk_model={} raw_band_mb_s={} files={} bytes_each={} workers={} verifiers={} import_mb_s={:.3} raw_mb_s={:.3} raw_sync={} raw_fsync_mb_s={} raw_fullfsync_mb_s={} ratio={:.4} target={:.3} ceiling_mb_s={:.3} ceiling_ratio={:.4} copy_ceiling_mb_s={:.3} copy_ceiling_ratio={:.4} reconciled_percent={:.1} mismatched={} source_changed={} phase_share={} comparison=abab rounds={} import_samples={} raw_samples={} resident_before_raw={} resident_before_import={} resident_before_copy_ceiling={} cpu_seconds={:.3} cpu_seconds_per_gb={:.3} cpu_seconds_per_gb_normalized={:.3} cpu_seconds_per_gb_median={:.3} cpu_seconds_per_gb_best={:.3} cpu_seconds_per_gb_spread={:.3} cpu_rounds={} round_order={} cpu_gb_target={:.1} cpu_gb_gate={:.1} cores={} cpu_percent={:.2} cpu_target_percent={:.1} cpu_seconds_per_1000={:.3} phase_cpu_ms={} sha_hw={} sha256_mb_s={:.0}",
                report.leg,
                report.disk_model.replace(char::is_whitespace, "_"),
                report.raw_band(),
                report.files,
                report.bytes_each,
                report.workers,
                report.verifiers,
                report.import_mb_s,
                report.raw_mb_s,
                report.raw_sync,
                optional_rate(report.raw_fsync_mb_s),
                optional_rate(report.raw_fullfsync_mb_s),
                report.ratio,
                THROUGHPUT_RATIO_FLOOR,
                report.ceiling_mb_s,
                report.ceiling_ratio,
                report.copy_ceiling_mb_s,
                report.copy_ceiling_ratio,
                report.reconciled_percent(),
                report.mismatched,
                report.source_changed,
                phase_share_line(&report.phases),
                report.rounds,
                rate_list(&report.import_samples),
                rate_list(&report.raw_samples),
                share_list(&report.resident_before_raw),
                share_list(&report.resident_before_import),
                share_list(&report.resident_before_copy_ceiling),
                report.cpu_seconds,
                report.cpu_seconds_per_gb,
                report.cpu_seconds_per_gb_normalized,
                report.cpu_seconds_per_gb_median,
                albumen_bench::cpu_best(&report.cpu_rounds),
                albumen_bench::cpu_spread(&report.cpu_rounds),
                albumen_bench::cpu_rounds_line(&report.cpu_rounds),
                report.round_order,
                albumen_bench::CPU_SECONDS_PER_GB_TARGET,
                albumen_bench::cpu_gate_for(&report.leg),
                report.cores,
                report.cpu_percent,
                albumen_bench::CPU_PERCENT_TARGET,
                report.cpu_seconds_per_1000,
                phase_cpu_line(&report),
                report.sha_hw,
                report.sha256_mb_s,
            );
            eprintln!("{}", albumen_bench::cpu_gate_line(&report));
            eprintln!("{}", albumen_bench::preflight_steps_line(&report));
            // Report only (#138): compare with a baseline run's JSON, but
            // only within the same disk model and runner image.
            if let Some(path) = env::var_os("ALBUMEN_THROUGHPUT_COMPARE_JSON") {
                match std::fs::read_to_string(&path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                {
                    Some(baseline) => {
                        eprintln!("{}", albumen_bench::cpu_compare_line(&report, &baseline))
                    }
                    None => eprintln!(
                        "import-cpu-compare leg={} compared=false reason=baseline_unreadable",
                        report.leg
                    ),
                }
            }
            eprintln!(
                "import-source-volume leg={} mode={} import_mb_s={:.3} copy_ceiling_mb_s={:.3} import_of_copy_ceiling={:.4}",
                report.leg,
                if env::var_os("ALBUMEN_THROUGHPUT_SOURCE_DIR").is_some() {
                    "separate"
                } else {
                    "same"
                },
                report.import_mb_s,
                report.copy_ceiling_mb_s,
                report.import_mb_s / report.copy_ceiling_mb_s.max(1e-9),
            );
            let (contig, any, failed, errno) = albumen_win::reserve_stats();
            eprintln!(
                "import-preallocate leg={} f_preallocate_contig={contig} f_preallocate_any={any} f_preallocate_failed={failed} f_preallocate_last_errno={errno}",
                report.leg
            );
            if let Some(path) = env::var_os("ALBUMEN_THROUGHPUT_SCORECARD") {
                use std::io::Write as _;
                let mut out = std::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(&path)
                    .map_err(|err| format!("open scorecard: {err}"))?;
                writeln!(out, "{}", albumen_bench::cpu_scorecard(&report))
                    .map_err(|err| format!("write scorecard: {err}"))?;
            }
            let (dir_flushed, dir_write_through, dir_failed) =
                albumen_ingest::dest::dir_sync_counts();
            eprintln!(
                "import-dir-sync leg={} dir_flush_ok={dir_flushed} dir_write_through_ok={dir_write_through} dir_sync_failed={dir_failed}",
                report.leg
            );
            let mut problems = throughput_problems(&report);
            if dir_failed > 0 {
                problems.push(format!(
                    "{dir_failed} directory sync(s) failed: directory entries are not known to be durable"
                ));
            }
            if !problems.is_empty() {
                return Err(problems.join("\n"));
            }
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum Mode {
    Check,
    Measure,
    Write,
    Takeout,
    Icloud,
    Throughput,
    Semantic,
}

struct Invocation {
    mode: Mode,
    baseline: PathBuf,
}

fn parse(args: &[String]) -> Result<Invocation, String> {
    let mut mode = None;
    let mut baseline = None;
    let mut index = 0;
    while index < args.len() {
        match args[index].as_str() {
            "--check" => set_mode(&mut mode, Mode::Check)?,
            "--measure" => set_mode(&mut mode, Mode::Measure)?,
            "--write-baseline" => set_mode(&mut mode, Mode::Write)?,
            "--takeout" => set_mode(&mut mode, Mode::Takeout)?,
            "--icloud" => set_mode(&mut mode, Mode::Icloud)?,
            "--throughput" => set_mode(&mut mode, Mode::Throughput)?,
            "--semantic" => set_mode(&mut mode, Mode::Semantic)?,
            "--baseline" => {
                index += 1;
                let path = args
                    .get(index)
                    .ok_or_else(|| "--baseline needs a path".to_string())?;
                baseline = Some(PathBuf::from(path));
            }
            other => return Err(format!("unknown argument {other}")),
        }
        index += 1;
    }
    Ok(Invocation {
        mode: mode.unwrap_or(Mode::Check),
        baseline: baseline.unwrap_or_else(default_baseline),
    })
}

fn set_mode(slot: &mut Option<Mode>, mode: Mode) -> Result<(), String> {
    if slot.is_some() {
        return Err(
            "pass only one of --check, --measure, --write-baseline, --takeout, --icloud, --throughput, or --semantic"
                .to_string(),
        );
    }
    *slot = Some(mode);
    Ok(())
}

fn default_baseline() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("baseline.json")
}

fn config_from_env() -> Result<(u64, u64, u64), String> {
    Ok((
        env_u64("ALBUMEN_BENCH_ITEMS", DEFAULT_SEARCH_ITEMS)?,
        env_u64("ALBUMEN_BENCH_COPY_FILES", DEFAULT_COPY_FILES)?,
        env_u64("ALBUMEN_BENCH_COPY_BYTES", DEFAULT_COPY_BYTES)?,
    ))
}

fn env_u64(name: &str, default: u64) -> Result<u64, String> {
    match env::var(name) {
        Err(_) => Ok(default),
        Ok(text) if text.is_empty() => Ok(default),
        Ok(text) => text
            .parse()
            .map_err(|_| format!("{name} must be an integer")),
    }
}

fn pretty(report: &Report) -> Result<String, String> {
    serde_json::to_string_pretty(&to_json(report)).map_err(|err| err.to_string())
}

fn print_report(report: &Report) -> Result<(), String> {
    println!("{}", pretty(report)?);
    io::stdout().flush().map_err(|err| err.to_string())
}

fn rate_list(rates: &[f64]) -> String {
    rates
        .iter()
        .map(|rate| format!("{rate:.1}"))
        .collect::<Vec<_>>()
        .join(",")
}

fn share_list(shares: &[Option<f64>]) -> String {
    shares
        .iter()
        .map(|share| share.map_or_else(|| "none".to_string(), |share| format!("{share:.3}")))
        .collect::<Vec<_>>()
        .join(",")
}
