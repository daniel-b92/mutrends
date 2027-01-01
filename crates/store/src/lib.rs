//! SQLite cache: the schema and the rebuild from the archive.
//!
//! The database is derived data and can be deleted at any time. [`rebuild`] creates it from the
//! archive alone, the repository only makes the histories more precise and shows which code is
//! gone. `schema.sql` describes the tables. Its `PRAGMA user_version` is [`DB_VERSION`].
//!
//! # How mutants keep their identity
//!
//! **The history** consists of the full and incremental runs of clean commits on the main branch.
//! The other runs (of pull requests and other branches, `diff` runs, ephemeral ones) are compared
//! with it, and nothing continues from them. Like that, which mutant is which on `main` only
//! depends on the runs of `main`.
//!
//! **Which run a run is compared with (its base).** The base is always a run in the history. For
//! a commit with several of them, each continues the one recorded before it, and the runs outside
//! the history use the last one. Else it is the last run in the history of the nearest earlier
//! commit that has one: the first parent, or what leads there from it, before the other parents.
//! Parents come from the repository, or from the commit's runs in the history if the repository
//! doesn't have it or can't read it ([`Summary::unreadable`] names those). What another run
//! recorded only counts for its own base. If no earlier commit has such a run, it is the last run
//! in the history that was recorded earlier and doesn't continue this one itself. Runs are
//! processed after their base, and otherwise in the order they were recorded.
//!
//! **Against the base**, mutants are paired file by file: a mutant on an unchanged line keeps its
//! history, and one on a changed line is another mutant (see [`mutrends_ingest::matching`]). So it
//! is for a file that git takes for renamed between the two commits, and for a block of lines that
//! moved from one file to another. A run keeps the files of its base that its report doesn't have,
//! without the mutants that it has at another path: a mutant is at one path at a time.
//!
//! **Mutants the base doesn't know** are looked up in the last run in the history that had the file
//! with the same source, apart from those that the base has at another path. That finds them again
//! after a revert, also those on changed lines. The rest are new.
//!
//! # Current state
//!
//! `current_state` says what holds now for each mutant of the main branch: its status, and the run,
//! and so the commit, that tested it last. A `diff` run only has some of the mutants and an
//! incremental one repeats old results, so neither the last run nor the last result says that.
//!
//! **The tip** is one of the runs in the history that no other run in the history continues. Those
//! whose commit is an ancestor of the commit of another one are left out, such as one that the first
//! parent of a merge leads past. Of the rest, it is the one recorded last. A run doesn't count as
//! continuing its base if that is only the last run recorded before it, since no earlier commit with
//! a run is known: the base could be of a later commit. **The chain** is the tip, its base, the base
//! of that and so on.
//!
//! **The head** is the newest commit that the state covers: that of the tip, or of a `diff` run
//! that counts (see below) and comes after the runs of the tip's commit. Of those, one whose commit
//! is an ancestor of that of another one is left out, and of the rest, it is the one recorded last,
//! as for the tip.
//!
//! **Which mutants:** those the history has after the tip, which includes those of the files that
//! later runs of the chain left out, except the **retired** ones: git shows that their code is gone
//! or changed at the head. For each file, the commit of the run that reported it last is compared
//! with the head. If that leads several files of an engine to the same path, as when the matching
//! missed a rename, only the mutants of the one that was reported last stay, and the others are all
//! retired. For that one:
//!
//! | Git shows | Mutants of the file |
//! |---|---|
//! | the same commit, or that the file didn't change | stay |
//! | that the file is deleted, or a submodule replaced it | are all retired |
//! | that the file is renamed | as for one that changed, compared with the file at the new path |
//! | that it changed, and at the reporting commit it has the report's source | those on lines that changed or are no longer together are retired |
//! | that it changed, but it had other content than the report's source, as with Git LFS | stay, unchecked |
//! | no answer: the repository doesn't have or can't read a commit or the file, or it is a symlink there | stay, unchecked |
//!
//! [`Summary::unchecked`] names the unchecked files. A line is changed as in the matching (see
//! [`mutrends_ingest::matching`]), and a byte order mark is no change either. Only the two commits
//! are compared, so a line that changed and changed back is unchanged. Retiring only changes
//! `current_state`, not the history, so a revert brings a retired mutant back. Without a
//! repository, none is retired.
//!
//! The row of a mutant points to the result of the run that reported it last
//! (`reported_run_id`). So it has the path and location of then, also if the file was renamed
//! since.
//!
//! **Which runs count:** those of the chain, and the `diff` runs of clean commits on the main branch
//! whose base is in the chain. A `diff` run doesn't count if its base is only the last run recorded
//! before it, since no earlier commit with a run is known: it could be of an older commit than that
//! one. Pull requests, other branches and ephemeral runs never count.
//!
//! **Which result wins:** of the results of the runs that count, that of the highest rank, and of
//! those the one of the latest run.
//!
//! | Rank | Results | Sets when it was tested |
//! |---|---|---|
//! | observed | all that are not below, also `NoCoverage`, `CompileError` and `Ignored` | yes |
//! | reused | those marked as `reused` | no |
//! | untested | `Pending`, also what Stryker.NET's `--since` left out | no |
//!
//! So an observed result wins over any later reused one. Without an observed one, the status is
//! known and `tested_run_id` is `NULL`. `Ignored` in a `diff` run never counts, since it may only
//! mean that the mutant is outside the diff. Stryker.NET reports those of its `--since` like that,
//! but with a reason, so they are `Pending` here in any run.
//!
//! **Which run is later** doesn't depend on the order of processing, since a `diff` run can be
//! ingested late. A run counts at the place of its commit in the chain, where each run comes after
//! its base. The one exception: if the base is only the last run recorded before it, it can be of a
//! later commit, such as a merge of this one. So a run always comes before the runs of the chain
//! whose commits contain its own, as far as the parents are known. A `diff` run counts at the place
//! of the latest commit of the chain that is its own or an ancestor of it: after all runs of that
//! commit if its own is another one. After a merge, that commit can be a later one than its base,
//! whichever parent leads to it. Runs at the same place count in the order they were recorded.
//!
//! # Guarantees
//!
//! - The same archive, repository and main branch give the same rows.
//! - A result that the engine took over from an earlier run is marked as `reused`, as far as
//!   [`mutrends_ingest::scope`] can tell.
//! - Every mutant of every report is in `results`, or counted in `skipped_files`.
//! - No run has a mutant twice, and after no run does the history have one at two paths.
//! - Every mutant that the history has after the tip is in `current_state` once, unless it is
//!   retired, and no other.
//! - A mutant is only retired if git shows that its file is deleted, or that its lines changed or are
//!   no longer together, between the commit that reported it last and the head, or that a file that
//!   was reported later is at the same path at the head.
//! - The mutants of a renamed file are in `current_state` at one path only, as far as git can tell
//!   where the file is at the head.
//! - `tested_run_id` never names a run that reused the result.
//! - The tip is never of a commit that is an ancestor of that of another run in the history that
//!   nothing continues in that sense, as far as the parents are known.
//! - Pull requests, runs of other branches, ephemeral runs and `diff` runs that don't count change
//!   nothing in `current_state`, apart from the row ids.
//! - Runs outside the history don't change which mutants of the history are the same.
//! - Between a run and its base, a mutant on an unchanged line keeps its history, under the
//!   conditions that [`mutrends_ingest::matching`] lists.
//! - A rebuild that fails or is interrupted leaves the old database as it was. The one exception:
//!   if SQLite left files next to it, such as after a crash of a tool that wrote to it, they are
//!   moved away together with it, since they would damage the new one. If the rebuild then fails and
//!   can't move the old database back, it is in a directory `.tmp-rebuild-*` next to where it was, with
//!   those files, and the error names the directory and any file that is not in it. It is also
//!   there if the rebuild is killed at that moment, but then nothing names it, and some of those
//!   files can still be where they were. The next rebuild deletes them there, so move them to the
//!   old database first to keep it.
//! - The temporary file of a rebuild that was killed is deleted by the first rebuild that starts to
//!   write a day or more later, if the system lets it. Until then, it could be one that is still
//!   being written.
//!
//! A run that is damaged or can't be read stops the rebuild: a history with a silent gap would be
//! worse. So do runs whose commits are their own ancestors, according to their parents. A single
//! source file that can't be fingerprinted is skipped.
//!
//! # Known limitations
//!
//! - On Windows, a rebuild fails while another program has the database open, such as a SQLite
//!   browser: Windows doesn't let it be replaced. The old database is left as it was.
//! - If SQLite left files next to the old database, a power failure while it is replaced can leave
//!   no database, where a directory can't be synced (on Windows and some network file systems) or
//!   the file system has no journal. Another rebuild creates it.
//!
//! What the history covers:
//!
//! - The history of a mutant that a pull request adds starts when `main` has it. Until then, each
//!   run of the pull request has it as another new mutant, and nothing connects those with each
//!   other or with the one on `main`.
//! - The history needs runs on the main branch, with its name recorded, and the name has to be
//!   given if it isn't `main`. A run without a branch, such as one on a detached `HEAD`, is not
//!   part of it. Without any run in the history, every result is a new mutant
//!   ([`Summary::in_history`]).
//! - Only the name of the branch says whether a run is on the main branch. CI runs of a pull
//!   request are recorded for its source branch, so those of one from `main` into another branch,
//!   such as `release`, count as runs on `main`, also if they tested the merge of the two. Mutants
//!   on `main` can then get their history from code that only the other branch has. Ingest such
//!   runs with another `--branch`.
//! - A merge continues its first parent, however far back that one's last run is. If a local commit
//!   is merged with a newer `main` (`git pull`) and pushed, or a pull request merges `main`, the
//!   first parent leads past the newer runs of `main`. A mutant that those added counts as new,
//!   although its line didn't change, unless a run in the history had the file with the same
//!   source.
//! - A run on `main` that is limited to some files or lines but ingested without `--mode diff`
//!   counts as full. The mutants it leaves out in its files lose their history if they come back.
//! - `results` has every status as reported, including reused ones, which can be out of date. Only
//!   those that aren't `reused` say something about their run. The one status that differs from the
//!   report is `Pending` for what Stryker.NET's `--since` left out. The limitations of
//!   [`mutrends_ingest::scope`] apply.
//! - Ingesting a run doesn't update the database. Rebuild it again.
//!
//! The current state:
//!
//! - A file that a full or incremental run reports but the rebuild skips (`skipped_files`) counts as
//!   left out of the report. Its mutants and their statuses stay those of the earlier runs, apart
//!   from the retired ones, until such a run has the file again and it isn't skipped.
//! - Between a `diff` run that changes lines and the next full or incremental run, the old mutants
//!   are retired and the new ones are not there yet. So are those that moved to another file, unless
//!   the whole file was renamed: the history has them as the same ones, but the state doesn't follow
//!   them there.
//! - If git can't compare the contents, as in a partial clone, it can't say that a file is renamed.
//!   The mutants of the old path are then retired. [`Summary::maybe_renamed`] names those that
//!   were deleted after the tip.
//! - The line diff can take one of two identical lines for the other, as in the matching, so the
//!   mutant of the deleted one can stay, and that of the other one be retired.
//! - A mutant whose line stays but whose node type changes, because of new code before it, stays
//!   until a full or incremental run reports its file.
//! - If the engine stops mutating a file that still exists, e.g. with other `mutate` patterns, its
//!   mutants stay as long as their lines do: git can't show that.
//! - If a file only starts to use a git filter such as Git LFS after its last report, its mutants
//!   are retired.
//! - If the main branch drops a commit (a force push) after a `diff` run of it, that commit can stay
//!   the head until a later run of a commit that it doesn't contain. If the branch is back at an
//!   earlier commit, another run of that one doesn't end it as long as the repository has the
//!   dropped commit: it looks like an old commit that ran again. The mutants on the lines that the
//!   dropped commit changed are then missing, even if the last run reported them.
//! - A `diff` run that tested the merge of a pull request from `main` into another branch, and counts
//!   as a run on `main` (see above), can become the head, since the merge contains the newest commit
//!   of `main`. The mutants on lines that the other branch changed are then retired, although `main`
//!   still has them, until a run of a newer commit on `main`. Another run of the same commit doesn't
//!   end it as long as the repository has the merge. Ingest the runs of such pull requests with
//!   another `--branch`.
//! - If the repository doesn't have the commit of a `diff` run, nothing may say that it is newer
//!   than the tip. Then what it changed can stay, without the file being unchecked. Nor may anything
//!   say that it is newer than another `diff` run. If that one is recorded later, such as by a late
//!   ingest, it becomes the head although its commit is older. What the newer commit changed can then
//!   stay, and mutants whose code only the newer one still has are retired, until a later run.
//! - Mutants that only a `diff` run has are missing until the next full or incremental run. If that
//!   one is of a later commit and reuses their result, `tested_run_id` is `NULL`.
//! - Runs in the history that the tip doesn't lead back to don't count, nor do the `diff` runs that
//!   are compared with them. Such are the runs that the first parent of a merge leads past.
//! - If the repository doesn't have the commits between two runs, such as in a shallow clone, an old
//!   commit that a merge led past can still become the tip when it runs again, until the next run on
//!   the main branch. `diff` runs can then stop counting, until the next full or incremental run.
//!   One of a merge can also count as older than a run whose commit it contains.
//!   If later runs continue the old commit, its results still count as later than those of the merge.
//! - If the main branch drops a commit (a force push) and a full or incremental run of it is
//!   recorded after those of the new commits, that run is the tip: nothing says which of the two the
//!   branch still has. The state is then that of the dropped commit, until the next full or
//!   incremental run on the main branch.
//! - A full or incremental run that tested the merge of a pull request from `main` into another
//!   branch, and counts as a run on `main` (see above), can become the tip, since the merge contains
//!   the newest commit of `main`. The state is then that of the merge, until a full or incremental
//!   run of a newer commit on `main`. Another run of the same commit doesn't end it. Ingest the runs
//!   of such pull requests with another `--branch`.
//! - A `diff` run of a merge whose first parent leads past newer runs of `main` (`git pull`) is
//!   compared with an older run. The mutants that the newer runs added count as new in it, so the
//!   state misses its results for them: they keep the older status, also if later runs reuse the
//!   new one.
//! - `diff` runs at the same place count in the order they were recorded, also if one is of an older
//!   commit. One of a commit that the main branch dropped still counts if its base is in the chain.
//! - A mutant that a `diff` run really ignores keeps its old status until the next full or
//!   incremental run that has a fresh result for it.
//! - What [`mutrends_ingest::scope`] takes for fresh by mistake counts as observed, such as a reused
//!   `NoCoverage` of StrykerJS.
//! - What it takes for reused by mistake counts as reused, such as all fresh `Killed` and `Survived`
//!   results of a StrykerJS test runner that leaves out the `duration`. The older observed status
//!   then stays until a run whose result counts as observed. So it does if a run that isn't stored or
//!   doesn't count tested the mutant, and later ones reuse its result.
//!
//! Which mutant is which:
//!
//! - The limitations of [`mutrends_ingest::matching`] apply. Any change to a line loses the history
//!   of its mutants, also reformatting it. A line that a deleted function and a new one have in common
//!   passes its history on, and code that moves to another file only keeps it with a renamed file or
//!   in a clear enough block.
//! - A rename counts if git sees it between the commits of a run and its base. So the mutants of a
//!   file count as new if it was renamed before the base's commit, after its last report: the base
//!   can be a run of another engine or run directory, such as another package of the same commit.
//! - A rename or a moved block between commits that the repository doesn't have isn't seen. The
//!   mutants of the new path are then new, and those of the old one can stay beside them. At least
//!   one of the two files is unchecked. In a partial clone, a rename isn't seen either, but a moved
//!   block is. [`Summary::uncompared`] counts the runs in the history where one of these can be so.
//! - If a file is renamed, then deleted, and later restored at its first path, its mutants count as
//!   new: the history still has them at the other path. The same goes for code that moves to another
//!   file and is then deleted there, if that leaves the file without mutants.
//! - In a `diff` run, a mutant that isn't on an unchanged line is never taken for one that the base
//!   has. If a revert moves a line back to where it was, its mutant can count as new there, although
//!   a full run would find it by the source. The current state then misses its result: the mutant
//!   keeps the older status, also if later runs reuse the new one.
//! - Nor is a mutant found by its source that the base has at another path. So if code moves back to
//!   a file in a `diff` run whose report leaves out the file it comes from, it counts as new in that
//!   run.
//! - If a revert brings back the exact source of a file, the mutants that the base doesn't have are
//!   those of the last processed run in the history with that source. If the file had it more than
//!   once, identical mutants can get each other's history. Matches with the base come first, so if
//!   the base has only some of several identical mutants, one can get the history of another, which
//!   then counts as new. For the same reason, a mutant that counted as new when its code moved to
//!   another file, such as in a block that was too small, keeps that newer history if the block is
//!   found when the move is reverted.

mod current;
mod history;
mod lineage;
mod retire;

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::time::Duration;

use mutrends_archive::{Archive, ArchiveError, Mode, Origin, RunId, RunMetadata, shown, shown_in};
use mutrends_ingest::git::{Changes, Commits};
use mutrends_ingest::matching::Mutants;
use mutrends_ingest::report::{MutantStatus, Report, ReportError};
use rusqlite::{Connection, Transaction, params};
use tempfile::NamedTempFile;

use crate::current::{Observations, Timeline};
use crate::history::{History, Placed};
use crate::lineage::{Cycle, Lineage, Node, lineage};
use crate::retire::Retirement;

/// The version of the database. Raise it whenever the same archive gives another one, so
/// that readers can ask for a rebuild: if the schema, the matching, the fingerprints, the choice of
/// the bases, the rules of the current state or those for reused results
/// ([`mutrends_ingest::scope`]) change, if a report is read in another way, or if a language is
/// added, whose files were skipped before.
pub const DB_VERSION: u32 = 8;

// New fingerprints give other mutants: raise `DB_VERSION` along with them.
const _: () = assert!(mutrends_ingest::fingerprint::VERSION == 1);

const SCHEMA: &str = include_str!("schema.sql");

/// Why the database could not be rebuilt. The old one is left as it was, except if the error says
/// that it could not be moved back (see the guarantees in the module docs).
#[derive(Debug, thiserror::Error)]
pub enum RebuildError {
    #[error("no runs in {}: add one with `mutrends ingest`", shown(dir))]
    NoRuns { dir: PathBuf },
    #[error(transparent)]
    Archive(#[from] ArchiveError),
    #[error("{}: {source}", shown(path))]
    Report { path: PathBuf, source: ReportError },
    /// The runs whose commits would be their own ancestors.
    #[error(
        "these runs continue each other in a circle, so the parents of their commits are \
         damaged, in the runs or in the repository: {}",
        list(runs)
    )]
    Cycle { runs: Vec<PathBuf> },
    // SQLite names the temporary file, which is in the same directory.
    #[error(
        "writing {} failed: {}",
        shown(path),
        shown_in(source, path.parent().unwrap_or(path))
    )]
    Database {
        path: PathBuf,
        source: rusqlite::Error,
    },
    #[error("writing {} failed: {source}", shown(path))]
    Io { path: PathBuf, source: io::Error },
    #[error("writing {} failed: its references are inconsistent", shown(path))]
    Inconsistent { path: PathBuf },
}

fn list(paths: &[PathBuf]) -> String {
    let paths: Vec<_> = paths.iter().map(|p| shown(p)).collect();
    paths.join(", ")
}

/// What a rebuild put into the database.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Summary {
    pub runs: usize,
    pub commits: usize,
    /// How many of the runs are the history. If there are none, nothing connects the runs.
    pub in_history: usize,
    /// How many of the runs are ephemeral.
    pub ephemeral: usize,
    pub mutants: usize,
    pub results: usize,
    /// How many of the results were reused.
    pub reused: usize,
    /// How many mutants of the current state have each status, see the module docs.
    pub current: BTreeMap<MutantStatus, usize>,
    /// How many of those were tested by none of the runs that count, see the module docs. A run that
    /// doesn't count, such as one of a pull request, may have tested them.
    pub never_tested: usize,
    /// How many runs in the history could not be compared with the run they continue, since the
    /// repository doesn't have one of the two commits or the contents of the files, or can't read
    /// them. Mutants of renamed files and moved code may have lost their history there. 0 without a
    /// repository.
    pub uncompared: usize,
    /// The files whose mutants are retired since git shows that they were deleted after the tip,
    /// although it can't tell whether they were renamed, by path. See [`Changes::maybe_renamed`].
    /// [`Summary::uncompared`] counts the runs up to the tip that such a file can be missing from.
    pub maybe_renamed: Vec<String>,
    /// The files of the current state that could not be compared with the head, by path, see the
    /// module docs. Their mutants stay, even if their code is gone. Empty without a repository.
    pub unchecked: Vec<Unchecked>,
    /// The files that runs have but the database doesn't, by path.
    pub skipped: Vec<Skipped>,
    /// The commits whose parents were needed but that the repository can't read, by id. The
    /// histories and the current state can be less precise there.
    pub unreadable: Vec<Unreadable>,
    /// The directory with what is left of the old database, if it could not be deleted.
    pub leftover: Option<PathBuf>,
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

/// A file of which git can't tell whether its code is still there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unchecked {
    pub path: String,
    /// Why, for the first engine that has it.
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
/// `main` is the branch whose full and incremental runs are the history, see the module docs.
///
/// `commits` is the repository of the runs. Without it, or for commits it doesn't have or can't
/// read, the runs' own records of their parents are used, which skip no commits without a run, and
/// no mutant is retired for what changed there.
///
/// For the archive of a work tree, it also calls [`Archive::keep_out_of_git`], since the database
/// is usually next to it.
pub fn rebuild(
    archive: &Archive,
    commits: Option<&Commits>,
    main: &str,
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
            in_history: in_history(run, main),
            main_diff: is_main_diff(run, main),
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
    delete_stale(dir);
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
    fill(&mut writer, archive, commits, main, &ids, &runs, &lineage).map_err(
        |error| match error {
            FillError::Database(source) => database(source),
            FillError::Rebuild(error) => *error,
        },
    )?;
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
    let leftover = replace(db, dir, temp).map_err(io)?;
    Ok(Summary {
        leftover,
        ..summary
    })
}

/// Whether this is a `diff` run of a clean commit on the main branch.
fn is_main_diff(run: &RunMetadata, main: &str) -> bool {
    run.mode == Mode::Diff && !run.is_ephemeral() && run.branch.as_deref() == Some(main)
}

/// Whether later runs continue this one. The others are only compared with the history.
fn in_history(run: &RunMetadata, main: &str) -> bool {
    let has_all_mutants = match run.mode {
        Mode::Full | Mode::Incremental => true,
        Mode::Diff => false,
    };
    has_all_mutants && !run.is_ephemeral() && run.branch.as_deref() == Some(main)
}

/// Gives the database in `temp` the name `db`, which is in `dir`. If that fails, the old database is
/// still there, or the error says where it is.
///
/// Returns the directory with the old database if it was replaced but could not be deleted.
fn replace(db: &Path, dir: &Path, temp: NamedTempFile) -> io::Result<Option<PathBuf>> {
    let side_files = side_files(db)?;
    if side_files.is_empty() {
        temp.persist(db).map_err(|e| e.error)?;
        sync_dir(dir);
        return Ok(None);
    }
    // SQLite would apply the side files to the new database. They are only deleted once that is in
    // place, together with `aside`.
    let aside = temp.path().with_extension("old");
    fs::create_dir(&aside)?;
    let mut moved = Vec::new();
    let try_replace = || {
        // The old database goes first and comes back last, since it can be damaged without them.
        for from in std::iter::once(db).chain(side_files.iter().map(PathBuf::as_path)) {
            let Some(name) = from.file_name() else {
                continue;
            };
            let to = aside.join(name);
            match fs::rename(from, &to) {
                Ok(()) => moved.push((from, to)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        temp.persist(db).map(drop).map_err(|e| e.error)
    };
    let Err(error) = try_replace() else {
        // Before the old database is deleted, so that a power failure leaves one of the two.
        sync_dir(dir);
        return Ok(fs::remove_dir_all(&aside).is_err().then_some(aside));
    };
    if let Err(NotMovedBack { source, apart }) = move_back(&moved, |from, to| fs::rename(from, to))
    {
        let mut message = format!(
            "{error}. The old database could not be moved back ({source}), it is in {}",
            shown(&aside)
        );
        if !apart.is_empty() {
            message += &format!(
                ". These files belong to it, but could not be moved there: {}. Move them there \
                 before the next rebuild, which deletes them",
                list(&apart)
            );
        }
        return Err(io::Error::new(error.kind(), message));
    }
    // Empty again.
    let _ = fs::remove_dir(&aside);
    Err(error)
}

/// Why the old database is not back at its place.
#[derive(Debug)]
struct NotMovedBack {
    source: io::Error,
    /// Its side files that are back, since they could not be moved away again.
    apart: Vec<PathBuf>,
}

/// Undoes the moves in `moved`, given as from and to, the last one first. If one can't be undone,
/// those already undone are made again: the old database can be damaged without its side files, so
/// they stay together. `rename` is [`fs::rename`], except in tests.
fn move_back(
    moved: &[(&Path, PathBuf)],
    mut rename: impl FnMut(&Path, &Path) -> io::Result<()>,
) -> Result<(), NotMovedBack> {
    for (i, (from, to)) in moved.iter().enumerate().rev() {
        if let Err(source) = rename(to, from) {
            let mut apart = Vec::new();
            for (from, to) in &moved[i + 1..] {
                if rename(from, to).is_err() {
                    apart.push(from.to_path_buf());
                }
            }
            return Err(NotMovedBack { source, apart });
        }
    }
    Ok(())
}

/// The files that SQLite left next to the database, if there are any.
fn side_files(db: &Path) -> io::Result<Vec<PathBuf>> {
    let mut left = Vec::new();
    for suffix in ["-journal", "-wal", "-shm"] {
        let mut path = db.as_os_str().to_owned();
        path.push(suffix);
        let path = PathBuf::from(path);
        if path.try_exists()? {
            left.push(path);
        }
    }
    Ok(left)
}

/// Places every run of the archive in the history and writes it, and then the current state.
fn fill(
    writer: &mut Writer,
    archive: &Archive,
    commits: Option<&Commits>,
    main: &str,
    ids: &[RunId],
    runs: &[RunMetadata],
    lineage: &Lineage,
) -> Result<(), FillError> {
    let nodes: Vec<current::Node> = runs
        .iter()
        .map(|run| current::Node {
            commit: &run.commit,
            main_diff: is_main_diff(run, main),
        })
        .collect();
    let mut history = History::new(&lineage.base, lineage.tip);
    let mut observations = Observations::new(Timeline::new(&nodes, lineage));
    for &i in &lineage.order {
        let base = lineage.base[i];
        // Only one report at a time is in memory.
        let run = archive.read(&ids[i])?;
        let report = Report::from_json(&run.report).map_err(|source| RebuildError::Report {
            path: archive.path(&ids[i]),
            source,
        })?;
        let in_history = in_history(&run.metadata, main);
        let changes = match (commits, base) {
            // Also if the repository doesn't have the commit.
            (Some(_), Some(base)) if runs[base].commit == runs[i].commit => {
                Some(Changes::default())
            }
            // Without the changes, only renamed files and moved code lose their history. So a
            // damaged clone that can't compare the commits is like one that doesn't have them.
            (Some(commits), Some(base)) => {
                let changes = commits
                    .changes(&runs[base].commit, &runs[i].commit)
                    .unwrap_or(None);
                let compared = changes.as_ref().is_some_and(|c| c.maybe_renamed.is_empty());
                if !compared && in_history {
                    writer.summary.uncompared += 1;
                }
                changes
            }
            _ => None,
        };
        let placed = history.add(i, in_history, base, &run.metadata, report, changes.as_ref());
        observations.add(i, &placed);
        writer.write(i, &ids[i], in_history, base, &run.metadata, placed)?;
    }
    if let (Some(tip), Some(head)) = (lineage.tip, lineage.head) {
        let mut retirement = Retirement::new(commits, &runs[head].commit);
        let mut unchecked = BTreeMap::new();
        let mut maybe_renamed = BTreeSet::new();
        // If a rename was missed, the history has the file at both paths. So of the files that are at
        // the same path at the head, only the one that was reported last is still there.
        let mut place = vec![0; runs.len()];
        for (i, &run) in lineage.order.iter().enumerate() {
            place[run] = i;
        }
        let mut last: HashMap<(&str, String), (usize, bool, &str)> = HashMap::new();
        for (engine, path, file) in history.files_after(tip) {
            let reported = &runs[file.run].commit;
            if let Some(now) = retirement.path_at_head(path, reported) {
                let candidate = (place[file.run], now == path, path);
                let last = last.entry((engine, now)).or_insert(candidate);
                *last = candidate.max(*last);
            } else if !file.mutants.is_empty() && retirement.may_be_renamed(path, &runs[tip].commit)
            {
                // If it was gone at the tip already, that is counted in `uncompared`.
                maybe_renamed.insert(path.to_string());
            }
        }
        let current: HashSet<(&str, &str)> = last
            .into_iter()
            .map(|((engine, _), (.., path))| (engine, path))
            .collect();
        for (engine, path, file) in history.files_after(tip) {
            // Nothing of it is in the state, so it must not count as unchecked.
            if file.mutants.is_empty() || !current.contains(&(engine, path)) {
                continue;
            }
            let mutants = Mutants {
                source: &file.source,
                fingerprints: &file.fingerprints,
            };
            let reported = &runs[file.run].commit;
            let stays = retirement
                .stays(path, reported, &mutants)
                .unwrap_or_else(|reason| {
                    unchecked.entry(path.to_string()).or_insert(reason);
                    vec![true; file.mutants.len()]
                });
            let left = file.mutants.iter().zip(stays);
            let left = left.filter_map(|(&mutant, stays)| stays.then_some(mutant));
            writer.write_current(left, file.run, &observations)?;
        }
        writer.summary.maybe_renamed = maybe_renamed.into_iter().collect();
        writer.summary.unchecked = unchecked
            .into_iter()
            .map(|(path, reason)| Unchecked { path, reason })
            .collect();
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
        in_history: bool,
        base: Option<usize>,
        metadata: &RunMetadata,
        placed: Placed,
    ) -> rusqlite::Result<()> {
        let commit = self.commit(metadata)?;
        let run_id = row(run);
        self.summary.runs += 1;
        self.summary.in_history += usize::from(in_history);
        self.summary.ephemeral += usize::from(metadata.is_ephemeral());
        self.transaction
            .prepare_cached(
                "INSERT INTO runs (id, archive_id, commit_id, base_run_id, recorded_at_ms,
                   started_at_ms, duration_ms, branch, ephemeral, in_history, engine, engine_version,
                   mode, origin, run_dir)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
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
                in_history,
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
            "INSERT INTO results (run_id, mutant_id, file_id, status, reused, start_line,
               start_column, end_line, end_column)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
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
                    result.reused,
                    location.start.line.get(),
                    location.start.column.get(),
                    location.end.line.get(),
                    location.end.column.get(),
                ])?;
                self.summary.results += 1;
                self.summary.reused += usize::from(result.reused);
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

    /// Writes what holds for each of `mutants`, which the run `reported` reported last. Their
    /// results must have been written.
    fn write_current(
        &mut self,
        mutants: impl Iterator<Item = usize>,
        reported: usize,
        observations: &Observations,
    ) -> rusqlite::Result<()> {
        let mut insert = self.transaction.prepare_cached(
            "INSERT INTO current_state (mutant_id, reported_run_id, status, tested_run_id)
             VALUES (?1, ?2, ?3, ?4)",
        )?;
        for mutant in mutants {
            let holds = observations
                .get(mutant)
                .expect("the run that reported it counts");
            insert.execute(params![
                row(mutant),
                row(reported),
                status_name(holds.status),
                holds.tested.map(row),
            ])?;
            *self.summary.current.entry(holds.status).or_default() += 1;
            self.summary.never_tested += usize::from(holds.tested.is_none());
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

/// How the names of the temporary databases start. The archive has other temporary files, and the
/// database can be in a directory with files of other programs.
const TEMP_PREFIX: &str = ".tmp-rebuild-";

/// Deletes the temporary databases in `dir` that rebuilds left when they were killed.
///
/// Those that changed within [`STALE_AFTER`] stay: another rebuild may be writing them. So do
/// directories, since they can have the old database (see [`replace`]). Errors are ignored: the
/// rebuild doesn't depend on it, and the next one tries again.
fn delete_stale(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let is_temp = entry
            .file_name()
            .to_str()
            .is_some_and(|name| name.starts_with(TEMP_PREFIX));
        if !is_temp {
            continue;
        }
        let is_stale = entry.metadata().is_ok_and(|metadata| {
            // A time in the future says nothing.
            let age = metadata
                .modified()
                .ok()
                .and_then(|time| time.elapsed().ok());
            metadata.is_file() && age.is_some_and(|age| age >= STALE_AFTER)
        });
        if is_stale {
            let _ = fs::remove_file(entry.path());
        }
    }
}

/// Far longer than a rebuild goes without writing.
const STALE_AFTER: Duration = Duration::from_secs(24 * 60 * 60);

/// A temporary file in `dir`, removed on drop.
fn temp_file(dir: &Path) -> io::Result<NamedTempFile> {
    // Opened here, so that it gets the permissions of any new file and that errors are those of the
    // system. `tempfile_in` makes it private, and adds its path to the errors.
    tempfile::Builder::new()
        .prefix(TEMP_PREFIX)
        .make_in(dir, |path| {
            File::options()
                .read(true)
                .write(true)
                .create_new(true)
                .open(path)
        })
}

/// Makes new names in `dir` survive a power failure, where a directory can be synced.
fn sync_dir(dir: &Path) {
    // Only Unix can open a directory.
    if cfg!(unix) {
        let _ = File::open(dir).and_then(|dir| dir.sync_all());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_database_that_cannot_be_moved_back_keeps_its_side_files() {
        let dir = tempfile::tempdir().unwrap();
        let aside = dir.path().join("aside");
        fs::create_dir(&aside).unwrap();
        let names = ["history.db", "history.db-journal", "history.db-wal"];
        let paths = names.map(|name| dir.path().join(name));
        let mut moved = Vec::new();
        for (name, from) in names.iter().zip(&paths) {
            let to = aside.join(name);
            fs::write(&to, name).unwrap();
            moved.push((from.as_path(), to));
        }
        // A file can't take the place of a directory.
        fs::create_dir(&paths[0]).unwrap();

        let error = move_back(&moved, |from, to| fs::rename(from, to)).unwrap_err();

        assert_eq!(error.apart, Vec::<PathBuf>::new());

        for (name, (from, to)) in names.iter().zip(&moved) {
            assert_eq!(fs::read_to_string(to).unwrap(), *name);
            assert!(!from.is_file(), "{name}");
        }

        fs::remove_dir(&paths[0]).unwrap();
        move_back(&moved, |from, to| fs::rename(from, to)).unwrap();

        for (name, (from, to)) in names.iter().zip(&moved) {
            assert_eq!(fs::read_to_string(from).unwrap(), *name);
            assert!(!to.exists(), "{name}");
        }
    }

    #[test]
    fn side_files_that_cannot_follow_the_old_database_are_named() {
        let paths = ["db", "db-journal", "db-wal"].map(PathBuf::from);
        let moved: Vec<_> = paths
            .iter()
            .map(|from| (from.as_path(), Path::new("aside").join(from)))
            .collect();

        // The database can't be moved back, and then the WAL can't be moved away again.
        let error = move_back(&moved, |from, _| {
            if from == moved[0].1 || from == paths[2] {
                Err(io::ErrorKind::PermissionDenied.into())
            } else {
                Ok(())
            }
        })
        .unwrap_err();

        assert_eq!(error.apart, [paths[2].clone()]);
    }
}
