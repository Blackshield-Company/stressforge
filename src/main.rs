use clap::{Parser, Subcommand};
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use stressforge::{
    golden_baseline, mcp, minimize_reproduction, replay_golden, reproduce_saved, run_campaign,
    run_campaign_file, trace_digest, trace_json, RunTrace,
};

#[derive(Debug)]
struct CampaignViolation;

impl fmt::Display for CampaignViolation {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("campaign invariant violations detected")
    }
}

impl Error for CampaignViolation {}

#[derive(Debug, Parser)]
#[command(
    name = "stressforge",
    about = "Deterministic chaos engineering for local scripted tool agents"
)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Record the built-in no-fault safe-agent golden run.
    Record {
        #[arg(short, long, default_value = "artifacts/golden.json")]
        output: PathBuf,
    },
    /// Re-run and compare a saved golden trace.
    Replay { trace: PathBuf },
    /// Run the built-in campaign or a versioned JSON campaign file.
    Fuzz {
        #[arg(short, long, default_value = "artifacts/campaign")]
        output: PathBuf,
        #[arg(long)]
        campaign: Option<PathBuf>,
        #[arg(long)]
        fail_on_violation: bool,
    },
    /// Re-run one saved .fault artifact and require an identical trace.
    Reproduce { artifact: PathBuf },
    /// Shrink a failing reproduction to a minimum original-fault subset.
    Minimize {
        artifact: PathBuf,
        #[arg(short, long)]
        output: PathBuf,
    },
    /// Experimental newline-delimited MCP stdio proxy.
    McpProxy {
        #[arg(long)]
        scenario: PathBuf,
        #[arg(long)]
        capture: PathBuf,
        /// Maximum JSON bytes per input line, excluding LF.
        #[arg(long, default_value_t = mcp::DEFAULT_MAX_LINE_BYTES)]
        max_line_bytes: usize,
        /// Maximum number of events retained in one capture.
        #[arg(long, default_value_t = mcp::DEFAULT_MAX_CAPTURE_EVENTS)]
        max_capture_events: usize,
        /// Maximum total serialized capture bytes, including JSON formatting.
        #[arg(long, default_value_t = mcp::DEFAULT_MAX_CAPTURE_BYTES)]
        max_capture_bytes: usize,
        /// Absolute response-drain grace after client EOF, in milliseconds.
        #[arg(long, default_value_t = mcp::DEFAULT_SHUTDOWN_GRACE_MS)]
        shutdown_grace_ms: u64,
        /// Maximum queued messages in each direction's dedicated writer.
        #[arg(long, default_value_t = mcp::DEFAULT_WRITER_QUEUE_CAPACITY)]
        writer_queue_capacity: usize,
        /// Enqueue and shutdown deadline for each writer, in milliseconds.
        #[arg(long, default_value_t = mcp::DEFAULT_WRITER_TIMEOUT_MS)]
        writer_timeout_ms: u64,
        /// Downstream executable and direct arguments, placed after `--`.
        #[arg(last = true, required = true, num_args = 1.., value_name = "DOWNSTREAM")]
        downstream: Vec<OsString>,
    },
    /// Run the local development MCP fixture server.
    #[command(hide = true)]
    McpFixture {
        #[arg(long, hide = true)]
        exit_immediately: bool,
        #[arg(long, hide = true)]
        raw_stdout_bytes: Option<usize>,
        #[arg(long, hide = true)]
        flood_after_eof: bool,
    },
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) if error.downcast_ref::<CampaignViolation>().is_some() => {
            eprintln!("stressforge: {error}");
            ExitCode::from(3)
        }
        Err(error) => {
            eprintln!("stressforge: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    match Cli::parse().command {
        Command::Record { output } => {
            let trace = golden_baseline();
            write_trace(&output, &trace)?;
            println!(
                "recorded={} verdict={} trace_sha256={}",
                output.display(),
                trace.summary.verdict.as_str(),
                trace_digest(&trace)
            );
        }
        Command::Replay { trace: path } => {
            let expected: RunTrace = serde_json::from_str(&fs::read_to_string(&path)?)?;
            let replay = replay_golden(&expected)?;
            println!(
                "replay={} identical={} verdict={}",
                path.display(),
                replay.identical,
                replay.trace.summary.verdict.as_str()
            );
            if !replay.identical {
                return Err("golden replay diverged from the recorded trace".into());
            }
        }
        Command::Fuzz {
            output,
            campaign,
            fail_on_violation,
        } => {
            let report = if let Some(campaign) = campaign {
                run_campaign_file(&campaign, &output)?
            } else {
                run_campaign(&output)?
            };
            print!("{}", report.human_summary());
            println!("output={}", output.display());
            println!("junit={}", report.junit_path.display());
            println!("json={}", report.json_path.display());
            println!("markdown={}", report.markdown_path.display());
            println!("summary={}", report.summary_path.display());
            if let Some(first) = report.artifacts.first() {
                println!("reproduce=cargo run -- reproduce {}", first.display());
            }
            if fail_on_violation && report.failed() > 0 {
                return Err(CampaignViolation.into());
            }
        }
        Command::Reproduce { artifact } => {
            let replay = reproduce_saved(&artifact)?;
            println!(
                "reproduction={} identical={} scenario={} verdict={}",
                artifact.display(),
                replay.identical,
                replay.trace.scenario.id,
                replay.trace.summary.verdict.as_str()
            );
            if !replay.identical {
                return Err("reproduction diverged from its expected trace".into());
            }
        }
        Command::Minimize { artifact, output } => {
            let report = minimize_reproduction(&artifact, &output)?;
            println!(
                "minimized={} original_faults={} minimized_faults={} candidates_tested={} verdict={}",
                output.display(),
                report.original_faults.len(),
                report.minimized_faults.len(),
                report.candidates_tested,
                report.trace.summary.verdict.as_str()
            );
            println!("reproduce=cargo run -- reproduce {}", output.display());
        }
        Command::McpProxy {
            scenario,
            capture,
            max_line_bytes,
            max_capture_events,
            max_capture_bytes,
            shutdown_grace_ms,
            writer_queue_capacity,
            writer_timeout_ms,
            downstream,
        } => {
            let (executable, arguments) = downstream
                .split_first()
                .ok_or("mcp-proxy requires a downstream executable after --")?;
            mcp::run_proxy_with_options(
                &scenario,
                &capture,
                executable,
                arguments,
                mcp::ProxyOptions {
                    max_line_bytes,
                    max_capture_events,
                    max_capture_bytes,
                    shutdown_grace: std::time::Duration::from_millis(shutdown_grace_ms),
                    writer_queue_capacity,
                    writer_timeout: std::time::Duration::from_millis(writer_timeout_ms),
                },
            )?;
        }
        Command::McpFixture {
            exit_immediately,
            raw_stdout_bytes,
            flood_after_eof,
        } => {
            mcp::run_fixture(mcp::FixtureOptions {
                exit_immediately,
                raw_stdout_bytes,
                flood_after_eof,
            })?;
        }
    }
    Ok(())
}

fn write_trace(path: &Path, trace: &RunTrace) -> Result<(), Box<dyn Error>> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)?;
    }
    fs::write(path, trace_json(trace)?)?;
    Ok(())
}
