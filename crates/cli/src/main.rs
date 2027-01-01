//! Command-line interface: arguments and output only, no analysis logic.

use std::collections::BTreeMap;
use std::env;
use std::error::Error;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::builder::NonEmptyStringValueParser;
use clap::{Args, Parser, Subcommand, ValueEnum};
use mutrends_archive::{Archive, Mode, Origin, shown};
use mutrends_ingest::git::Commits;
use mutrends_ingest::ingest::{CiBranch, IngestError, Outcome, Request, Stored, ingest};
use mutrends_ingest::report::MutantStatus;
use mutrends_store::{RebuildError, Summary, rebuild};
use serde_json::Value;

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

    /// Create the database .mutrends/history.db from the archived runs, replacing the one that
    /// is there.
    Rebuild(RebuildArgs),
}

#[derive(Args)]
struct RebuildArgs {
    /// The branch whose full and incremental runs are the history. Its runs with `--mode diff` are
    /// not part of it, but update the current state. Runs of other branches, such as those of pull
    /// requests, are only compared with the history.
    #[arg(long, value_name = "BRANCH", default_value = "main",
          value_parser = NonEmptyStringValueParser::new())]
    main_branch: String,
}

#[derive(Args)]
struct IngestArgs {
    /// The report, in the mutation-testing-elements JSON format.
    report: PathBuf,

    /// The engine that wrote the report, e.g. stryker.
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    engine: String,

    /// How much of the code the engine was asked to mutate [default: incremental if the report
    /// says so, else diff with --base, else full]
    #[arg(long)]
    mode: Option<ModeArg>,

    /// The commit the diff of the run started from, e.g. origin/main: the engine was limited to
    /// what changed since HEAD branched off it
    ///
    /// Stores the changed lines of the report's files as the scope of the run. Stryker.NET marks
    /// the results it reused itself. If a run of another engine reused earlier results but its
    /// report has no `incremental` option (only StrykerJS is known to write one), pass
    /// `--mode incremental` as well, or they count as results of this run.
    #[arg(long, value_name = "REF", value_parser = NonEmptyStringValueParser::new())]
    base: Option<String>,

    /// Where the engine ran [default: ci if the CI environment variable is set, else local]
    #[arg(long)]
    origin: Option<OriginArg>,

    /// The branch of the run [default: the current one, or the one CI names for this commit if
    /// there is none or it is in a fork, then as OWNER/REPO:BRANCH]
    ///
    /// Give it if a CI job checks out a fork's branch by name and may get a newer commit than the
    /// one it was started for: the run would be recorded for the branch of that name here.
    #[arg(long, value_parser = NonEmptyStringValueParser::new())]
    branch: Option<String>,

    /// The directory the engine ran in [default: the report's projectRoot if it is inside the
    /// repository, else the current directory]
    ///
    /// For a Stryker.NET report, give the directory that its projectRoot names instead: that of the
    /// mutated project, or of the solution.
    #[arg(long, value_name = "DIR")]
    run_dir: Option<PathBuf>,

    /// When the engine started, in seconds since the Unix epoch (`date +%s`).
    #[arg(long, value_name = "UNIX_SECONDS")]
    started_at: Option<u64>,

    /// How long the engine ran, in seconds.
    #[arg(long, value_name = "SECONDS", value_parser = parse_seconds)]
    duration: Option<u64>,

    /// Store the report even if it was already ingested. Only for an engine that ran again and
    /// wrote the same report.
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
    let result = match Cli::parse().command {
        Command::Ingest(args) => run_ingest(args),
        Command::Rebuild(args) => run_rebuild(&args.main_branch),
    };
    match result {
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
        base: args.base.clone(),
        origin,
        branch: args.branch,
        ci_branch: ci_branch(),
        started_at_ms: args.started_at.map(|seconds| seconds.saturating_mul(1000)),
        duration_ms: args.duration,
        again: args.again,
    };

    let outcome = ingest(&report, &request).map_err(|error| match error {
        IngestError::StoredForOtherCommit { .. } => {
            format!("{error}. If the engine did run again and wrote the same report, use --again.")
                .into()
        }
        // A report with relative paths, which only fit below its run directory.
        IngestError::UnusablePath(ref path) if path.starts_with("../") => format!(
            "{error}. If the directory the report was made in is not here, give the one that its \
             paths are relative to as --run-dir."
        )
        .into(),
        IngestError::OtherWorkTree { .. } => format!(
            "{error}. Ingest it there, or give the directory the engine ran in as --run-dir."
        )
        .into(),
        error => Box::<dyn Error>::from(error),
    })?;

    // The archive is done. If the output fails now, that must not look like a failed ingest: the
    // caller would store the run again.
    check_printed(print_outcome(&mut io::stdout().lock(), &outcome));
    if let Outcome::Stored(stored) = &outcome
        && stored.metadata.scope.as_ref().is_some_and(Vec::is_empty)
        && let Some(base) = &args.base
    {
        let _ = writeln!(
            io::stderr(),
            "warning: none of the report's mutated files differs from where HEAD branched off \
             {base}, so the scope of the run is empty. That is right if the diff only has other \
             files, such as tests. Else --base names the wrong commit."
        );
    }
    if let Outcome::AlreadyArchived(archived) = &outcome
        && !archived.as_asked
    {
        let scope = match &archived.metadata.scope {
            Some(scope) => format!("a scope of {}", count(scope.len(), "file")),
            None => "no scope".to_string(),
        };
        let _ = writeln!(
            io::stderr(),
            "warning: --mode and --base were not applied: run {} was stored as a {} run with \
             {scope}, and a stored run can't be changed. --again would add another run, but this \
             one stays.",
            archived.id,
            mode_name(archived.metadata.mode)
        );
    }
    if let Outcome::Stored(stored) = &outcome
        && let Some(id) = &stored.ephemeral_before
    {
        let _ = writeln!(
            io::stderr(),
            "warning: this report was already ingested for this commit as the ephemeral run {id}, \
             and the changes of that time were not committed but undone. If the engine used them, \
             the results are not those of the commit."
        );
    }
    if let Outcome::Stored(stored) = &outcome
        && !stored.maybe_used.is_empty()
    {
        let _ = writeln!(
            io::stderr(),
            "warning: git doesn't track {}, and not all tests of the run could be compared with \
             the work tree. If the run used untracked tests, its results are not those of the \
             commit.",
            some_of(&stored.maybe_used)
        );
    }
    Ok(())
}

/// Warns if printing a summary failed. The work it is about is done, so that is no error.
fn check_printed(printed: io::Result<()>) {
    match printed {
        // Whoever read the output has seen enough, e.g. `head`.
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => {}
        Err(e) => {
            let _ = writeln!(io::stderr(), "warning: printing the summary failed: {e}");
        }
        Ok(()) => {}
    }
}

/// The database, relative to the top of the work tree.
const DATABASE: &str = ".mutrends/history.db";

fn run_rebuild(main: &str) -> Result<(), Box<dyn Error>> {
    let current_dir = env::current_dir()?;
    let commits = Commits::open(&current_dir)?;
    let root = commits.root().ok_or_else(|| {
        format!(
            "{} is in a bare repository, which has no archive",
            shown(&current_dir)
        )
    })?;
    // Windows limits the length of paths that are not canonical.
    let root = fs::canonicalize(root).unwrap_or_else(|_| root.to_path_buf());
    let archive = Archive::in_work_tree(&root);
    // Part by part, so that Windows doesn't show it with both separators.
    let mut db = root;
    db.extend(Path::new(DATABASE));
    let summary = rebuild(&archive, Some(&commits), main, &db).map_err(|error| match error {
        RebuildError::Io { ref source, .. } if may_be_in_use(source) && db.exists() => format!(
            "{error}. If another program has the database open, close it and rebuild again. \
             Otherwise, check that you may write to the database and its directory."
        )
        .into(),
        error => Box::<dyn Error>::from(error),
    })?;
    check_printed(print_rebuilt(&mut io::stdout().lock(), &summary));
    if summary.in_history == 0 {
        let _ = writeln!(
            io::stderr(),
            "warning: none of the runs is a full or incremental one of the branch {main} without \
             uncommitted changes, so there is no history to compare them with. If your main branch \
             has another name, pass it as --main-branch."
        );
    }
    if let Some(first) = summary.unreadable.first() {
        let _ = writeln!(
            io::stderr(),
            "warning: {} could not be read from the repository, so mutants may have lost their \
             history there, or the current state may not be the latest. The first is {}: {}",
            count(summary.unreadable.len(), "commit"),
            first.commit,
            first.reason
        );
    }
    if summary.uncompared > 0 {
        let _ = writeln!(
            io::stderr(),
            "warning: git can't compare the commits of {} with those of the runs before, so \
             mutants of renamed files or moved code may have lost their history there. The \
             repository may be a shallow or partial clone.",
            count(summary.uncompared, "run")
        );
    }
    if let Some(first) = summary.maybe_renamed.first() {
        let _ = writeln!(
            io::stderr(),
            "warning: git can't tell whether {} deleted or only renamed, so the mutants there left \
             the current state. The first is {first}. The repository may be a partial clone.",
            match summary.maybe_renamed.len() {
                1 => "1 file was".to_string(),
                files => format!("{} were", count(files, "file")),
            }
        );
    }
    if let Some(first) = summary.unchecked.first() {
        let _ = writeln!(
            io::stderr(),
            "warning: git can't tell whether the code of {} is still there, so its mutants stay \
             in the current state. The first is {}: {}",
            count(summary.unchecked.len(), "file"),
            first.path,
            first.reason
        );
    }
    if let Some(leftover) = &summary.leftover {
        let _ = writeln!(
            io::stderr(),
            "warning: the old database was replaced but could not be deleted. What is left of it \
             is in {}, which you can delete.",
            shown(leftover)
        );
    }
    Ok(())
}

/// Whether Windows may have refused this because another program has the file open. It can also be
/// a missing permission, which has the same error. Elsewhere, an open file can be replaced.
fn may_be_in_use(error: &io::Error) -> bool {
    const SHARING_VIOLATION: i32 = 32;
    cfg!(windows)
        && (error.kind() == io::ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(SHARING_VIOLATION))
}

fn print_rebuilt(out: &mut impl Write, summary: &Summary) -> io::Result<()> {
    writeln!(
        out,
        "Rebuilt {DATABASE} from {} of {}",
        count(summary.runs, "run"),
        count(summary.commits, "commit")
    )?;
    writeln!(out, "  history:   {}", count(summary.in_history, "run"))?;
    writeln!(out, "  mutants:   {}", summary.mutants)?;
    writeln!(
        out,
        "  results:   {}, {} of them of a mutant seen before",
        summary.results,
        summary.seen_before()
    )?;
    let current: usize = summary.current.values().sum();
    let mutants = count(current, "mutant");
    if current == 0 {
        writeln!(out, "  current:   {mutants}")?;
    } else {
        writeln!(
            out,
            "  current:   {mutants}: {}",
            statuses(&summary.current)
        )?;
    }
    if summary.never_tested > 0 {
        let untested = summary.never_tested;
        writeln!(
            out,
            "  untested:  {untested} of them, not tested by any run that counts for the main branch"
        )?;
    }
    if summary.reused > 0 {
        let results = count(summary.reused, "result");
        writeln!(out, "  reused:    {results} of an earlier run")?;
    }
    if summary.ephemeral > 0 {
        writeln!(out, "  ephemeral: {}", count(summary.ephemeral, "run"))?;
    }
    if !summary.skipped.is_empty() {
        writeln!(out, "Skipped files:")?;
        for file in summary.skipped.iter().take(NAMED_FILES) {
            let runs = count(file.runs, "run");
            writeln!(out, "  {} in {runs}: {}", file.path, file.reason)?;
        }
        let more = summary.skipped.len().saturating_sub(NAMED_FILES);
        if more > 0 {
            writeln!(out, "  and {more} more")?;
        }
    }
    out.flush()
}

/// Whether the `CI` environment variable is set, as most CI services do.
fn running_in_ci() -> bool {
    env::var("CI").is_ok_and(|value| !matches!(value.as_str(), "" | "0" | "false"))
}

/// The branch according to GitHub Actions or GitLab CI, which mostly check out a detached `HEAD`.
///
/// It only holds for the commits CI started the job for. A job may check out another one, e.g. that
/// of a pull request in a `workflow_run` workflow, for which GitHub names the default branch.
fn ci_branch() -> Option<CiBranch> {
    let var = |name| {
        env::var(name)
            .ok()
            .filter(|value: &String| !value.is_empty())
    };
    // The source branch of a pull request first, and nothing else if there is one. It is taken
    // from the event, since GitHub sets `GITHUB_HEAD_REF` for some of the pull request events only.
    let event: Option<Value> = var("GITHUB_EVENT_PATH")
        .and_then(|path| fs::read(path).ok())
        .and_then(|event| serde_json::from_slice(&event).ok());
    let pull_request = event
        .as_ref()
        .map(|event| &event["pull_request"])
        .filter(|pull_request| pull_request.is_object());
    if let Some(pull_request) = pull_request {
        let repository = |side: &str| pull_request[side]["repo"]["full_name"].as_str();
        let head = &pull_request["head"];
        // The merge of the pull request. For `pull_request_target`, it is a commit of the target
        // branch instead.
        let merge = var("GITHUB_SHA")
            .filter(|_| var("GITHUB_REF").is_some_and(|name| name.starts_with("refs/pull/")));
        let commits = head["sha"].as_str().map(str::to_string);
        return source_branch(
            head["ref"].as_str()?,
            repository("head"),
            repository("base"),
            commits.into_iter().chain(merge).collect(),
        );
    }
    if var("GITHUB_HEAD_REF").is_some() {
        // A pull request, but without the event nothing says whether it is from a fork.
        return None;
    }
    if let Some(branch) = var("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME") {
        // The second one is only set if the first one is the merged result.
        let commits = ["CI_COMMIT_SHA", "CI_MERGE_REQUEST_SOURCE_BRANCH_SHA"];
        return source_branch(
            &branch,
            var("CI_MERGE_REQUEST_SOURCE_PROJECT_PATH").as_deref(),
            var("CI_MERGE_REQUEST_PROJECT_PATH").as_deref(),
            commits.into_iter().filter_map(var).collect(),
        );
    }
    // Not `GITHUB_REF_NAME` and `GITHUB_REF_TYPE`: they call `refs/pull/7/merge` the branch
    // `7/merge`.
    let github_ref = var("GITHUB_REF");
    let github_branch = github_ref
        .as_deref()
        .and_then(|name| name.strip_prefix("refs/heads/"));
    let (name, commit) = match github_branch {
        Some(name) => (name.to_string(), var("GITHUB_SHA")),
        None => (var("CI_COMMIT_BRANCH")?, var("CI_COMMIT_SHA")),
    };
    Some(CiBranch {
        name,
        fork: false,
        commits: commit.into_iter().collect(),
    })
}

/// The source branch of a pull request from the repository `source` to `target`.
///
/// A fork's branch must not pass for the branch of the same name in this repository. Its name
/// here can't be one of a branch, since git allows no `:` in them. If one of the repositories
/// isn't known (the fork may have been deleted), neither is the branch.
fn source_branch(
    branch: &str,
    source: Option<&str>,
    target: Option<&str>,
    commits: Vec<String>,
) -> Option<CiBranch> {
    let source = source?;
    let fork = source != target?;
    Some(CiBranch {
        name: if fork {
            format!("{source}:{branch}")
        } else {
            branch.to_string()
        },
        fork,
        commits,
    })
}

/// How many files the output names in one place.
const NAMED_FILES: usize = 3;

/// The first of `files`, and how many more there are.
fn some_of(files: &[String]) -> String {
    let mut text = files[..files.len().min(NAMED_FILES)].join(", ");
    let more = files.len().saturating_sub(NAMED_FILES);
    if more > 0 {
        text += &format!(" and {more} more");
    }
    text
}

fn print_outcome(out: &mut impl Write, outcome: &Outcome) -> io::Result<()> {
    match outcome {
        Outcome::Stored(stored) => print_summary(out, stored)?,
        Outcome::AlreadyArchived(archived) => writeln!(
            out,
            "Already ingested for this commit as run {}, nothing stored. \
             Use --again to store it as another run.",
            archived.id
        )?,
    }
    out.flush()
}

fn print_summary(out: &mut impl Write, stored: &Stored) -> io::Result<()> {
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
    let mode = mode_name(metadata.mode);
    let origin = match metadata.origin {
        Origin::Ci => "CI",
        Origin::Local => "local",
    };

    writeln!(out, "Ingested run {}", stored.id)?;
    writeln!(out, "  commit:   {commit} {branch}")?;
    writeln!(
        out,
        "  engine:   {}{version}, {mode} run, {origin}",
        metadata.engine.name
    )?;
    if !metadata.run_dir.is_empty() {
        writeln!(out, "  run dir:  {}", metadata.run_dir)?;
    }
    let mutants: usize = stored.statuses.values().sum();
    writeln!(
        out,
        "  report:   {} in {}",
        count(mutants, "mutant"),
        count(stored.files, "file")
    )?;
    if !stored.statuses.is_empty() {
        writeln!(out, "  statuses: {}", statuses(&stored.statuses))?;
    }
    if stored.reused > 0 {
        let results = count(stored.reused, "result");
        writeln!(out, "  reused:   {results} of an earlier run")?;
    }
    if let (Some(base), Some(scope)) = (&stored.base, &metadata.scope) {
        let base = base.get(..12).unwrap_or(base);
        let files = count(scope.len(), "file");
        writeln!(out, "  scope:    {files} changed since {base}")?;
    }

    if metadata.is_ephemeral() {
        writeln!(
            out,
            "Ephemeral: this run belongs to no commit and is for the local view only."
        )?;
        if !stored.changed.is_empty() {
            let files = some_of(&stored.changed);
            writeln!(out, "  Tracked files differ from the commit: {files}")?;
        }
        if !stored.untracked.is_empty() {
            let files = some_of(&stored.untracked);
            writeln!(out, "  Git doesn't track files of the report: {files}")?;
        }
    }
    Ok(())
}

/// How many mutants have each status, e.g. `2 Killed, 1 Survived`.
fn statuses(counts: &BTreeMap<MutantStatus, usize>) -> String {
    let counts: Vec<String> = counts
        .iter()
        .map(|(status, count)| format!("{count} {status:?}"))
        .collect();
    counts.join(", ")
}

fn mode_name(mode: Mode) -> &'static str {
    match mode {
        Mode::Full => "full",
        Mode::Diff => "diff",
        Mode::Incremental => "incremental",
    }
}

fn count(n: usize, noun: &str) -> String {
    let plural = if n == 1 { "" } else { "s" };
    format!("{n} {noun}{plural}")
}
