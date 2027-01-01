//! Explicit ingest: checks an engine's report against the work tree and adds it to the archive in
//! `.mutrends/archive/`.
//!
//! The git state is captured with [`GitContext`], and the report is stored unchanged. With
//! [`Request::base`], the lines of the report's files that the diff changed are stored as the run's
//! scope, see [`crate::scope`].
//!
//! # Paths
//!
//! A report's paths are relative to the directory the engine ran in (the run directory), and
//! fingerprints need them relative to the top of the work tree. The run directory is stored with
//! the run, and [`repo_path`] converts a path with it. It is, in this order:
//!
//! 1. [`Request::run_dir`],
//! 2. the report's `projectRoot`, if that is a directory inside the work tree,
//! 3. [`Request::current_dir`]. That is the case for a report made on another machine.
//!
//! The paths of a Stryker.NET report are relative to its `projectRoot` by the time they get here
//! (see `engine/stryker_net.rs`). So for one, the run directory is where that directory is in the
//! work tree, and not where the engine ran.
//!
//! Without [`Request::run_dir`], a report whose `projectRoot` is in another work tree on this
//! machine is refused: the commit and the branch would be those of the wrong one. That includes
//! a linked work tree or a submodule nested inside this one.
//!
//! # What is checked
//!
//! An archived run can't be removed, so a report that doesn't belong to the work tree is
//! refused:
//!
//! - The report has mutated files. A run without any says nothing, and its run directory can't be
//!   checked.
//! - Each file of the report, mutated or test, is in the run directory, with the source the report
//!   has. A byte order mark and the kind of line endings don't count. This catches a wrong run
//!   directory and a report of other code, such as one that was made before the last commit.
//!   Test files are left out if the report has no source for them, if they are outside the work
//!   tree, or if git ignores them (compiled tests): no commit has those. Their paths may be
//!   absolute.
//! - The report wasn't stored for another commit already. It is most likely left over from
//!   then, because the engine didn't run or failed.
//!
//! The run is ephemeral (see the roadmap) if tracked files differ from `HEAD`, or if git doesn't
//! track one of the files that were compared: either way, what ran belongs to no commit.
//!
//! If not all tests were compared, untracked files may have been among them, or compiled to one of
//! them. [`Stored::maybe_used`] lists those, but they don't make the run ephemeral: most often they
//! have nothing to do with it.
//!
//! The same report is stored once per commit, so a repeated CI step adds nothing. A run of another
//! engine or in another run directory doesn't count: two packages with the same files can have the
//! same report. An ephemeral run belongs to no commit, so it only counts for another ephemeral run
//! on top of the same commit: the report may be ingested on a dirty tree first and after the commit
//! again. If the changes were undone instead, the report is stored as a clean run, since they may
//! have had nothing to do with it (a file the engine writes), and [`Stored::ephemeral_before`] names
//! the ephemeral one.
//!
//! A stored run never changes, so a repeated ingest can't add a base or another mode to it.
//! [`Archived::as_asked`] is false if it asked for one.
//!
//! [`Request::again`] stores a report that was stored before. That is needed if the engine did
//! run again and wrote the very same report, e.g. an incremental run that had nothing to do.
//!
//! The mode of a run that isn't given is [`Mode::Incremental`] if the report's options say
//! `incremental`. Else a run with a base is a [`Mode::Diff`] one, and one without it is a
//! [`Mode::Full`] one.
//!
//! # Known limitations
//!
//! - The git state is read at ingest, not when the engine ran. Only the report's files are
//!   compared: a change to another file (a helper, a configuration, a test file the report has no
//!   source for) that was made or undone in between is not noticed.
//! - A report that was ingested on a dirty tree can be stored as a clean run of a later commit that
//!   doesn't have the changes: whether they were committed or undone is not checked.
//! - A fork's branch that is checked out by name is only told from the branch of that name in this
//!   repository if CI says so for the commit. It doesn't if the branch got another commit after the
//!   CI job was started, or if the fork was deleted.
//! - If git tracks a file the engine writes, such as the report or StrykerJS's incremental file, the
//!   run is ephemeral whenever the engine changed it. [`Stored::changed`] names it.
//! - Local changes to a file marked `assume-unchanged` or `skip-worktree` are not noticed (see
//!   [`crate::git`]): the run counts as clean.
//! - The archive belongs to one work tree. `git worktree remove` deletes the archive of a linked
//!   work tree without a warning, since git ignores it.
//! - A report from another work tree is only noticed by its `projectRoot`. If it has none, or if
//!   that no longer exists, it is taken for one of this work tree.
//! - An untracked file that is no test file of the report (a helper, a configuration) doesn't make
//!   the run ephemeral, even if the run used it.
//! - Absolute paths of test files are only recognized on the machine the engine ran on. Elsewhere,
//!   those files count as outside the work tree.
//! - The keys of test files are taken for paths, but the format also allows class names. A report
//!   that has a source for such a key is refused, since there is no file of that name. No option
//!   gets around that.
//! - If `core.worktree` puts the work tree in a directory without a `.git`, every ingest fails:
//!   the repository is opened again from the top of the work tree.
//! - A file the report reaches through a symlink, and a file in a submodule, count as untracked.
//! - Absolute paths of mutated files are refused, apart from those of Stryker.NET.
//! - `\` in a report's path is taken for a separator, on every system.
//! - Two ingests of the same report at the same time can both store it.
//! - To find a repeated report, the metadata of all earlier runs is read. If one is damaged, that
//!   stops the ingest.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use mutrends_archive::{Archive, ArchiveError, Engine, Mode, Origin, RunId, RunMetadata, shown};

use crate::git::{self, GitContext, GitError, Tracking};
use crate::report::{MutantStatus, Report, ReportError};
use crate::scope::{Reuse, scope};

/// What to ingest, and what the report doesn't say about the run.
#[derive(Debug, Clone)]
pub struct Request {
    /// Where the ingest was called from.
    pub current_dir: PathBuf,
    /// The directory the report's paths are relative to (see the module docs), absolute or relative
    /// to `current_dir`.
    pub run_dir: Option<PathBuf>,
    /// The engine's name. Its version is taken from the report.
    pub engine: String,
    /// `None` takes one as the module docs say.
    pub mode: Option<Mode>,
    /// The commit the run's diff started from, as anything `git rev-parse` takes.
    pub base: Option<String>,
    pub origin: Origin,
    /// The branch, instead of the one `HEAD` points to or CI names.
    pub branch: Option<String>,
    /// The branch according to CI. If it is in a fork, it wins over the one `HEAD` points to, which
    /// only has the same name as one of this repository. Else it is for a detached `HEAD`.
    pub ci_branch: Option<CiBranch>,
    pub started_at_ms: Option<u64>,
    pub duration_ms: Option<u64>,
    /// Store the report even if it already is in the archive.
    pub again: bool,
}

/// The branch that `HEAD` is on, according to CI.
#[derive(Debug, Clone)]
pub struct CiBranch {
    /// If the branch is in a fork, this has to tell it from those of this repository.
    pub name: String,
    /// Whether the branch is in a fork.
    pub fork: bool,
    /// The commits this is known for, as full ids. If `HEAD` is another one, it was checked out by
    /// the CI job itself and may be on any branch, so this one is not recorded.
    pub commits: Vec<String>,
}

/// What [`ingest`] did.
#[derive(Debug, Clone)]
pub enum Outcome {
    Stored(Box<Stored>),
    /// The archive already has this report for this commit, engine and run directory, as this run.
    /// Nothing was stored.
    AlreadyArchived(Box<Archived>),
}

/// The run that already has the report.
#[derive(Debug, Clone)]
pub struct Archived {
    pub id: RunId,
    pub metadata: RunMetadata,
    /// Whether it has the mode and the scope of the request, as far as that names them. If not, the
    /// request was not met: a stored run doesn't change.
    pub as_asked: bool,
}

/// The run that was added to the archive.
#[derive(Debug, Clone)]
pub struct Stored {
    pub id: RunId,
    pub metadata: RunMetadata,
    /// How many files the report has.
    pub files: usize,
    /// How many of the report's mutants have each status. In a partial or incremental run these
    /// are not the status counts of the project.
    pub statuses: BTreeMap<MutantStatus, usize>,
    /// How many of those the run took over from an earlier one, see [`crate::scope`].
    pub reused: usize,
    /// With [`Request::base`]: the commit the diff was taken from, where `HEAD` branched off it.
    pub base: Option<String>,
    /// The tracked files that differ from the commit, relative to the top of the work tree.
    pub changed: Vec<String>,
    /// The report's mutated and test files that git doesn't track, relative to the top of the work
    /// tree. Test files that git ignores are not listed.
    pub untracked: Vec<String>,
    /// Untracked files that the run may have used as tests, for a clean run whose tests were not
    /// all compared with the work tree. Relative to the top of the work tree, and without files
    /// that git ignores. A directory without tracked files stands for its files.
    pub maybe_used: Vec<String>,
    /// For a clean run: the latest ephemeral run on top of the same commit with this report. What
    /// made it ephemeral was undone since, not committed, but the engine may have used it. `None`
    /// with [`Request::again`], which says that the engine ran again.
    pub ephemeral_before: Option<RunId>,
}

/// Why a report was not ingested.
#[derive(Debug, thiserror::Error)]
pub enum IngestError {
    #[error(transparent)]
    Report(#[from] ReportError),
    #[error(transparent)]
    Git(#[from] GitError),
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error("{}: {source}", shown(path))]
    Io { path: PathBuf, source: io::Error },
    #[error(
        "the run directory {} is not inside the work tree {}",
        shown(run_dir),
        shown(root)
    )]
    RunDirOutside { run_dir: PathBuf, root: PathBuf },
    #[error(
        "the report was made in {}, which belongs to another work tree than {}",
        shown(project_root),
        shown(root)
    )]
    OtherWorkTree {
        project_root: PathBuf,
        root: PathBuf,
    },
    #[error("the run directory {} is not valid UTF-8", shown(.0))]
    RunDirNotUtf8(PathBuf),
    #[error("the report's path {0:?} is absolute or leads out of the work tree")]
    UnusablePath(String),
    #[error(
        "the report's file {path:?} is not in the run directory {}: is the run directory right?",
        shown(run_dir)
    )]
    MissingFile { path: String, run_dir: PathBuf },
    #[error(
        "{path} differs from the source in the report: the report was made from other code, \
         or the run directory is wrong"
    )]
    SourceDiffers { path: String },
    #[error("the report has no mutated files")]
    NoFiles,
    #[error("a full run has no base: it mutated all of the code, not only what a diff changed")]
    FullRunWithBase,
    #[error(
        "this report was already ingested for commit {commit} as run {id}: \
         it seems to be left over from an earlier run of the engine"
    )]
    StoredForOtherCommit { id: RunId, commit: String },
}

/// The path relative to the top of the work tree for the path `key` of a report that was made in
/// `run_dir`, which is relative to the top ([`RunMetadata::run_dir`]).
///
/// `None` if `key` is absolute or leads out of the work tree.
pub fn repo_path(run_dir: &str, key: &str) -> Option<String> {
    let key = key.replace('\\', "/");
    let drive = key.as_bytes().get(1) == Some(&b':') && key.as_bytes()[0].is_ascii_alphabetic();
    if key.starts_with('/') || drive {
        return None;
    }
    let mut parts = Vec::new();
    for part in run_dir.split('/').chain(key.split('/')) {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Checks the report and adds it to the archive of the work tree.
pub fn ingest(json: &[u8], request: &Request) -> Result<Outcome, IngestError> {
    let report = Report::from_json(json)?;
    if report.files.is_empty() {
        return Err(IngestError::NoFiles);
    }
    if request.base.is_some() && request.mode == Some(Mode::Full) {
        return Err(IngestError::FullRunWithBase);
    }

    let explicit = match &request.run_dir {
        Some(dir) => Some(canonicalize(&request.current_dir.join(dir))?),
        None => None,
    };
    let context = GitContext::capture(explicit.as_deref().unwrap_or(&request.current_dir))?;
    // Canonicalized like the run directory, so that the two can be compared.
    let root = canonicalize(&context.root)?;
    let run_dir = match explicit {
        Some(dir) => dir,
        None => match project_root(&report, &root)? {
            Some(dir) => dir,
            None => canonicalize(&request.current_dir)?,
        },
    };
    let relative = relative_dir(&run_dir, &root)?;

    let mut paths = Vec::new();
    let mut sources = Vec::new();
    for (key, file) in &report.files {
        let path =
            repo_path(&relative, key).ok_or_else(|| IngestError::UnusablePath(key.clone()))?;
        paths.push(path);
        sources.push((key, &file.source));
    }
    // The paths of the mutated files, in the order of the report.
    let mutated = paths.clone();
    // Whether the run may have used tests that are not compared below.
    let mut unchecked_tests = report
        .test_files
        .as_ref()
        .is_none_or(|files| files.is_empty());
    for (key, file) in report.test_files.iter().flatten() {
        let Some(source) = &file.source else {
            unchecked_tests = true;
            continue;
        };
        let path = match absolute_in_root(Path::new(key), &root) {
            Some(path) => repo_path("", &path),
            None => repo_path(&relative, key),
        };
        if let Some(path) = path {
            paths.push(path);
            sources.push((key, source));
        } else {
            unchecked_tests = true;
        }
    }
    let tracking = git::tracking(&context.root, &paths)?;
    let mut untracked = Vec::new();
    for (i, (path, tracking)) in paths.into_iter().zip(tracking).enumerate() {
        let is_test = i >= report.files.len();
        if is_test && tracking == Tracking::Ignored {
            // It may be compiled from an untracked file.
            unchecked_tests = true;
            continue;
        }
        let (key, source) = sources[i];
        check_source(&root, &path, source, key, &run_dir)?;
        // A file with tests in it can be both mutated and a test file.
        if tracking != Tracking::Tracked && !untracked.contains(&path) {
            untracked.push(path);
        }
    }
    let dirty = context.dirty || !untracked.is_empty();

    // Before the archive is searched: a base that can't be used is an error in any case.
    let (base, scope) = match &request.base {
        Some(name) => {
            let base = git::base(&context.root, name, &context.commit, &mutated)?;
            let sources = report.files.values().map(|file| file.source.as_str());
            let files = mutated.iter().cloned().zip(base.sources).zip(sources);
            let scope = scope(files.map(|((path, before), after)| (path, before, after)));
            (Some(base.commit), Some(scope))
        }
        None => (None, None),
    };

    // In the canonical form, since Windows limits the length of other paths.
    let archive = Archive::in_work_tree(&root);
    let mut ephemeral_before = None;
    if !request.again {
        let mut earlier = archive.with_report(json)?;
        earlier.retain(|(_, run)| {
            run.run_dir == relative
                && run.engine.name == request.engine
                && (!run.is_ephemeral() || run.commit == context.commit)
        });
        if !dirty {
            // They don't count for a clean run, but `HEAD` is still the same: the changes can't have
            // been committed.
            let ephemeral = earlier.extract_if(.., |(_, run)| run.is_ephemeral());
            ephemeral_before = ephemeral.last().map(|(id, _)| id);
        }
        let as_asked = |run: &RunMetadata| {
            request.mode.is_none_or(|mode| mode == run.mode)
                && (request.base.is_none() || run.scope == scope)
        };
        let same_commit = || {
            earlier
                .iter()
                .filter(|(_, run)| run.commit == context.commit)
        };
        let found = same_commit().find(|(_, run)| as_asked(run));
        if let Some((id, run)) = found.or_else(|| same_commit().next()) {
            return Ok(Outcome::AlreadyArchived(Box::new(Archived {
                id: id.clone(),
                as_asked: as_asked(run),
                metadata: run.clone(),
            })));
        }
        if let Some((id, run)) = earlier.pop() {
            return Err(IngestError::StoredForOtherCommit {
                id,
                commit: run.commit,
            });
        }
    }

    let maybe_used = if !dirty && unchecked_tests {
        git::untracked(&context.root)?
    } else {
        Vec::new()
    };

    let default_mode = if report.says_incremental() {
        Mode::Incremental
    } else if base.is_some() {
        Mode::Diff
    } else {
        Mode::Full
    };
    let ci_branch = request
        .ci_branch
        .as_ref()
        .filter(|branch| branch.commits.contains(&context.commit));
    let current_branch = match ci_branch {
        Some(branch) if branch.fork => Some(branch.name.clone()),
        _ => context
            .branch
            .or_else(|| ci_branch.map(|branch| branch.name.clone())),
    };
    let metadata = RunMetadata {
        recorded_at_ms: now_ms(),
        commit: context.commit,
        parents: context.parents,
        branch: request.branch.clone().or(current_branch),
        dirty,
        engine: Engine {
            name: request.engine.clone(),
            version: report
                .framework
                .as_ref()
                .and_then(|framework| framework.version.clone()),
        },
        mode: request.mode.unwrap_or(default_mode),
        origin: request.origin,
        started_at_ms: request.started_at_ms,
        duration_ms: request.duration_ms,
        run_dir: relative,
        scope,
    };
    let id = archive.append(&metadata, json)?;

    let reuse = Reuse::of(&report, metadata.mode, metadata.scope.as_deref());
    let mut statuses = BTreeMap::new();
    let mut reused = 0;
    for (file, path) in report.files.values().zip(&mutated) {
        for mutant in &file.mutants {
            *statuses.entry(mutant.status).or_insert(0) += 1;
            reused += usize::from(reuse.is_reused(path, mutant));
        }
    }
    Ok(Outcome::Stored(Box::new(Stored {
        id,
        metadata,
        files: report.files.len(),
        statuses,
        reused,
        base,
        changed: context.changed,
        untracked,
        maybe_used,
        ephemeral_before,
    })))
}

/// Checks that the file at `path`, which the report calls `key`, has the source the report has.
fn check_source(
    root: &Path,
    path: &str,
    source: &str,
    key: &str,
    run_dir: &Path,
) -> Result<(), IngestError> {
    let on_disk = root.join(path);
    let current = fs::read(&on_disk).map_err(|e| {
        if e.kind() == io::ErrorKind::NotFound {
            IngestError::MissingFile {
                path: key.to_string(),
                run_dir: run_dir.to_path_buf(),
            }
        } else {
            IngestError::Io {
                path: on_disk,
                source: e,
            }
        }
    })?;
    if normalized(&String::from_utf8_lossy(&current)) != normalized(source) {
        return Err(IngestError::SourceDiffers {
            path: path.to_string(),
        });
    }
    Ok(())
}

fn canonicalize(path: &Path) -> Result<PathBuf, IngestError> {
    fs::canonicalize(path).map_err(|source| IngestError::Io {
        path: path.to_path_buf(),
        source,
    })
}

/// The report's `projectRoot`, if it is a directory inside `root`. It is from the machine the
/// engine ran on, which may be another one.
///
/// It is an error if it belongs to another work tree on this machine.
fn project_root(report: &Report, root: &Path) -> Result<Option<PathBuf>, IngestError> {
    let dir = report.project_root.as_deref().map(Path::new);
    let Some(dir) = dir
        .filter(|dir| dir.is_absolute())
        .and_then(|dir| fs::canonicalize(dir).ok())
        .filter(|dir| dir.is_dir())
    else {
        return Ok(None);
    };
    if git::work_tree(&dir).is_some_and(|other| other != root) {
        return Err(IngestError::OtherWorkTree {
            project_root: dir,
            root: root.to_path_buf(),
        });
    }
    Ok(dir.starts_with(root).then_some(dir))
}

/// The absolute path `path` relative to `root`, which is canonical. `None` if it is relative or
/// not inside `root`. The file doesn't have to exist, and `..` may be left in the result.
fn absolute_in_root(path: &Path, root: &Path) -> Option<String> {
    if !path.is_absolute() {
        return None;
    }
    if let Ok(relative) = path.strip_prefix(root) {
        return relative.to_str().map(str::to_string);
    }
    // `root` may be spelled in another way, e.g. through a symlink.
    let (dir, rest) = path.ancestors().skip(1).find_map(|dir| {
        let rest = path.strip_prefix(dir).ok()?;
        Some((fs::canonicalize(dir).ok()?, rest))
    })?;
    let path = dir.join(rest);
    path.strip_prefix(root).ok()?.to_str().map(str::to_string)
}

/// `dir` relative to `root`, with `/` as separator. Both are canonical.
fn relative_dir(dir: &Path, root: &Path) -> Result<String, IngestError> {
    let relative = dir
        .strip_prefix(root)
        .map_err(|_| IngestError::RunDirOutside {
            run_dir: dir.to_path_buf(),
            root: root.to_path_buf(),
        })?;
    let parts = relative
        .iter()
        .map(|part| part.to_str())
        .collect::<Option<Vec<_>>>()
        .ok_or_else(|| IngestError::RunDirNotUtf8(dir.to_path_buf()))?;
    Ok(parts.join("/"))
}

/// A source without what a checkout or an engine may change: a byte order mark and `\r\n`.
fn normalized(source: &str) -> Cow<'_, str> {
    let source = source.strip_prefix('\u{feff}').unwrap_or(source);
    if source.contains("\r\n") {
        source.replace("\r\n", "\n").into()
    } else {
        source.into()
    }
}

fn now_ms() -> u64 {
    // A clock before 1970 is not worth failing for.
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_millis() as u64)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repo_paths_are_relative_to_the_top_of_the_work_tree() {
        for (run_dir, key, expected) in [
            ("", "src/a.ts", Some("src/a.ts")),
            ("packages/a", "src/a.ts", Some("packages/a/src/a.ts")),
            ("packages/a", "./src//a.ts", Some("packages/a/src/a.ts")),
            ("packages/a", "../b/a.ts", Some("packages/b/a.ts")),
            ("packages/a", r"src\a.ts", Some("packages/a/src/a.ts")),
            ("packages/a", "../../a.ts", Some("a.ts")),
            ("packages/a", "../../../a.ts", None),
            ("", "../a.ts", None),
            ("", "/src/a.ts", None),
            ("", r"C:\src\a.ts", None),
            ("", "", None),
        ] {
            assert_eq!(
                repo_path(run_dir, key).as_deref(),
                expected,
                "{run_dir:?} {key:?}"
            );
        }
    }

    #[test]
    fn only_byte_order_marks_and_crlf_are_ignored_in_sources() {
        assert_eq!(normalized("\u{feff}a\r\nb\n"), "a\nb\n");
        assert_eq!(normalized("a\rb "), "a\rb ");
    }
}
