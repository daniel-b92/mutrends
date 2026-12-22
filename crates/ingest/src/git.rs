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
//!   Such a run belongs to no commit and is ephemeral (see the roadmap).
//! - `root`: the work tree's top directory. A report's paths are relative to the directory the
//!   engine ran in, and fingerprints need them relative to this one.
//!
//! # Known limitations
//!
//! - **Untracked files don't make a tree dirty.** A run that mutated a file git doesn't know
//!   still counts as clean. Counting them would turn every run dirty that leaves its own output
//!   (`.mutrends/`, `.stryker-tmp/`) outside `.gitignore`. Whoever has the report can check its
//!   file paths against the index instead.
//! - Submodules are checked as configured (`submodule.<name>.ignore`), like `git status` does.
//! - Bare repositories and repositories without a commit are errors: such a run belongs to no
//!   commit.

use std::path::{Path, PathBuf};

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
    /// The top directory of the work tree.
    pub root: PathBuf,
    /// `HEAD`'s commit id, in lowercase hex.
    pub commit: String,
    /// The commit's parents, in order.
    pub parents: Vec<String>,
    /// The short name of the current branch, `None` on a detached `HEAD`.
    pub branch: Option<String>,
    /// Whether tracked files differ from `HEAD`. Untracked files don't count.
    pub dirty: bool,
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
        let root = repo
            .workdir()
            .ok_or_else(|| GitError::Bare(repo.git_dir().to_path_buf()))?
            .to_path_buf();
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
        let dirty = repo.is_dirty().map_err(|e| read(&e))?;

        Ok(Self {
            root,
            commit,
            parents,
            branch,
            dirty,
        })
    }
}
