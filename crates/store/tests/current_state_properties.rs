//! Property tests for the rules of the table `current_state`: which run is the tip, which result
//! wins, and which mutants are retired. See the section "Current state" in the module docs of the
//! crate.
//!
//! The histories are small, but have merges, commits without a run, and runs that are recorded in
//! any order. For each two runs, there is a mutant of `a.js` that only those two tested, so its row
//! says which of them counts as later. `a.js` is not in the repository, so none of it is retired.
//!
//! The repository has other files: each commit changes one line of `lines.js`, deletes one of the
//! `gone*.js` files, or replaces it by a submodule, and renames one of the `moved*.js` files, or
//! two: most are renamed twice. Some runs leave those out, so the matching misses some renames. A merge
//! has the changes of both parents, so whether code is still there, and at which path, follows from
//! its ancestors. The `gone*.js` and `moved*.js` files read so differently that git can't take one
//! for another.
//!
//! For what git can't tell, `filtered.js` and `empty.js` have other content in the repository than in
//! the reports, as with Git LFS, and the repository can lack the last commits. `empty.js` has no
//! mutants. It can also be a partial clone, which has all commits but no contents. Each commit deletes
//! a file `old*.js` and adds a file `new*.js`, which no report has, so git would have to compare contents
//! to find the renames between any two commits.
//!
//! Each rule is one `check_*` function, and compares the rows with the ancestors of the commits.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;

use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::Config;
use rusqlite::Connection;
use tempfile::TempDir;

use common::{History, file, function, git, partial_clone, run, some};
use mutrends_ingest::git::Commits;
use mutrends_store::rebuild;

/// The commits of each graph. Two branches, a merge of them and a commit after it fit in.
const COMMITS: usize = 5;

// --- Generated histories -------------------------------------------------------------------

/// The parents of each commit, which are all before it.
type Graph = Vec<Vec<usize>>;

/// All parents that the commit at position `commit` can have: one or two of those before it.
fn possible_parents(commit: usize) -> Vec<Vec<usize>> {
    let one = (0..commit).map(|parent| vec![parent]);
    let two = (0..commit).flat_map(|first| {
        let others = (0..commit).filter(move |&second| second != first);
        others.map(move |second| vec![first, second])
    });
    let all: Vec<_> = one.chain(two).collect();
    // The first commit has none.
    if all.is_empty() { vec![vec![]] } else { all }
}

#[derive(Debug, Clone)]
struct Case {
    graph: Graph,
    /// The commit of each run and whether it is a `diff` run, in the order they are recorded in.
    /// The others are in the history.
    runs: Vec<(usize, bool)>,
    /// Whether each run leaves `lines.js` out, as an engine does with a file without mutants. Only
    /// matters for runs in the history.
    without_lines: Vec<bool>,
    /// Whether each run leaves the `moved*.js` files out, as one of another package does. Then the
    /// matching misses a rename of its commit. Only matters for runs in the history.
    without_moved: Vec<bool>,
    /// The repository doesn't have the commits from this one on.
    missing_from: usize,
    /// The repository is a partial clone.
    partial: bool,
}

/// The first commit from `wanted` on that the repository can lack without the order of the runs
/// becoming unknown: that one and all after it have a run in the history, which recorded their
/// parents. The others are known limitations: a missing commit of only a `diff` run, and one between
/// two runs.
fn missing_from(wanted: usize, runs: &[(usize, bool)]) -> usize {
    let can_be_missing = |&commit: &usize| runs.contains(&(commit, false));
    let missing = (wanted..COMMITS).rev().take_while(can_be_missing);
    missing.last().unwrap_or(COMMITS)
}

fn cases() -> impl Strategy<Value = Case> {
    let histories = prop_oneof![9 => any_history(), 1 => missed_renames()];
    (histories, prop::bool::weighted(0.3)).prop_map(|(case, partial)| Case { partial, ..case })
}

/// Commits in a row where the matching misses a rename, and only a `diff` run has the next one of the
/// same file. That is rare in [`any_history`].
fn missed_renames() -> impl Strategy<Value = Case> {
    let commits = (1..COMMITS - 1).prop_flat_map(|second| (0..second, Just(second)));
    let commits =
        commits.prop_flat_map(|(first, second)| (Just(first), Just(second), second + 1..COMMITS));
    commits.prop_map(|(first, second, last)| {
        // The first run of the second commit leaves the files out, and is the base of the other one.
        let runs = vec![
            (first, false),
            (second, false),
            (second, false),
            (last, true),
        ];
        Case {
            graph: (0..COMMITS)
                .map(|commit| commit.checked_sub(1).into_iter().collect())
                .collect(),
            without_lines: vec![false; runs.len()],
            without_moved: vec![false, true, false, false],
            runs,
            missing_from: COMMITS,
            partial: false,
        }
    })
}

fn any_history() -> impl Strategy<Value = Case> {
    let graph: Vec<_> = (0..COMMITS)
        .map(|commit| select(possible_parents(commit)))
        .collect();
    // Most commits have one run, so that many different ones do. The first one often has none: if
    // it has one in the history, all later commits have a run to continue, and no base is a guess.
    let first = prop_oneof![2 => Just(None), 1 => any::<bool>().prop_map(Some)];
    let other = prop_oneof![1 => Just(None), 3 => Just(Some(false)), 1 => Just(Some(true))];
    let once = (first, prop::collection::vec(other, COMMITS - 1));
    let again = prop::collection::vec((0..COMMITS, prop::bool::weighted(0.3)), 0..=3);
    let runs = (once, again).prop_map(|((first, others), again)| {
        let once = std::iter::once(first).chain(others).enumerate();
        let once = once.filter_map(|(commit, diff)| Some((commit, diff?)));
        once.chain(again).collect::<Vec<_>>()
    });
    let runs = runs.prop_filter("no run", |runs| !runs.is_empty());
    let left_out = |weight| prop::collection::vec(prop::bool::weighted(weight), COMMITS + 3);
    let missing = prop_oneof![2 => Just(COMMITS), 1 => 0..COMMITS];
    let runs = runs.prop_shuffle();
    (graph, runs, left_out(0.3), left_out(0.4), missing).prop_map(
        |(graph, runs, without_lines, without_moved, missing)| Case {
            graph,
            missing_from: missing_from(missing, &runs),
            partial: false,
            runs,
            without_lines,
            without_moved,
        },
    )
}

/// The ancestors of each commit, without itself.
fn ancestors(graph: &Graph) -> Vec<BTreeSet<usize>> {
    let mut ancestors: Vec<BTreeSet<usize>> = Vec::new();
    for parents in graph {
        let further = parents.iter().flat_map(|&parent| &ancestors[parent]);
        ancestors.push(parents.iter().chain(further).copied().collect());
    }
    ancestors
}

/// Whether the commit at `commit` has what the one at `change` changed.
fn changed(ancestors: &[BTreeSet<usize>], commit: usize, change: usize) -> bool {
    commit == change || ancestors[commit].contains(&change)
}

/// A function of its own for each file, with one mutant on line 2.
fn own_source(name: &str, number: usize) -> String {
    let marker = format!("{name}{number}{number}{number}");
    let lines = [
        format!("{marker}(v > 0);"),
        format!("{marker}.first();"),
        format!("{marker}.second();"),
    ];
    function(&marker, &lines.each_ref().map(String::as_str))
}

/// The path of the file `moved{number}.js` at a commit. That one renames it, and the next one renames it
/// again. `has` says whether the commit has the change of another one.
fn moved_path(number: usize, has: impl Fn(usize) -> bool) -> String {
    let name = if number + 1 < COMMITS && has(number + 1) {
        "again"
    } else if has(number) {
        "renamed"
    } else {
        "moved"
    };
    format!("{name}{number}.js")
}

/// The files that the repository has at a commit as the reports have them, by path: `lines.js`, whose
/// line `i` is changed by commit `i`, `gone{i}.js`, which that commit deletes, and `moved{i}.js`,
/// which it renames, see [`moved_path`]. `has` says whether the commit has the change of another one.
/// All commits have that of the first, so `gone0.js` and `moved0.js` never exist.
fn files_at(has: impl Fn(usize) -> bool) -> Vec<(String, String)> {
    let lines: Vec<String> = (0..COMMITS)
        .map(|line| {
            let version = if has(line) { "new" } else { "old" };
            format!("{version}{line}(v > 0);")
        })
        .collect();
    let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
    let gone = (0..COMMITS).filter(|&gone| !has(gone));
    let gone = gone.map(|gone| (format!("gone{gone}.js"), own_source("gone", gone)));
    let moved = (0..COMMITS).map(|moved| (moved_path(moved, &has), own_source("moved", moved)));
    std::iter::once(("lines.js".to_string(), function("f", &lines)))
        .chain(gone)
        .chain(moved)
        .collect()
}

/// Whether a submodule takes the place of `gone{gone}.js`, once that is gone.
fn becomes_submodule(gone: usize) -> bool {
    gone % 2 == 1
}

/// The files whose content in the repository isn't that of the reports. It is another one at each
/// commit.
const FILTERED: [&str; 2] = ["filtered.js", "empty.js"];

/// A repository with the commits of all graphs.
struct Repository {
    dir: TempDir,
    /// The same without the contents of the files.
    partial: TempDir,
    /// The id of the last commit of each graph with up to [`COMMITS`] commits.
    ids: HashMap<Graph, String>,
}

impl Repository {
    fn new() -> Self {
        let mut graphs: Vec<Graph> = Vec::new();
        let mut last = vec![Graph::new()];
        for commit in 0..COMMITS {
            let parents = possible_parents(commit);
            last = last
                .iter()
                .flat_map(|graph| {
                    parents
                        .iter()
                        .map(|p| [&graph[..], std::slice::from_ref(p)].concat())
                })
                .collect();
            graphs.extend_from_slice(&last);
        }

        // One process for all of them, since a `git commit` for each would take too long.
        let marks: HashMap<&[Vec<usize>], usize> = graphs
            .iter()
            .enumerate()
            .map(|(i, graph)| (&graph[..], i + 1))
            .collect();
        let mut import = String::new();
        for graph in &graphs {
            let commit = graph.len() - 1;
            import += &format!(
                "commit refs/heads/main\nmark :{}\ncommitter Test <test@example.com> {commit} +0000\n\
                 data 1\n{commit}\n",
                marks[&graph[..]]
            );
            for (parent, command) in graph[commit].iter().zip(["from", "merge"]) {
                import += &format!("{command} :{}\n", marks[&graph[..=*parent]]);
            }
            import += "deleteall\n";
            let ancestors = ancestors(graph);
            let has = |change: usize| changed(&ancestors, commit, change);
            let pointer: String = (0..COMMITS)
                .map(|i| if has(i) { '1' } else { '0' })
                .collect();
            let filtered = FILTERED.map(|path| (path.to_string(), pointer.clone()));
            let new = (0..COMMITS).map(|number| {
                let name = if has(number) { "new" } else { "old" };
                (format!("{name}{number}.js"), own_source(name, number))
            });
            for (path, source) in files_at(has).into_iter().chain(filtered).chain(new) {
                import += &format!("M 100644 inline {path}\ndata {}\n{source}\n", source.len());
            }
            for gone in (0..COMMITS).filter(|&gone| has(gone) && becomes_submodule(gone)) {
                // Git doesn't need to have the commit of a submodule.
                import += &format!("M 160000 {} gone{gone}.js\n", "1".repeat(40));
            }
            import += "\n";
        }
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"], "");
        let arguments = ["fast-import", "--quiet", "--export-marks=marks"];
        git(dir.path(), &arguments, &import);

        let marks = fs::read_to_string(dir.path().join("marks")).unwrap();
        let ids: HashMap<usize, &str> = marks
            .lines()
            .map(|line| {
                let (mark, id) = line[1..].split_once(' ').unwrap();
                (mark.parse().unwrap(), id)
            })
            .collect();
        let ids: HashMap<Graph, String> = graphs
            .into_iter()
            .enumerate()
            .map(|(i, graph)| (graph, ids[&(i + 1)].to_string()))
            .collect();
        // A clone only has the commits of branches. Graphs with the same ancestors share one.
        let branches: String = BTreeSet::from_iter(ids.values())
            .into_iter()
            .map(|id| format!("create refs/heads/{id} {id}\n"))
            .collect();
        git(dir.path(), &["update-ref", "--stdin"], &branches);
        let partial = partial_clone(dir.path());
        Self { dir, partial, ids }
    }

    /// The id of a commit of the case. The repository has none like that if it is missing.
    fn id(&self, case: &Case, commit: usize) -> String {
        if commit >= case.missing_from {
            return format!("{commit:0>40}");
        }
        self.ids[&case.graph[..=commit]].clone()
    }
}

// --- What a rebuild makes of them -------------------------------------------------------------

/// A case, and what `current_state` has for it. Runs are positions in `Case::runs`.
#[derive(Debug)]
struct Rebuilt {
    case: Case,
    /// The ancestors of each commit, without itself.
    ancestors: Vec<BTreeSet<usize>>,
    /// The base of each run.
    base: Vec<Option<usize>>,
    /// The last run of the chain that has the mutants of `a.js`. All runs in the history have them,
    /// so that is the tip.
    tip: usize,
    /// The run that the status of the mutant of each pair is from.
    tested: BTreeMap<(usize, usize), Option<usize>>,
    /// The rows of the other files: path, line and the run that reported it.
    others: BTreeSet<(String, usize, usize)>,
    /// The paths in `Summary::unchecked`.
    unchecked: Vec<String>,
    /// `Summary::maybe_renamed`.
    maybe_renamed: Vec<String>,
    /// The mutant of each file that moves, in every run of the chain that reports it.
    moved: Vec<BTreeSet<i64>>,
}

/// The line of the mutant that only these two runs tested, or only one if they are the same.
fn line((first, second): (usize, usize)) -> String {
    format!("f{first}{second}(v > 0);")
}

impl Rebuilt {
    /// `None` if there is no run in the history, since the table is empty then.
    fn new(case: Case, repository: &Repository) -> Option<Self> {
        let count = case.runs.len();
        let pairs: Vec<_> = (0..count)
            .flat_map(|first| (first..count).map(move |second| (first, second)))
            .collect();
        let lines: Vec<String> = pairs.iter().map(|&pair| line(pair)).collect();
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let source = function("f", &lines);

        let history = History::new();
        for (i, &(commit, diff)) in case.runs.iter().enumerate() {
            let id = |commit| repository.id(&case, commit);
            let parents: Vec<_> = case.graph[commit].iter().map(|&p| id(p)).collect();
            let run = run(&id(commit), &parents.join(" "));
            // A run in the history takes over the results of the mutants that it doesn't test, and
            // a `diff` run leaves them out.
            let tests = pairs
                .iter()
                .map(|&(first, second)| first == i || second == i);
            let (tested, others): (Vec<_>, Vec<_>) =
                lines.iter().zip(tests).partition(|&(_, tests)| tests);
            if diff {
                let tested: Vec<&str> = tested.into_iter().map(|(&line, _)| line).collect();
                history.add(run.diff(), &[some("a.js", &source, &tested)]);
            } else {
                let a = others
                    .into_iter()
                    .fold(some("a.js", &source, &lines), |file, (line, _)| {
                        file.reused(line, "Survived")
                    });
                let ancestors = ancestors(&case.graph);
                let in_repository = files_at(|change| changed(&ancestors, commit, change));
                let in_report = in_repository
                    .iter()
                    .filter(|(path, _)| path != "lines.js" || !case.without_lines[i])
                    .filter(|(_, source)| !source.contains("moved") || !case.without_moved[i])
                    .map(|(path, source)| file(path, source));
                let filtered = file("filtered.js", &function("f", &["filtered(v > 0);"]));
                let empty = some("empty.js", &function("f", &["empty(v > 0);"]), &[]);
                let files: Vec<_> = [a, filtered, empty].into_iter().chain(in_report).collect();
                history.add(run.incremental(), &files);
            }
        }
        let dir = if case.partial {
            &repository.partial
        } else {
            &repository.dir
        };
        let commits = Commits::open(dir.path()).unwrap();
        let db_path = history.db_path();
        let summary = rebuild(&history.archive, Some(&commits), "main", &db_path).unwrap();
        let maybe_renamed = summary.maybe_renamed;
        let unchecked = summary
            .unchecked
            .into_iter()
            .map(|file| file.path)
            .collect();
        let db = Connection::open(db_path).unwrap();

        // Row ids start at 1 and follow the order the runs were recorded in.
        let runs = |sql: &str| -> Vec<Option<usize>> {
            let mut query = db.prepare(sql).unwrap();
            let rows = query.query_map([], |row| row.get::<_, Option<i64>>(0));
            rows.unwrap()
                .map(|id| id.unwrap().map(|id| id as usize - 1))
                .collect()
        };
        let base = runs("SELECT base_run_id FROM runs ORDER BY id");
        // The rows of `a.js`. Its mutants are in the order of their lines, one per pair.
        const ROWS: &str = "FROM current_state c
             JOIN results r ON r.run_id = reported_run_id AND r.mutant_id = c.mutant_id
             JOIN files ON files.id = file_id";
        let tips = runs(&format!(
            "SELECT DISTINCT reported_run_id {ROWS} WHERE path = 'a.js'"
        ));
        let tested = runs(&format!(
            "SELECT tested_run_id {ROWS} WHERE path = 'a.js' ORDER BY start_line"
        ));
        let others = db
            .prepare(&format!(
                "SELECT path, start_line, reported_run_id {ROWS} WHERE path != 'a.js'"
            ))
            .unwrap()
            .query_map([], |row| {
                let run: i64 = row.get(2)?;
                let line: i64 = row.get(1)?;
                Ok((row.get(0)?, line as usize, run as usize - 1))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        if case.runs.iter().all(|&(_, diff)| diff) {
            assert!(tips.is_empty() && tested.is_empty(), "{case:?}");
            return None;
        }
        assert_eq!(tips.len(), 1, "the tip has all mutants: {case:?}");
        assert_eq!(tested.len(), pairs.len(), "one row per mutant: {case:?}");

        let tip = tips[0].unwrap();
        let chain: Vec<usize> = std::iter::successors(Some(tip), |&run| base[run]).collect();
        let moved = (0..COMMITS)
            .map(|number| {
                let mut query = db
                    .prepare(
                        "SELECT mutant_id FROM results JOIN files ON files.id = file_id
                         WHERE run_id = ?1 AND path = ?2",
                    )
                    .unwrap();
                let ancestors = ancestors(&case.graph);
                chain
                    .iter()
                    .filter(|&&run| !case.without_moved[run])
                    .map(|&run| {
                        let commit = case.runs[run].0;
                        let path = moved_path(number, |change| changed(&ancestors, commit, change));
                        let run = run as i64 + 1;
                        query.query_row((run, path), |row| row.get(0)).unwrap()
                    })
                    .collect()
            })
            .collect();

        Some(Self {
            ancestors: ancestors(&case.graph),
            case,
            base,
            tip,
            tested: pairs.into_iter().zip(tested).collect(),
            others,
            unchecked,
            maybe_renamed,
            moved,
        })
    }

    fn runs(&self) -> std::ops::Range<usize> {
        0..self.case.runs.len()
    }

    fn commit(&self, run: usize) -> usize {
        self.case.runs[run].0
    }

    fn is_diff(&self, run: usize) -> bool {
        self.case.runs[run].1
    }

    /// Whether the commit of `run` is an ancestor of that of `other`.
    fn is_before(&self, run: usize, other: usize) -> bool {
        self.ancestors[self.commit(other)].contains(&self.commit(run))
    }

    /// The last run of the chain that `reports` a file.
    fn reported(&self, reports: impl Fn(usize) -> bool) -> Option<usize> {
        std::iter::successors(Some(self.tip), |&run| self.base[run]).find(|&run| reports(run))
    }

    /// The commit of the head: of the tip and the `diff` runs that count and whose commit is that of
    /// the tip or contains it, those that no other of them comes after, and of these the one
    /// recorded last.
    fn head(&self) -> usize {
        let tip = self.commit(self.tip);
        let after_tip = |&run: &usize| {
            self.is_diff(run) && self.counts(run) && changed(&self.ancestors, self.commit(run), tip)
        };
        let mut candidates: Vec<usize> = self.runs().filter(after_tip).collect();
        candidates.push(self.tip);
        let newest = candidates
            .iter()
            .filter(|&&run| !candidates.iter().any(|&other| self.is_before(run, other)));
        // The runs are in the order they were recorded in.
        self.commit(*newest.max().unwrap())
    }

    /// Whether the repository has the commits of `run` and of the head, or they are the same.
    fn is_comparable(&self, run: usize) -> bool {
        let (commit, head) = (self.commit(run), self.head());
        commit == head || commit.max(head) < self.case.missing_from
    }

    /// Whether git can't say which files were renamed between `run` and the head, although it has both
    /// commits.
    fn renames_are_unknown(&self, run: usize) -> bool {
        self.case.partial && self.is_comparable(run) && self.commit(run) != self.head()
    }

    /// Whether `moved{number}.js` has the same path at the commit of `run` and at the head.
    fn is_at_its_path(&self, number: usize, run: usize) -> bool {
        let at_head = moved_path(number, |change| {
            changed(&self.ancestors, self.head(), change)
        });
        self.moved_path(number, run) == at_head
    }

    /// The path of `moved{number}.js` at the commit of `run`.
    fn moved_path(&self, number: usize, run: usize) -> String {
        moved_path(number, |change| {
            changed(&self.ancestors, self.commit(run), change)
        })
    }

    /// The runs of the chain that report the files that move, each with the one before it that does,
    /// from the last one on.
    fn reports_of_moved(&self) -> Vec<(usize, Option<usize>)> {
        let chain = std::iter::successors(Some(self.tip), |&run| self.base[run]);
        let reports: Vec<usize> = chain.filter(|&run| !self.case.without_moved[run]).collect();
        let before = reports.iter().skip(1).map(|&run| Some(run));
        let before = before.chain([None]);
        reports.iter().copied().zip(before).collect()
    }

    /// Whether the matching misses a rename of `moved{number}.js`: a run of the chain reports it at
    /// another path than the last run before it that did, and git doesn't show that between the
    /// run and its base. That is a known limitation: its mutant counts as new.
    fn rename_is_missed(&self, number: usize) -> bool {
        let path = |run| self.moved_path(number, run);
        let mut reports = self.reports_of_moved().into_iter();
        reports.any(|(run, before)| {
            before.is_some_and(|before| {
                let base = self.base[run].expect("a run is before it");
                let known = self.commit(run).max(self.commit(base)) < self.case.missing_from;
                path(before) != path(run) && (path(base) != path(before) || !known)
            })
        })
    }

    /// Whether the matching misses a rename of `moved{number}.js`, and the repository lacks the
    /// commit of the head, of the last run that reported it, or of one that reported it at another
    /// path. That is a known limitation: git can't say that both paths lead to the same one at the
    /// head, so the mutants of both can stay.
    fn old_path_is_unknown(&self, number: usize) -> bool {
        let reports = self.reports_of_moved();
        let path = |run| self.moved_path(number, run);
        let matters = |run| run == reports[0].0 || path(run) != path(reports[0].0);
        self.rename_is_missed(number)
            && reports.iter().any(|&(run, _)| {
                let unknown = !self.is_comparable(run) || self.renames_are_unknown(run);
                matters(run) && unknown
            })
    }

    /// Whether the path is one of a file of which git can't say where it is now.
    fn is_left_out(&self, path: &str) -> bool {
        (0..COMMITS).any(|number| {
            let names = ["moved", "renamed", "again"];
            let mut paths = names.iter().map(|name| format!("{name}{number}.js"));
            self.old_path_is_unknown(number) && paths.any(|p| p == path)
        })
    }

    /// Whether the run is one of those the state is made of: those of the chain, and the `diff`
    /// runs with a base in it, unless that is only the run recorded last.
    fn counts(&self, run: usize) -> bool {
        let in_chain =
            |run| std::iter::successors(Some(self.tip), |&run| self.base[run]).any(|r| r == run);
        if !self.is_diff(run) {
            return in_chain(run);
        }
        self.base[run].is_some_and(|base| {
            let known = self.commit(base) == self.commit(run) || self.is_before(base, run);
            known && in_chain(base)
        })
    }
}

// --- The rules ------------------------------------------------------------------------------

/// The tip is never of a commit that is an ancestor of that of another run in the history.
fn check_no_run_is_after_the_tip(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    for run in rebuilt.runs().filter(|&run| !rebuilt.is_diff(run)) {
        prop_assert!(
            !rebuilt.is_before(rebuilt.tip, run),
            "run {run} contains the tip: {rebuilt:?}"
        );
    }
    Ok(())
}

/// The status is from one of the runs that count and tested the mutant, if there is one.
fn check_only_runs_that_count_set_the_status(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    for (&(first, second), &tested) in &rebuilt.tested {
        let count = [first, second].map(|run| rebuilt.counts(run).then_some(run));
        prop_assert!(
            count.contains(&tested) && (tested.is_some() || count == [None, None]),
            "{tested:?} for {first} and {second}: {rebuilt:?}"
        );
    }
    Ok(())
}

/// Of two runs that count, the one whose commit contains that of the other is the later one, and
/// if both are of the same commit, the one that was recorded later.
///
/// Two `diff` runs of different commits are left out: at the same place in the chain, they count
/// in the order they were recorded in, which is a known limitation.
fn check_the_later_run_wins(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    for (&(first, second), &tested) in &rebuilt.tested {
        if !rebuilt.counts(first) || !rebuilt.counts(second) {
            continue;
        }
        let same_commit = rebuilt.commit(first) == rebuilt.commit(second);
        let later = if same_commit {
            second
        } else if rebuilt.is_diff(first) && rebuilt.is_diff(second) {
            continue;
        } else if rebuilt.is_before(first, second) {
            second
        } else if rebuilt.is_before(second, first) {
            first
        } else {
            continue;
        };
        prop_assert_eq!(
            tested,
            Some(later),
            "{} and {}: {:?}",
            first,
            second,
            rebuilt
        );
    }
    Ok(())
}

/// Of all files but `a.js`, the state has the mutants that the history has after the tip and whose
/// code is still there at the head, or for which git can't tell, and no others.
fn check_only_code_that_is_still_there_stays(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    let head = rebuilt.head();
    let has = |commit, change| changed(&rebuilt.ancestors, commit, change);
    let mut expected = BTreeSet::new();
    if let Some(run) = rebuilt.reported(|run| !rebuilt.case.without_lines[run]) {
        for line in 0..COMMITS {
            let unchanged = has(rebuilt.commit(run), line) == has(head, line);
            // A partial clone doesn't have the lines.
            let unknown = !rebuilt.is_comparable(run) || rebuilt.renames_are_unknown(run);
            if unchanged || unknown {
                // After the line with the name of the function.
                expected.insert(("lines.js".to_string(), line + 2, run));
            }
        }
    }
    for gone in 0..COMMITS {
        if let Some(run) = rebuilt.reported(|run| !has(rebuilt.commit(run), gone))
            && (!has(head, gone) || !rebuilt.is_comparable(run))
        {
            expected.insert((format!("gone{gone}.js"), 2, run));
        }
    }
    // All runs in the history have it, and git never has its code.
    expected.insert(("filtered.js".to_string(), 2, rebuilt.tip));
    // A renamed file is once in the state, at the path that the last run with it reported, wherever
    // it is at the head, and also if the matching missed a rename. In a partial clone, it counts as
    // deleted, which is a known limitation.
    if let Some(run) = rebuilt.reported(|run| !rebuilt.case.without_moved[run]) {
        let stays = |&number: &usize| {
            !rebuilt.renames_are_unknown(run) || rebuilt.is_at_its_path(number, run)
        };
        let paths = (0..COMMITS).filter(stays);
        let paths = paths.map(|number| rebuilt.moved_path(number, run));
        expected.extend(paths.map(|path| (path, 2, run)));
    }
    expected.retain(|(path, ..)| !rebuilt.is_left_out(path));
    let others: BTreeSet<_> = rebuilt
        .others
        .iter()
        .filter(|(path, ..)| !rebuilt.is_left_out(path))
        .cloned()
        .collect();
    prop_assert_eq!(&others, &expected, "{:?}", rebuilt);
    Ok(())
}

/// A renamed file keeps the number of its mutant in all runs of the chain, unless the matching misses
/// a rename.
fn check_renamed_files_keep_their_numbers(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    for (number, mutants) in rebuilt.moved.iter().enumerate() {
        if !rebuilt.rename_is_missed(number) {
            prop_assert!(mutants.len() <= 1, "of moved{}.js: {:?}", number, rebuilt);
        }
    }
    Ok(())
}

/// The unchecked files are those with mutants for which git can't tell what is still there at the
/// head: all that were reported at another commit if the repository lacks one of the two,
/// `filtered.js` if its content changed, and `lines.js` if it did in a partial clone.
fn check_only_what_git_cannot_tell_is_unchecked(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    let has = |run, change| changed(&rebuilt.ancestors, rebuilt.commit(run), change);
    // The run that reported each file with mutants last.
    let lines = rebuilt.reported(|run| !rebuilt.case.without_lines[run]);
    let gone = (0..COMMITS).map(|gone| {
        let run = rebuilt.reported(|run| !has(run, gone));
        (format!("gone{gone}.js"), run)
    });
    let files = [
        ("a.js".to_string(), Some(rebuilt.tip)),
        ("filtered.js".to_string(), Some(rebuilt.tip)),
        ("lines.js".to_string(), lines),
    ];
    let moved = rebuilt.reported(|run| !rebuilt.case.without_moved[run]);
    let moved = (0..COMMITS).filter_map(|number| Some((rebuilt.moved_path(number, moved?), moved)));
    let mut expected: Vec<String> = files
        .into_iter()
        .chain(gone)
        .chain(moved)
        .filter(|(path, _)| !rebuilt.is_left_out(path))
        .filter(|(path, run)| {
            run.is_some_and(|run| {
                let differs = rebuilt.commit(run) != rebuilt.head();
                let lines = path == "lines.js" && rebuilt.renames_are_unknown(run);
                !rebuilt.is_comparable(run) || (path == "filtered.js" && differs) || lines
            })
        })
        .map(|(path, _)| path)
        .collect();
    expected.sort();
    let unchecked: Vec<String> = rebuilt
        .unchecked
        .iter()
        .filter(|path| !rebuilt.is_left_out(path))
        .cloned()
        .collect();
    prop_assert_eq!(&unchecked, &expected, "{:?}", rebuilt);
    Ok(())
}

/// If git shows that a file with mutants was deleted after the tip, but can't tell whether it was
/// renamed, it is named, and no other file is.
fn check_files_that_may_be_renamed_are_named(rebuilt: &Rebuilt) -> Result<(), TestCaseError> {
    let has = |commit, change| changed(&rebuilt.ancestors, commit, change);
    let mut expected = Vec::new();
    for gone in 0..COMMITS {
        if let Some(run) = rebuilt.reported(|run| !has(rebuilt.commit(run), gone))
            && has(rebuilt.head(), gone)
            && !has(rebuilt.commit(rebuilt.tip), gone)
            && rebuilt.renames_are_unknown(run)
            // Git never takes a file for renamed that a submodule replaced.
            && !becomes_submodule(gone)
        {
            expected.push(format!("gone{gone}.js"));
        }
    }
    if let Some(run) = rebuilt.reported(|run| !rebuilt.case.without_moved[run])
        && rebuilt.renames_are_unknown(run)
        && rebuilt.renames_are_unknown(rebuilt.tip)
    {
        let left = (0..COMMITS).filter(|&number| {
            let at_tip = rebuilt.moved_path(number, rebuilt.tip);
            !rebuilt.is_at_its_path(number, run) && at_tip == rebuilt.moved_path(number, run)
        });
        expected.extend(left.map(|number| rebuilt.moved_path(number, run)));
    }
    expected.retain(|path| !rebuilt.is_left_out(path));
    expected.sort();
    let named: Vec<String> = rebuilt
        .maybe_renamed
        .iter()
        .filter(|path| !rebuilt.is_left_out(path))
        .cloned()
        .collect();
    prop_assert_eq!(&named, &expected, "{:?}", rebuilt);
    Ok(())
}

#[test]
fn the_state_follows_the_order_of_the_commits() {
    let repository = Repository::new();
    let config = Config {
        // Where to save the cases that fail.
        source_file: Some(file!()),
        ..Config::default()
    };
    proptest!(config, |(case in cases())| {
        if let Some(rebuilt) = Rebuilt::new(case, &repository) {
            check_no_run_is_after_the_tip(&rebuilt)?;
            check_only_runs_that_count_set_the_status(&rebuilt)?;
            check_the_later_run_wins(&rebuilt)?;
            check_only_code_that_is_still_there_stays(&rebuilt)?;
            check_only_what_git_cannot_tell_is_unchecked(&rebuilt)?;
            check_files_that_may_be_renamed_are_named(&rebuilt)?;
            check_renamed_files_keep_their_numbers(&rebuilt)?;
        }
    });
}
