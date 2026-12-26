//! Property tests for the rules of the table `current_state`: which run is the tip, and which
//! result wins. See the section "Current state" in the module docs of the crate.
//!
//! The histories are small, but have merges, commits without a run, and runs that are recorded in
//! any order. For each two runs, there is a mutant that only those two tested, so its row says which
//! of them counts as later. Each rule is one `check_*` function, and compares the rows with the
//! ancestors of the commits.

mod common;

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use proptest::prelude::*;
use proptest::sample::select;
use proptest::test_runner::Config;
use rusqlite::Connection;
use tempfile::TempDir;

use common::{History, function, run, some};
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
}

fn cases() -> impl Strategy<Value = Case> {
    let graph: Vec<_> = (0..COMMITS)
        .map(|commit| select(possible_parents(commit)))
        .collect();
    // Most commits have one run, so that many different ones do. The first one often has none: if
    // it has one in the history, all later commits have a run to continue, and no base is a guess.
    let first = prop_oneof![2 => Just(None), 1 => any::<bool>().prop_map(Some)];
    let other = prop_oneof![1 => Just(None), 3 => Just(Some(false)), 1 => Just(Some(true))];
    let once = (first, prop::collection::vec(other, COMMITS - 1));
    let again = prop::collection::vec((0..COMMITS, any::<bool>()), 0..=2);
    let runs = (once, again).prop_map(|((first, others), again)| {
        let once = std::iter::once(first).chain(others).enumerate();
        let once = once.filter_map(|(commit, diff)| Some((commit, diff?)));
        once.chain(again).collect::<Vec<_>>()
    });
    let runs = runs.prop_filter("no run", |runs| !runs.is_empty());
    (graph, runs.prop_shuffle()).prop_map(|(graph, runs)| Case { graph, runs })
}

/// A repository with the commits of all graphs.
struct Repository {
    dir: TempDir,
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
        let ids = graphs
            .into_iter()
            .enumerate()
            .map(|(i, graph)| (graph, ids[&(i + 1)].to_string()))
            .collect();
        Self { dir, ids }
    }

    fn id(&self, graph: &Graph, commit: usize) -> &str {
        &self.ids[&graph[..=commit]]
    }
}

fn git(dir: &Path, arguments: &[&str], input: &str) {
    let mut child = Command::new("git")
        .args(arguments)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .stdin(Stdio::piped())
        .spawn()
        .expect("git is installed");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    assert!(child.wait().unwrap().success(), "git {arguments:?}");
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
    /// The last run of the chain that has the mutants. All runs in the history have them, so that
    /// is the tip.
    tip: usize,
    /// The run that the status of the mutant of each pair is from.
    tested: BTreeMap<(usize, usize), Option<usize>>,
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
            let id = |commit| repository.id(&case.graph, commit);
            let parents: Vec<_> = case.graph[commit].iter().map(|&p| id(p)).collect();
            let run = run(id(commit), &parents.join(" "));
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
                let file = others
                    .into_iter()
                    .fold(some("a.js", &source, &lines), |file, (line, _)| {
                        file.reused(line, "Survived")
                    });
                history.add(run.incremental(), &[file]);
            }
        }
        let commits = Commits::open(repository.dir.path()).unwrap();
        let db_path = history.db_path();
        rebuild(&history.archive, Some(&commits), "main", &db_path).unwrap();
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
        let tips = runs("SELECT DISTINCT reported_run_id FROM current_state");
        // The mutants are in the order of their lines, one per pair.
        let tested = runs(
            "SELECT tested_run_id FROM current_state c
             JOIN results r ON r.run_id = reported_run_id AND r.mutant_id = c.mutant_id
             ORDER BY start_line",
        );
        if case.runs.iter().all(|&(_, diff)| diff) {
            assert!(tips.is_empty() && tested.is_empty(), "{case:?}");
            return None;
        }
        assert_eq!(tips.len(), 1, "the tip has all mutants: {case:?}");
        assert_eq!(tested.len(), pairs.len(), "one row per mutant: {case:?}");

        let mut ancestors: Vec<BTreeSet<usize>> = Vec::new();
        for parents in &case.graph {
            let further = parents.iter().flat_map(|&parent| &ancestors[parent]);
            ancestors.push(parents.iter().chain(further).copied().collect());
        }
        Some(Self {
            case,
            ancestors,
            base,
            tip: tips[0].unwrap(),
            tested: pairs.into_iter().zip(tested).collect(),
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
        }
    });
}
