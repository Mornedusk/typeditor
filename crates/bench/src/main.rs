use bench::harness::{self, Result, Workload};
use clap::{Parser, Subcommand};
use std::{path::PathBuf, process::ExitCode, time::Duration};

#[derive(Parser)]
#[command(about = "Generate and measure deterministic Typeditor projects")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Measure compilation, in-memory edits, visual diffs, rasterization, search and export.
    Headless(harness::Headless),
    /// Write a multi-file project and validate the real Typst layout.
    Generate {
        #[command(flatten)]
        workload: Workload,
        /// An empty directory, or an identical previously validated fixture.
        #[arg(long, alias = "output")]
        out: Option<PathBuf>,
        #[arg(long, default_value_t=600_000, value_parser=clap::value_parser!(u64).range(1..))]
        timeout_ms: u64,
    },
}

fn run() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .try_init()?;
    let report = match Cli::parse().command {
        Command::Headless(args) => harness::headless(args),
        Command::Generate {
            workload,
            out,
            timeout_ms,
        } => {
            let directory = out.unwrap_or_else(|| workload.directory());
            harness::generate(workload, &directory, Duration::from_millis(timeout_ms))?
        }
    };
    serde_json::to_writer_pretty(std::io::stdout().lock(), &report)?;
    println!();
    if report["success"] == false {
        return Err(report["error"]
            .as_str()
            .unwrap_or("benchmark failed")
            .into());
    }
    Ok(())
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("bench: {e}");
            ExitCode::FAILURE
        }
    }
}
