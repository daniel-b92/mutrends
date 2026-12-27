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
//!   fingerprints need them relative to this one. Only symlinks are resolved: where the file
//!   system ignores the case of letters, as on Windows and macOS by default, it stays as `dir`
//!   had it, and so do short names on Windows (`RUNNER~1`). Canonicalize it before comparing
//!   paths.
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
//!
//! # The base of a diff
//!
//! For the scope of a run (see [`crate::scope`]), a commit named by the user is taken the way
//! `git diff name...HEAD` takes it: the files are read from the best common ancestor of it and
//! `HEAD`, so commits that only the named one has don't count as changes. If there are several best
//! ones, only one is used.
//!
//! A file in a submodule was in another repository, so it counts as one that wasn't there. A partial
//! clone may not have the files of the base. Unlike `git`, `gix` doesn't fetch them, so that is a
//! [`GitError::MissingObject`].
//!
//! # Reading the history
//!
//! [`Commits`] gives the parents of a commit, the files that differ between two commits and the
//! content of a file at a commit, for the rebuild of the database. Unlike a run's state, all of
//! them may be unknown: a shallow clone or garbage collection removes commits, and a partial clone
//! leaves out files.

use std::collections::BTreeSet;
use std::ops::ControlFlow;
use std::path::{Path, PathBuf};

use gix::index::entry::Mode;
use mutrends_archive::{shown, shown_in};

/// Why the git state could not be captured.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("no git repository found at or above {}: {reason}", shown(dir))]
    NotARepository { dir: PathBuf, reason: String },
    #[error("{} is a bare repository and has no work tree", shown(.0))]
    Bare(PathBuf),
    #[error("the repository at {} has no commit yet", shown(.0))]
    NoCommits(PathBuf),
    #[error("reading the git repository at {} failed: {reason}", shown(root))]
    Read { root: PathBuf, reason: String },
    #[error(
        "{name:?} doesn't name a commit of the repository ({reason}). CI jobs often have no local \
         branches and not the whole history: fetch it, and name it e.g. origin/main"
    )]
    UnknownBase { name: String, reason: String },
    #[error(
        "the repository has no common ancestor of HEAD and {name:?}. A shallow clone needs more of \
         the history"
    )]
    NoMergeBase { name: String },
    #[error(
        "the repository doesn't have {path:?} as it was in commit {commit}, where HEAD branched off \
         {name:?}. A partial clone (`git clone --filter`) leaves out such files: run \
         `git diff {name}...HEAD` once, which fetches them"
    )]
    MissingObject {
        /// The base as the user named it.
        name: String,
        commit: String,
        path: String,
    },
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
        let repo = discover(dir)?;
        let root = root(&repo)?.ok_or_else(|| GitError::Bare(repo.git_dir().to_path_buf()))?;
        let read = |e: &dyn std::fmt::Display| GitError::Read {
            root: root.clone(),
            reason: shown_in(e, &root),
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

/// The repository that contains `dir`.
fn discover(dir: &Path) -> Result<gix::Repository, GitError> {
    gix::discover(dir).map_err(|e| GitError::NotARepository {
        dir: dir.to_path_buf(),
        // It repeats the path.
        reason: shown_in(&e, dir),
    })
}

/// The top directory of the work tree of `repo`, absolute and with symlinks resolved. `None`
/// for a bare repository.
fn root(repo: &gix::Repository) -> Result<Option<PathBuf>, GitError> {
    let Some(workdir) = repo.workdir() else {
        return Ok(None);
    };
    // `workdir()` is spelled as discovery found it: relative to the current directory when the
    // directory it started in is relative (`../..`, or even empty at the top), and through any
    // symlink in it.
    let workdir = if workdir.as_os_str().is_empty() {
        Path::new(".")
    } else {
        workdir
    };
    gix::path::realpath(workdir)
        .map(Some)
        .map_err(|e| GitError::Read {
            root: workdir.to_path_buf(),
            reason: shown_in(&e, workdir),
        })
}

/// The files that differ between two commits, sorted and relative to the top of the work tree.
///
/// Submodules are not listed, so a file that one replaces is listed as deleted, and one that
/// replaces it as added.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Changes {
    pub added: Vec<String>,
    pub deleted: Vec<String>,
    pub modified: Vec<String>,
    /// The files that `git diff -M` takes for renamed ones. Their old paths are in `deleted` too,
    /// and their new ones in `added`.
    ///
    /// The settings are those that git has by default, whatever the user's config says: 50%
    /// similarity, no copies and a limit of 1000. Past that limit, only files with the same content
    /// are found, and those that are at least 75% similar and whose file name is only once among the
    /// other deleted files and only once among the other added ones. No git attributes apply, so the
    /// contents alone say whether a file is binary.
    pub renamed: Vec<Rename>,
    /// The `deleted` files that may have been renamed, if the repository can't compare the contents,
    /// such as a partial clone. Then `renamed` is empty. Else this is.
    pub maybe_renamed: Vec<String>,
}

/// A file that was renamed, or moved to another directory.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Rename {
    pub from: String,
    pub to: String,
}

/// The commits of a repository.
pub struct Commits {
    repo: gix::Repository,
    root: Option<PathBuf>,
}

impl Commits {
    /// Opens the repository that contains `dir`.
    pub fn open(dir: &Path) -> Result<Self, GitError> {
        let repo = discover(dir)?;
        let root = root(&repo)?;
        Ok(Self { repo, root })
    }

    /// The top directory of the work tree, absolute and with symlinks resolved. `None` for a
    /// bare repository.
    pub fn root(&self) -> Option<&Path> {
        self.root.as_deref()
    }

    /// The parents of the commit with the full id `commit`, in order. `None` if the repository
    /// doesn't have the commit.
    pub fn parents(&self, commit: &str) -> Result<Option<Vec<String>>, GitError> {
        let commit = self.commit(commit)?;
        Ok(commit.map(|commit| commit.parent_ids().map(|id| id.to_string()).collect()))
    }

    /// The files that differ between the commits `from` and `to`, given as full ids. `None` if
    /// the repository doesn't have one of them or its tree.
    pub fn changes(&self, from: &str, to: &str) -> Result<Option<Changes>, GitError> {
        let (Some(from), Some(to)) = (self.tree(from)?, self.tree(to)?) else {
            return Ok(None);
        };
        let diff = self
            .repo
            .diff_tree_to_tree(&from, &to, gix::diff::Options::default())
            .map_err(|e| self.read_error(&e))?;

        use gix::object::tree::diff::ChangeDetached as Change;
        let mut changes = Changes::default();
        // The files that a submodule replaces: git never takes them for renamed.
        let mut replaced = Vec::new();
        let add = |list: &mut Vec<String>, mode: gix::objs::tree::EntryMode, path: &[u8]| {
            // Directories are listed too, along with their files.
            if mode.is_blob_or_symlink() {
                list.push(String::from_utf8_lossy(path).into_owned());
            }
        };
        for change in &diff {
            match change {
                Change::Addition {
                    location,
                    entry_mode,
                    ..
                } => add(&mut changes.added, *entry_mode, location),
                Change::Deletion {
                    location,
                    entry_mode,
                    ..
                } => add(&mut changes.deleted, *entry_mode, location),
                Change::Modification {
                    location,
                    previous_entry_mode,
                    entry_mode,
                    ..
                } => {
                    let was_file = previous_entry_mode.is_blob_or_symlink();
                    if was_file && entry_mode.is_blob_or_symlink() {
                        add(&mut changes.modified, *entry_mode, location);
                    } else {
                        // At most one of the two is a file: the other is a submodule.
                        add(&mut changes.deleted, *previous_entry_mode, location);
                        add(&mut replaced, *previous_entry_mode, location);
                        add(&mut changes.added, *entry_mode, location);
                    }
                }
                // Only with rename tracking, which is off here.
                Change::Rewrite {
                    source_location,
                    source_entry_mode,
                    location,
                    entry_mode,
                    ..
                } => {
                    add(&mut changes.deleted, *source_entry_mode, source_location);
                    add(&mut changes.added, *entry_mode, location);
                }
            }
        }
        changes.added.sort();
        changes.deleted.sort();
        changes.modified.sort();
        if !changes.added.is_empty() && !changes.deleted.is_empty() {
            match self.renames(&from, &to) {
                Some(renamed) => changes.renamed = renamed,
                None => {
                    let gone = changes.deleted.iter();
                    let gone = gone.filter(|path| !replaced.contains(*path));
                    changes.maybe_renamed = gone.cloned().collect();
                }
            }
        }
        Ok(Some(changes))
    }

    /// The renames between two trees, sorted. `None` if the contents can't be compared.
    fn renames(&self, from: &gix::Tree, to: &gix::Tree) -> Option<Vec<Rename>> {
        // Not from the user's config, so that every rebuild finds the same ones.
        let rewrites = gix::diff::Rewrites {
            copies: None,
            percentage: Some(0.5),
            limit: 1000,
            track_empty: false,
        };
        let options = gix::diff::Options::default().with_rewrites(Some(rewrites));
        let text = |path: &[u8]| String::from_utf8_lossy(path).into_owned();
        let mut renames = Vec::new();
        let diff = gix::diff::tree_with_rewrites(
            gix::objs::TreeRefIter::from_bytes(&from.data, from.id.kind()),
            gix::objs::TreeRefIter::from_bytes(&to.data, to.id.kind()),
            &mut self.contents_only(),
            &mut Default::default(),
            &self.repo.objects,
            |change| {
                if let gix::diff::tree_with_rewrites::ChangeRef::Rewrite {
                    source_location,
                    source_entry_mode,
                    location,
                    entry_mode,
                    ..
                } = change
                {
                    // Directories can be renamed too, along with their files.
                    if source_entry_mode.is_blob_or_symlink() && entry_mode.is_blob_or_symlink() {
                        renames.push(Rename {
                            from: text(source_location),
                            to: text(location),
                        });
                    }
                }
                Ok(ControlFlow::Continue(()))
            },
            options.into(),
        );
        diff.ok()?;
        renames.sort();
        Some(renames)
    }

    /// What the rename detection reads the files through: their contents as they are stored, with
    /// no git attributes. Those come from the index, `.git/info/attributes` and the user's files,
    /// and can make a file binary. The CRs of its CRLF line endings then count towards the
    /// similarity, so the same two commits would give other renames.
    fn contents_only(&self) -> gix::diff::blob::Platform {
        use gix::diff::blob::{Pipeline, Platform, pipeline, platform};
        use gix::worktree::{Stack, stack};

        let no_filters = gix::filter::plumbing::Pipeline::new(
            Default::default(),
            self.repo.object_hash(),
            Default::default(),
        );
        // It reads from the list of files it is given, which is empty.
        let no_attributes = Stack::new(
            PathBuf::new(),
            stack::State::AttributesStack(Default::default()),
            gix::glob::pattern::Case::Sensitive,
            Vec::new(),
            Vec::new(),
        );
        Platform::new(
            platform::Options::default(),
            Pipeline::new(
                Default::default(),
                no_filters,
                Vec::new(),
                pipeline::Options::default(),
            ),
            pipeline::Mode::ToGit,
            no_attributes,
        )
    }

    /// The content of the file at `path` as the commit with the full id `commit` has it. The path
    /// is relative to the top of the work tree and uses `/`.
    ///
    /// `None` if the repository doesn't have the commit or the file's content, or if the commit has
    /// no regular file there.
    pub fn file(&self, commit: &str, path: &str) -> Result<Option<Vec<u8>>, GitError> {
        let Some(tree) = self.tree(commit)? else {
            return Ok(None);
        };
        match file_in_tree(&self.repo, tree.id, path) {
            Ok(content) => Ok(content),
            Err(FileError::Missing) => Ok(None),
            Err(FileError::Damaged(error)) => Err(self.read_error(&error)),
        }
    }

    fn commit(&self, id: &str) -> Result<Option<gix::Commit<'_>>, GitError> {
        let Ok(id) = gix::ObjectId::from_hex(id.as_bytes()) else {
            return Ok(None);
        };
        let object = self
            .repo
            .try_find_object(id)
            .map_err(|e| self.read_error(&e))?;
        Ok(object.and_then(|object| object.try_into_commit().ok()))
    }

    fn tree(&self, commit: &str) -> Result<Option<gix::Tree<'_>>, GitError> {
        let Some(commit) = self.commit(commit)? else {
            return Ok(None);
        };
        let id = commit.tree_id().map_err(|e| self.read_error(&e))?;
        let object = self
            .repo
            .try_find_object(id.detach())
            .map_err(|e| self.read_error(&e))?;
        Ok(object.and_then(|object| object.try_into_tree().ok()))
    }

    fn read_error(&self, error: &dyn std::fmt::Display) -> GitError {
        let root = self.root().unwrap_or_else(|| self.repo.git_dir());
        GitError::Read {
            root: root.to_path_buf(),
            reason: shown_in(error, root),
        }
    }
}

/// Where `HEAD` branched off a commit, and what files were there.
#[derive(Debug)]
pub(crate) struct Base {
    /// The best common ancestor of `HEAD` and the named commit, in lowercase hex.
    pub commit: String,
    /// The content of each file there, in the order of the paths. `None` if it had no file of
    /// that path.
    pub sources: Vec<Option<Vec<u8>>>,
}

/// The files at `paths` as they were where `head` branched off the commit that `name` stands for,
/// in the work tree at `root`. `name` is anything `git rev-parse` takes, such as `origin/main`.
///
/// The paths are relative to `root` and use `/`.
pub(crate) fn base(
    root: &Path,
    name: &str,
    head: &str,
    paths: &[String],
) -> Result<Base, GitError> {
    let read = |e: &dyn std::fmt::Display| GitError::Read {
        root: root.to_path_buf(),
        reason: shown_in(e, root),
    };
    let unknown = |e: &dyn std::fmt::Display| GitError::UnknownBase {
        name: name.to_string(),
        reason: shown_in(e, root),
    };
    let repo = gix::open(root).map_err(|e| read(&e))?;
    let named = repo
        .rev_parse_single(name)
        .map_err(|e| unknown(&e))?
        .object()
        .map_err(|e| unknown(&e))?
        .peel_to_commit()
        .map_err(|e| unknown(&e))?;
    let head = gix::ObjectId::from_hex(head.as_bytes()).map_err(|e| read(&e))?;
    let commit = repo
        .merge_base(named.id, head)
        .map_err(|e| read(&e))?
        .ok_or_else(|| GitError::NoMergeBase {
            name: name.to_string(),
        })?
        .detach();
    let tree = repo
        .find_commit(commit)
        .map_err(|e| read(&e))?
        .tree_id()
        .map_err(|e| read(&e))?
        .detach();
    let source = |path: &String| {
        file_in_tree(&repo, tree, path).map_err(|error| match error {
            FileError::Missing => GitError::MissingObject {
                name: name.to_string(),
                commit: commit.to_string(),
                path: path.clone(),
            },
            FileError::Damaged(error) => read(&error),
        })
    };
    let sources = paths.iter().map(source).collect::<Result<_, GitError>>()?;
    Ok(Base {
        commit: commit.to_string(),
        sources,
    })
}

/// Why a file of a tree could not be read.
enum FileError {
    /// The repository doesn't have one of the objects on the way to it.
    Missing,
    /// It has them, but can't read one.
    Damaged(Box<dyn std::error::Error + Send + Sync>),
}

/// The content of the file at `path` below the tree `tree`, or `None` if there is no regular file.
/// The path uses `/`.
fn file_in_tree(
    repo: &gix::Repository,
    tree: gix::ObjectId,
    path: &str,
) -> Result<Option<Vec<u8>>, FileError> {
    let damaged = |e| FileError::Damaged(e);
    let find = |id: gix::ObjectId| {
        let object = repo.try_find_object(id).map_err(|e| damaged(e.into()))?;
        object.ok_or(FileError::Missing)
    };
    let find_tree = |id| find(id)?.try_into_tree().map_err(|e| damaged(e.into()));
    let (directories, file) = path.rsplit_once('/').unwrap_or(("", path));
    let mut tree = find_tree(tree)?;
    for directory in directories.split('/').filter(|name| !name.is_empty()) {
        let entry = tree.find_entry(directory);
        // A submodule is an entry too, but this repository doesn't have what it stands for.
        let Some(entry) = entry.filter(|entry| entry.mode().is_tree()) else {
            return Ok(None);
        };
        let id = entry.object_id();
        tree = find_tree(id)?;
    }
    // Of a symlink, git only knows where it points to.
    let Some(entry) = tree.find_entry(file).filter(|entry| entry.mode().is_blob()) else {
        return Ok(None);
    };
    Ok(Some(find(entry.object_id())?.data.clone()))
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
        reason: shown_in(e, root),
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
        reason: shown_in(&e, root),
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
