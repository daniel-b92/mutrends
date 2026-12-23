//! SQLite cache: the schema and the rebuild from the archive.
//!
//! The database is derived data and can be deleted at any time. [`rebuild`] creates it from the
//! archive alone, the repository only makes the histories more precise. `schema.sql` describes
//! the tables. Its `PRAGMA user_version` is [`DB_VERSION`].
//!
//! # How mutants keep their identity
//!
//! **Which run a run continues (its base).** Only clean runs can be a base. An ephemeral run has
//! one but never is one. Several clean runs of a commit continue each other in the order they
//! were recorded. Else the base is the last clean run of the nearest earlier commit: the first
//! parent, or what leads there from it, before the other parents. Parents come from the
//! repository, or from the commit's clean runs if the repository doesn't have it or can't read it
//! ([`Summary::unreadable`] names those). What an ephemeral run recorded only counts for its own
//! base. If there is no such run, it is the last clean run recorded earlier on the same branch.
//! Runs are processed after their base, and otherwise in the order they were recorded.
//!
//! **Against the base**, mutants are paired file by file (see [`mutrends_ingest::matching`]). A
//! run keeps the files of its base that its report doesn't have. In a file that a partial
//! (`diff`) run reports, the mutants it didn't test are kept too.
//!
//! **Mutants the base doesn't know** are looked up in other clean runs, first in any that had the
//! file with the same source, then in the last run of the same branch for another commit. That
//! finds the mutants of a pull request again after it was squashed or rebased. The base always
//! comes first, so a pull request can't change the history of a mutant that `main` has. It can
//! change which mutant a revert brings back, see the limitations.
//!
//! # Guarantees
//!
//! - The same archive and repository give the same rows.
//! - Every mutant of every report is in `results`, or counted in `skipped_files`.
//! - No run has a mutant twice.
//! - Ephemeral runs don't change which mutants of the clean runs are the same.
//! - A rebuild that fails or is interrupted leaves the old database as it was. The one exception:
//!   if SQLite left files next to it, such as after a crash of a tool that wrote to it, a rebuild
//!   that is stopped while it replaces the database can leave none. Those files would damage the
//!   new one.
//!
//! A run that is damaged or can't be read stops the rebuild: a history with a silent gap would be
//! worse. So do runs whose commits are their own ancestors, according to their parents. A single source file that can't be fingerprinted is skipped.
//!
//! # Known limitations
//!
//! - `results` has every status as reported, including those an incremental run reused. Don't use
//!   it to find regressions or flaky mutants until the two are told apart (task 10 of the
//!   roadmap).
//! - After a merge, squash merge or rebase, new mutants of a pull request start over on `main` if
//!   `main` has a change to their file that the pull request's last run didn't have, or if its
//!   final state has no clean run in the archive. Requiring branches to be up to date before
//!   merging avoids the first. For a merge commit, the runs of its second parent could be matched
//!   too, but only the base is.
//! - After a squash merge, new mutants of a pull request also start over if its last run was a
//!   partial one that didn't test them again, such as one limited to the changes since the
//!   previous push. A run is only found by its source with the mutants of its own report, not with
//!   those it carries along. Partial runs that cover all changes since `main` avoid this.
//! - If the pushes of a pull request have only `main` as a common ancestor (GitHub's merge commits,
//!   rebases), a new mutant starts over if the previous push has no report of its file and the
//!   file's source changed since the last one that has. Only the last run of the branch for another
//!   commit is searched, and it continues `main`, not the earlier pushes. That happens if CI only
//!   tests the packages or files a push changed.
//! - After a rebase, a new mutant can start over if the branch has several versions of its file. In
//!   an older version, an identical mutant that the base already knows can win over it, and then
//!   neither gets the history.
//! - If a revert brings back the exact source of a file, its mutants are those of the last
//!   processed clean run with that source, even if that run is not in the history of the base. So
//!   if a pull request had the same source, but came to it in another way, identical mutants can
//!   get each other's history.
//! - If a branch name is used again, mutants can take over the history of similar ones in the
//!   same file on the old branch.
//! - A run limited to some files or lines but ingested without `--mode diff` counts as full. The
//!   mutants it leaves out in its files lose their history if they come back.
//! - A partial report of changed code doesn't say whether what it leaves out is still there.
//!   [`match_mutants`](mutrends_ingest::fingerprint::match_mutants) pairs as many mutants as it
//!   can, so a new mutant in such a report takes over the history of an identical one of its
//!   function that was not tested. It keeps it: in the next full report, the old mutant starts
//!   over, and after a squash merge the new one starts over too. For the same reason, it takes a
//!   function that a partial report leaves out for one that is gone. ROADMAP.md has how
//!   often that happened on real reports (task 9).
//! - With several versions of a file, the fingerprints come from different sources, and each
//!   version is matched on its own. Identical mutants can then be mixed up, even by a full report.
//! - The known limitations of [`mutrends_ingest::fingerprint`] apply: a renamed file or moved
//!   code loses its history.
//! - Ingesting a run doesn't update the database. Rebuild it again.

mod history;
mod lineage;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use mutrends_archive::{Archive, ArchiveError, Mode, Origin, RunId, RunMetadata};
use mutrends_ingest::git::Commits;
use mutrends_ingest::report::{MutantStatus, Report, ReportError};
use rusqlite::{Connection, Transaction, params};

use crate::history::{History, Placed};
use crate::lineage::{Cycle, Lineage, Node, lineage};

/// The version of the database. Raise it whenever the schema, the matching or the fingerprints
/// change, so that readers can ask for a rebuild.
pub const DB_VERSION: u32 = 1;

// New fingerprints give other mutants: raise `DB_VERSION` along with them.
const _: () = assert!(mutrends_ingest::fingerprint::VERSION == 1);

const SCHEMA: &str = include_str!("schema.sql");

/// Why the database could not be rebuilt. The old one is left as it was.
#[derive(Debug, thiserror::Error)]
pub enum RebuildError {
    #[error("no runs in {}: add one with `mutrends ingest`", dir.display())]
    NoRuns { dir: PathBuf },
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error("{}: {source}", path.display())]
    Report { path: PathBuf, source: ReportError },
    /// The runs whose commits would be their own ancestors.
    #[error(
        "these runs continue each other in a circle, so the parents of their commits are \
         damaged, in the runs or in the repository: {}",
        list(runs)
    )]
    Cycle { runs: Vec<PathBuf> },
    #[error("writing {} failed: {source}", path.display())]
    Database {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error("writing {} failed: {source}", path.display())]
    Io { path: PathBuf, source: io::Error },
    #[error("writing {} failed: its references are inconsistent", path.display())]
    Inconsistent { path: PathBuf },
}

fn list(paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
    paths.join(", ")
}

/// What a rebuild put into the database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub runs: usize,
    pub commits: usize,
    /// How many of the runs are ephemeral.
    pub ephemeral: usize,
    pub mutants: usize,
    pub results: usize,
    /// The files that runs have but the database doesn't, by path.
    pub skipped: Vec<Skipped>,
    /// The commits whose parents were needed but that the repository can't read, by id. The
    /// histories can be less precise there.
    pub unreadable: Vec<Unreadable>,
}

impl Summary {
    /// The results of a mutant that an earlier result has.
    pub fn seen_before(&self) -> usize {
        self.results - self.mutants
    }
}

/// A file that was skipped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Skipped {
    pub path: String,
    /// In how many runs.
    pub runs: usize,
    /// Why, in the first of those runs.
    pub reason: String,
}

/// A commit that the repository has but can't read.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unreadable {
    pub commit: String,
    pub reason: String,
}

/// Creates the database at `db` from the runs in `archive`, replacing the one that is there.
///
/// `commits` is the repository of the runs. Without it, or for commits it doesn't have or can't
/// read, the runs' own records of their parents are used, which skip no commits without a run.
///
/// For the archive of a work tree, it also calls [`Archive::keep_out_of_git`], since the database
/// is usually next to it.
pub fn rebuild(
    archive: &Archive,
    commits: Option<&Commits>,
    db: &Path,
) -> Result<Summary, RebuildError> {
    let ids = archive.runs()?;
    if ids.is_empty() {
        return Err(RebuildError::NoRuns {
            dir: archive.dir().to_path_buf(),
        });
    }
    let runs = ids
        .iter()
        .map(|id| archive.metadata(id))
        .collect::<Result<Vec<_>, _>>()?;
    let nodes: Vec<Node> = runs
        .iter()
        .map(|run| Node {
            commit: &run.commit,
            parents: &run.parents,
            branch: run.branch.as_deref(),
            ephemeral: run.is_ephemeral(),
        })
        .collect();
    // By commit, since the lineage can ask for one twice.
    let mut unreadable = BTreeMap::new();
    let lineage = lineage(&nodes, |commit| {
        commits?.parents(commit).unwrap_or_else(|error| {
            unreadable.insert(commit.to_string(), error.to_string());
            None
        })
    })
    .map_err(|Cycle(runs)| RebuildError::Cycle {
        runs: runs.iter().map(|&run| archive.path(&ids[run])).collect(),
    })?;

    // The new database is written next to the old one and then takes its name, so that nothing
    // ever writes to the old one.
    let dir = match db.parent() {
        Some(dir) if !dir.as_os_str().is_empty() => dir,
        _ => Path::new("."),
    };
    let io = |source| RebuildError::Io {
        path: db.to_path_buf(),
        source,
    };
    let database = |source| RebuildError::Database {
        path: db.to_path_buf(),
        source,
    };
    archive.keep_out_of_git()?;
    fs::create_dir_all(dir).map_err(io)?;
    let temp = temp_file(dir).map_err(io)?;

    let mut connection = Connection::open(temp.path()).map_err(database)?;
    // The file is thrown away if anything fails, and synced once it is complete.
    connection
        .execute_batch("PRAGMA journal_mode = OFF; PRAGMA synchronous = OFF;")
        .map_err(database)?;
    let transaction = connection.transaction().map_err(database)?;
    transaction.execute_batch(SCHEMA).map_err(database)?;
    transaction
        .pragma_update(None, "user_version", DB_VERSION)
        .map_err(database)?;
    let mut writer = Writer::new(&transaction);
    fill(&mut writer, archive, commits, &ids, &runs, &lineage).map_err(|error| match error {
        FillError::Database(source) => database(source),
        FillError::Rebuild(error) => *error,
    })?;
    let summary = Summary {
        unreadable: unreadable
            .into_iter()
            .map(|(commit, reason)| Unreadable { commit, reason })
            .collect(),
        ..writer.into_summary()
    };
    let inconsistent = transaction
        .prepare("PRAGMA foreign_key_check")
        .and_then(|mut check| check.exists([]))
        .map_err(database)?;
    if inconsistent {
        return Err(RebuildError::Inconsistent {
            path: db.to_path_buf(),
        });
    }
    transaction.commit().map_err(database)?;
    connection.close().map_err(|(_, source)| database(source))?;

    temp.as_file().sync_all().map_err(io)?;
    remove_side_files(db).map_err(io)?;
    temp.persist(db).map_err(|e| io(e.error))?;
    // Makes the new name survive a power failure. The database is in place even if this fails.
    #[cfg(unix)]
    let _ = File::open(dir).and_then(|dir| dir.sync_all());
    Ok(summary)
}

/// Removes the files that SQLite left next to the old database, if there are any: it would apply
/// them to the new one. The old database goes first, since it can be damaged without them.
fn remove_side_files(db: &Path) -> io::Result<()> {
    let mut left = Vec::new();
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut path = db.as_os_str().to_owned();
        path.push(suffix);
        let path = PathBuf::from(path);
        if path.try_exists()? {
            left.push(path);
        }
    }
    if left.is_empty() {
        return Ok(());
    }
    for path in std::iter::once(db).chain(left.iter().map(PathBuf::as_path)) {
        match fs::remove_file(path) {
            Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

/// Places every run of the archive in the history and writes it.
fn fill(
    writer: &mut Writer,
    archive: &Archive,
    commits: Option<&Commits>,
    ids: &[RunId],
    runs: &[RunMetadata],
    lineage: &Lineage,
) -> Result<(), FillError> {
    let mut history = History::new(&lineage.base);
    for &i in &lineage.order {
        let base = lineage.base[i];
        // Only one report at a time is in memory.
        let run = archive.read(&ids[i])?;
        let report = Report::from_json(&run.report).map_err(|source| RebuildError::Report {
            path: archive.path(&ids[i]),
            source,
        })?;
        let changes = match (commits, base) {
            // The histories don't need the changes, so a damaged or partial clone that can't
            // compare the commits is like one that doesn't have them.
            (Some(commits), Some(base)) => commits
                .changes(&runs[base].commit, &runs[i].commit)
                .unwrap_or(None),
            _ => None,
        };
        let placed = history.add(i, base, &run.metadata, report, changes.as_ref());
        writer.write(i, &ids[i], base, &run.metadata, placed)?;
    }
    Ok(())
}

enum FillError {
    Database(rusqlite::Error),
    Rebuild(Box<RebuildError>),
}

impl From<rusqlite::Error> for FillError {
    fn from(error: rusqlite::Error) -> Self {
        Self::Database(error)
    }
}

impl From<RebuildError> for FillError {
    fn from(error: RebuildError) -> Self {
        Self::Rebuild(Box::new(error))
    }
}

impl From<ArchiveError> for FillError {
    fn from(error: ArchiveError) -> Self {
        RebuildError::from(error).into()
    }
}

/// Writes the runs, and counts what it writes.
struct Writer<'a> {
    transaction: &'a Transaction<'a>,
    commits: HashMap<String, i64>,
    files: HashMap<String, i64>,
    summary: Summary,
    /// The runs that skipped each path, and why the first did.
    skipped: BTreeMap<String, (BTreeSet<usize>, String)>,
}

impl<'a> Writer<'a> {
    fn new(transaction: &'a Transaction<'a>) -> Self {
        Self {
            transaction,
            commits: HashMap::new(),
            files: HashMap::new(),
            summary: Summary::default(),
            skipped: BTreeMap::new(),
        }
    }

    /// Writes the run at position `run` of the archive, which continues `base`.
    fn write(
        &mut self,
        run: usize,
        id: &RunId,
        base: Option<usize>,
        metadata: &RunMetadata,
        placed: Placed,
    ) -> rusqlite::Result<()> {
        let commit = self.commit(metadata)?;
        let run_id = row(run);
        self.summary.runs += 1;
        self.summary.ephemeral += usize::from(metadata.is_ephemeral());
        self.transaction
            .prepare_cached(
                "INSERT INTO runs (id, archive_id, commit_id, base_run_id, recorded_at_ms,
                   started_at_ms, duration_ms, branch, ephemeral, engine, engine_version, mode,
                   origin, run_dir)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
            )?
            .execute(params![
                run_id,
                id.as_str(),
                commit,
                base.map(row),
                milliseconds(metadata.recorded_at_ms),
                metadata.started_at_ms.map(milliseconds),
                metadata.duration_ms.map(milliseconds),
                metadata.branch,
                metadata.is_ephemeral(),
                metadata.engine.name,
                metadata.engine.version,
                match metadata.mode {
                    Mode::Full => "full",
                    Mode::Diff => "diff",
                    Mode::Incremental => "incremental",
                },
                match metadata.origin {
                    Origin::Ci => "ci",
                    Origin::Local => "local",
                },
                metadata.run_dir,
            ])?;

        let mut insert = self.transaction.prepare_cached(
            "INSERT INTO mutants (id, first_run_id, fingerprint, mutator, replacement,
               description)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        )?;
        for mutant in placed.new_mutants {
            insert.execute(params![
                row(self.summary.mutants),
                run_id,
                mutant.fingerprint.as_bytes(),
                mutant.mutator,
                mutant.replacement,
                mutant.description,
            ])?;
            self.summary.mutants += 1;
        }

        let mut insert = self.transaction.prepare_cached(
            "INSERT INTO results (run_id, mutant_id, file_id, status, start_line, start_column,
               end_line, end_column)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        )?;
        for file in placed.files {
            let file_id = self.file(file.path)?;
            for result in file.results {
                let location = result.location;
                insert.execute(params![
                    run_id,
                    row(result.mutant),
                    file_id,
                    status_name(result.status),
                    location.start.line.get(),
                    location.start.column.get(),
                    location.end.line.get(),
                    location.end.column.get(),
                ])?;
                self.summary.results += 1;
            }
        }

        let mut insert = self.transaction.prepare_cached(
            "INSERT INTO skipped_files (run_id, path, mutants, reason) VALUES (?1, ?2, ?3, ?4)",
        )?;
        for file in placed.skipped {
            insert.execute(params![
                run_id,
                file.path,
                i64::try_from(file.mutants).unwrap_or(i64::MAX),
                file.reason,
            ])?;
            self.skipped
                .entry(file.path)
                .or_insert_with(|| (BTreeSet::new(), file.reason))
                .0
                .insert(run);
        }
        Ok(())
    }

    /// The row of the run's commit, which is added with its parents if it is new.
    fn commit(&mut self, metadata: &RunMetadata) -> rusqlite::Result<i64> {
        if let Some(&id) = self.commits.get(&metadata.commit) {
            return Ok(id);
        }
        let id = row(self.commits.len());
        self.transaction
            .prepare_cached("INSERT INTO commits (id, sha) VALUES (?1, ?2)")?
            .execute(params![id, metadata.commit])?;
        let mut insert = self.transaction.prepare_cached(
            "INSERT INTO commit_parents (commit_id, position, parent_sha) VALUES (?1, ?2, ?3)",
        )?;
        for (position, parent) in metadata.parents.iter().enumerate() {
            insert.execute(params![id, row(position), parent])?;
        }
        self.commits.insert(metadata.commit.clone(), id);
        Ok(id)
    }

    /// The row of the file at `path`, which is added if it is new.
    fn file(&mut self, path: String) -> rusqlite::Result<i64> {
        if let Some(&id) = self.files.get(&path) {
            return Ok(id);
        }
        let id = row(self.files.len());
        self.transaction
            .prepare_cached("INSERT INTO files (id, path) VALUES (?1, ?2)")?
            .execute(params![id, path])?;
        self.files.insert(path, id);
        Ok(id)
    }

    fn into_summary(self) -> Summary {
        Summary {
            commits: self.commits.len(),
            skipped: self
                .skipped
                .into_iter()
                .map(|(path, (runs, reason))| Skipped {
                    path,
                    runs: runs.len(),
                    reason,
                })
                .collect(),
            ..self.summary
        }
    }
}

/// The row id of the item at `position`: they start at 1.
fn row(position: usize) -> i64 {
    i64::try_from(position + 1).expect("fewer than 2^63 rows")
}

fn milliseconds(time: u64) -> i64 {
    i64::try_from(time).unwrap_or(i64::MAX)
}

/// The status as the report names it.
fn status_name(status: MutantStatus) -> &'static str {
    match status {
        MutantStatus::Killed => "Killed",
        MutantStatus::Survived => "Survived",
        MutantStatus::NoCoverage => "NoCoverage",
        MutantStatus::CompileError => "CompileError",
        MutantStatus::RuntimeError => "RuntimeError",
        MutantStatus::Timeout => "Timeout",
        MutantStatus::Ignored => "Ignored",
        MutantStatus::Pending => "Pending",
    }
}

/// A temporary file in `dir`, removed on drop.
fn temp_file(dir: &Path) -> io::Result<tempfile::NamedTempFile> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".tmp-");
    // Like any new file, limited by the umask. Temporary files are private by default.
    #[cfg(unix)]
    builder.permissions(std::os::unix::fs::PermissionsExt::from_mode(0o666));
    builder.tempfile_in(dir)
}
