//! The git state a run was made in: commit, parents, branch and whether the work tree was dirty.
//!
//! Captured with `gix`, never by running `git`. It is read **before** the engine runs (wrapper
//! mode) or when a report is ingested (explicit ingest), and stored with the raw report, so the
//! history can be rebuilt without the repository.
//!
//! # What is recorded
//!
//! - `commit`: the full object id of `HEAD`, in lowercase hex.
//! - `parents`: the commit's parents in order. Empty for a root commit, two or more for a merge.
//!   In a shallow clone, the parents of the oldest commit are listed but their objects are
//!   missing.
//! - `branch`: the short name of the branch `HEAD` points to (`feature/x`, not
//!   `refs/heads/feature/x`). `None` on a detached `HEAD`, which is how CI usually checks out a
//!   pull request, so a caller must be able to take the branch from elsewhere.
//! - `dirty`: tracked files differ from `HEAD`, either in the index (staged) or in the work tree.
//!   Such a run belongs to no commit and is ephemeral (see the roadmap). `changed` names the files.
//! - `root`: the work tree's top directory, absolute and with symlinks resolved, however `dir`
//!   was spelled. A report's paths are relative to the directory the engine ran in, and
//!   fingerprints need them relative to this one.
//!
//! A tracked file that can't be read (no permission, a failing stat) is a [`GitError::Read`]
//! unless another change already makes the tree dirty: the tree is never called clean when it
//! wasn't fully checked.
//!
//! # Known limitations
//!
//! - **Untracked files don't make a tree dirty.** A run that mutated a file git doesn't know
//!   still counts as clean. Counting them would turn every run dirty that leaves its own output
//!   (`.mutrends/`, `.stryker-tmp/`) outside `.gitignore`. [`crate::ingest`] checks the report's
//!   files against the index instead.
//! - **Files git is told not to look at count as unchanged:** local changes to a tracked file marked
//!   `assume-unchanged` or `skip-worktree` don't make the tree dirty, like in `git status`.
//! - Submodules are checked as configured (`submodule.<name>.ignore`), like `git status` does.
//! - Bare repositories and repositories without a commit are errors: such a run belongs to no
//!   commit.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use gix::index::entry::Mode;

/// Why the git state could not be captured.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("no git repository found at or above {}: {reason}", dir.display())]
    NotARepository { dir: PathBuf, reason: String },
    #[error("{} is a bare repository and has no work tree", .0.display())]
    Bare(PathBuf),
    #[error("the repository at {} has no commit yet", .0.display())]
    NoCommits(PathBuf),
    #[error("reading the git repository at {} failed: {reason}", root.display())]
    Read { root: PathBuf, reason: String },
}

/// The git state of a run.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GitContext {
    /// The top directory of the work tree, absolute and with symlinks resolved.
    pub root: PathBuf,
    /// `HEAD`'s commit id, in lowercase hex.
    pub commit: String,
    /// The commit's parents, in order.
    pub parents: Vec<String>,
    /// The short name of the current branch, `None` on a detached `HEAD`.
    pub branch: Option<String>,
    /// Whether tracked files differ from `HEAD`. Untracked files don't count.
    pub dirty: bool,
    /// The files that make the tree dirty, sorted and relative to `root`. Empty if it is clean.
    pub changed: Vec<String>,
}

impl GitContext {
    /// Captures the state of the repository that contains `dir`.
    ///
    /// `dir` may be any directory inside the work tree, e.g. where the engine runs.
    pub fn capture(dir: &Path) -> Result<Self, GitError> {
        let repo = gix::discover(dir).map_err(|e| GitError::NotARepository {
            dir: dir.to_path_buf(),
            reason: e.to_string(),
        })?;
        let workdir = repo
            .workdir()
            .ok_or_else(|| GitError::Bare(repo.git_dir().to_path_buf()))?;
        // `workdir()` is spelled as discovery found it: relative to the current directory when
        // `dir` is relative (`../..`, or even empty at the top), and through any symlink in `dir`.
        let workdir = if workdir.as_os_str().is_empty() {
            Path::new(".")
        } else {
            workdir
        };
        let root = gix::path::realpath(workdir).map_err(|e| GitError::Read {
            root: workdir.to_path_buf(),
            reason: e.to_string(),
        })?;
        let read = |e: &dyn std::fmt::Display| GitError::Read {
            root: root.clone(),
            reason: e.to_string(),
        };

        let head = repo.head().map_err(|e| read(&e))?;
        if head.is_unborn() {
            return Err(GitError::NoCommits(root));
        }
        let branch = head
            .referent_name()
            .and_then(|name| name.as_bstr().strip_prefix(b"refs/heads/"))
            .map(|name| String::from_utf8_lossy(name).into_owned());
        let commit = repo.head_commit().map_err(|e| read(&e))?;
        let parents = commit.parent_ids().map(|id| id.to_string()).collect();
        let commit = commit.id.to_string();
        let changed = changed(&repo).map_err(|e| read(&e))?;

        Ok(Self {
            root,
            commit,
            parents,
            branch,
            dirty: !changed.is_empty(),
            changed,
        })
    }
}

/// What git knows about a path.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Tracking {
    /// It is in the index as a file, whether or not a `.gitignore` matches it.
    Tracked,
    /// It is not in the index, and git is told to ignore it.
    Ignored,
    /// Neither, or a tracked symlink: git knows where it points to, not what is there.
    Untracked,
}

/// What git knows about each of `paths` in the work tree at `root`, in their order.
///
/// The paths are relative to `root`, use `/` and don't have to exist.
pub(crate) fn tracking(root: &Path, paths: &[String]) -> Result<Vec<Tracking>, GitError> {
    let read = |e: &dyn std::fmt::Display| GitError::Read {
        root: root.to_path_buf(),
        reason: e.to_string(),
    };
    let repo = gix::open(root).map_err(|e| read(&e))?;
    let index = repo.index_or_empty().map_err(|e| read(&e))?;
    let source = gix::worktree::stack::state::ignore::Source::WorktreeThenIdMappingIfNotSkipped;
    let mut excludes = repo.excludes(&index, None, source).map_err(|e| read(&e))?;
    paths
        .iter()
        .map(|path| {
            if let Some(entry) = index.entry_by_path(path.as_str().into()) {
                let is_file = matches!(entry.mode, Mode::FILE | Mode::FILE_EXECUTABLE);
                return Ok(if is_file {
                    Tracking::Tracked
                } else {
                    Tracking::Untracked
                });
            }
            let ignored = excludes
                .at_path(path, None)
                .map_err(|e| read(&e))?
                .is_excluded();
            Ok(if ignored {
                Tracking::Ignored
            } else {
                Tracking::Untracked
            })
        })
        .collect()
}

/// The top directory of the work tree that contains `dir`, with symlinks resolved. `None` if there
/// is none, or if its repository can't be opened.
pub(crate) fn work_tree(dir: &Path) -> Option<PathBuf> {
    let repo = gix::discover(dir).ok()?;
    std::fs::canonicalize(repo.workdir()?).ok()
}

/// The untracked files in the work tree at `root` that git doesn't ignore, sorted and relative to
/// `root`. A directory without tracked files is listed instead of its files.
pub(crate) fn untracked(root: &Path) -> Result<Vec<String>, GitError> {
    list_untracked(root).map_err(|e| GitError::Read {
        root: root.to_path_buf(),
        reason: e.to_string(),
    })
}

fn list_untracked(root: &Path) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let repo = gix::open(root)?;
    // Set here, since `status.showUntrackedFiles` may turn them off.
    let options = repo
        .dirwalk_options()?
        .emit_untracked(gix::dir::walk::EmissionMode::CollapseDirectory);
    let items = repo
        .status(gix::progress::Discard)?
        .index_worktree_rewrites(None)
        .index_worktree_options_mut(|opts| opts.dirwalk_options = Some(options))
        .into_index_worktree_iter(Vec::new())?;
    let mut files = Vec::new();
    for item in items {
        if let gix::status::index_worktree::Item::DirectoryContents { entry, .. } = item?
            && entry.status == gix::dir::entry::Status::Untracked
        {
            files.push(entry.rela_path.to_string());
        }
    }
    files.sort();
    Ok(files)
}

/// The tracked files that differ from `HEAD`, in the index or in the work tree, sorted.
///
/// Not `Repository::is_dirty`: it stops at the first error of the index-to-worktree check and
/// reports that as clean, which with gix's `parallel` feature makes an unreadable file clean.
/// Here any change counts, and an error without a change is an error.
fn changed(
    repo: &gix::Repository,
) -> Result<Vec<String>, Box<dyn std::error::Error + Send + Sync>> {
    let items = repo
        .status(gix::progress::Discard)?
        .tree_index_track_renames(gix::status::tree_index::TrackRenames::Disabled)
        .index_worktree_rewrites(None)
        .index_worktree_submodules(gix::status::Submodule::AsConfigured { check_dirty: true })
        .index_worktree_options_mut(|opts| opts.dirwalk_options = None)
        .into_iter(Vec::new())?;
    // A set, since a file can differ both in the index and in the work tree.
    let mut changed = BTreeSet::new();
    let mut error = None;
    for item in items {
        match item {
            Ok(item) => {
                changed.insert(item.location().to_string());
            }
            Err(e) => {
                error.get_or_insert(e);
            }
        }
    }
    match error {
        Some(e) if changed.is_empty() => Err(e.into()),
        _ => Ok(changed.into_iter().collect()),
    }
}
