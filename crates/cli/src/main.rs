//! Command-line interface: arguments and output only, no analysis logic.

use std::env;
use std::error::Error;
use std::fs;
use std::path::PathBuf;
use std::process::ExitCode;

use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Parser, Subcommand, ValueEnum};
use mutrends_archive::{Mode, Origin};
use mutrends_ingest::ingest::{Outcome, Request, Stored, ingest};

/// Mutation testing with memory.
#[derive(Parser)]
#[command(version)]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Add the report of an engine run to the history.
    ///
    /// The run is recorded for the current commit, so ingest it before committing again. The
    /// report's files must be the same as in the work tree.
    Ingest(IngestArgs),
}

#[derive(Args)]
struct IngestArgs {
    /// The report, in the mutation-testing-elements JSON format.
    report: PathBuf,

    /// The engine that wrote the report, e.g. stryker.
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    engine: String,

    /// How much of the code the engine was asked to mutate [default: incremental if the report
    /// says so, else full]
    #[arg(long)]
    mode: Option<ModeArg>,

    /// Where the engine ran [default: ci if the CI environment variable is set, else local]
    #[arg(long)]
    origin: Option<OriginArg>,

    /// The branch of the run [default: the current one, or the one CI names]
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    branch: Option<String>,

    /// The directory the engine ran in [default: the report's projectRoot if it is inside the
    /// repository, else the current directory]
    #[arg(long, value_name = "DIR")]
    run_dir: Option<PathBuf>,

    /// When the engine started, in seconds since the Unix epoch (`date +%s`).
    #[arg(long, value_name = "UNIX_SECONDS")]
    started_at: Option<u64>,

    /// How long the engine ran, in seconds.
    #[arg(long, value_name = "SECONDS", value_parser = parse_seconds)]
    duration: Option<u64>,

    /// Store the report even if it was already ingested for this commit.
    #[arg(long)]
    again: bool,
}

#[derive(Clone, Copy, ValueEnum)]
enum ModeArg {
    Full,
    Diff,
    Incremental,
}

#[derive(Clone, Copy, ValueEnum)]
enum OriginArg {
    Ci,
    Local,
}

/// Seconds, possibly with a fraction, as milliseconds.
fn parse_seconds(text: &str) -> Result<u64, String> {
    let seconds: f64 = text.parse().map_err(|_| "not a number".to_string())?;
    if !(seconds.is_finite() && seconds >= 0.0) {
        return Err("must be zero or more".to_string());
    }
    Ok((seconds * 1000.0).round() as u64)
}

fn main() -> ExitCode {
    let Command::Ingest(args) = Cli::parse().command;
    match run_ingest(args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("error: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run_ingest(args: IngestArgs) -> Result<(), Box<dyn Error>> {
    let report = fs::read(&args.report)
        .map_err(|e| format!("reading {} failed: {e}", args.report.display()))?;
    let origin = match args.origin {
        Some(OriginArg::Ci) => Origin::Ci,
        Some(OriginArg::Local) => Origin::Local,
        None if running_in_ci() => Origin::Ci,
        None => Origin::Local,
    };
    let request = Request {
        current_dir: env::current_dir()?,
        run_dir: args.run_dir,
        engine: args.engine,
        mode: args.mode.map(|mode| match mode {
            ModeArg::Full => Mode::Full,
            ModeArg::Diff => Mode::Diff,
            ModeArg::Incremental => Mode::Incremental,
        }),
        origin,
        branch: args.branch,
        detached_branch: ci_branch(),
        started_at_ms: args.started_at.map(|seconds| seconds.saturating_mul(1000)),
        duration_ms: args.duration,
        again: args.again,
    };

    match ingest(&report, &request)? {
        Outcome::Stored(stored) => print_summary(&stored),
        Outcome::AlreadyArchived(id) => println!(
            "Already ingested for this commit as run {id}, nothing stored. \
             Use --again to store it as another run."
        ),
    }
    Ok(())
}

/// Whether the `CI` environment variable is set, as most CI services do.
fn running_in_ci() -> bool {
    env::var("CI").is_ok_and(|value| !matches!(value.as_str(), "" | "0" | "false"))
}

/// The branch according to GitHub Actions or GitLab CI, which check out a detached `HEAD`.
fn ci_branch() -> Option<String> {
    let var = |name| {
        env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    // The source branch of a pull request first: the ref of such a run is not a branch.
    var("GITHUB_HEAD_REF")
        .or_else(|| {
            var("GITHUB_REF_NAME").filter(|_| var("GITHUB_REF_TYPE").as_deref() == Some("branch"))
        })
        .or_else(|| var("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME"))
        .or_else(|| var("CI_COMMIT_BRANCH"))
}

/// How many untracked files the summary names.
const NAMED_FILES: usize = 3;

fn print_summary(stored: &Stored) {
    let metadata = &stored.metadata;
    let commit = metadata.commit.get(..12).unwrap_or(&metadata.commit);
    let branch = match &metadata.branch {
        Some(branch) => format!("on {branch}"),
        None => "on no branch".to_string(),
    };
    let version = match &metadata.engine.version {
        Some(version) => format!(" {version}"),
        None => String::new(),
    };
    let mode = match metadata.mode {
        Mode::Full => "full",
        Mode::Diff => "diff",
        Mode::Incremental => "incremental",
    };
    let origin = match metadata.origin {
        Origin::Ci => "CI",
        Origin::Local => "local",
    };

    println!("Ingested run {}", stored.id);
    println!("  commit:   {commit} {branch}");
    println!(
        "  engine:   {}{version}, {mode} run, {origin}",
        metadata.engine.name
    );
    if !metadata.run_dir.is_empty() {
        println!("  run dir:  {}", metadata.run_dir);
    }
    let mutants: usize = stored.statuses.values().sum();
    let statuses: Vec<String> = stored
        .statuses
        .iter()
        .map(|(status, count)| format!("{count} {status:?}"))
        .collect();
    println!(
        "  report:   {} in {}",
        count(mutants, "mutant"),
        count(stored.files, "file")
    );
    if !statuses.is_empty() {
        println!("  statuses: {}", statuses.join(", "));
    }

    if metadata.is_ephemeral() {
        println!("Ephemeral: this run belongs to no commit and is for the local view only.");
        if stored.untracked.is_empty() {
            println!("  Tracked files differ from the commit.");
        } else {
            let named = stored.untracked.iter().take(NAMED_FILES);
            let mut files = named.cloned().collect::<Vec<_>>().join(", ");
            let more = stored.untracked.len().saturating_sub(NAMED_FILES);
            if more > 0 {
                files += &format!(" and {more} more");
            }
            println!("  Git doesn't track mutated files: {files}");
        }
    }
}

fn count(n: usize, noun: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{plural}")
}
