//! Which run each run continues, and the order to process them in.
//!
//! A run continues the history of its *base*: the clean run of the nearest earlier commit. It is
//! not the run that was recorded before it, since CI records `main` and pull requests in turn.
//! Ephemeral runs have a base but never are one, so uncommitted code can't get into the shared
//! history. See the module docs of the crate for the rules.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap};

/// What a run says about its place in the history.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node<'a> {
    pub commit: &'a str,
    /// The parents of the commit, according to the run.
    pub parents: &'a [String],
    pub branch: Option<&'a str>,
    pub ephemeral: bool,
}

/// The runs as positions in the order they were recorded in.
#[derive(Debug)]
pub(crate) struct Lineage {
    /// The base of each run.
    pub base: Vec<Option<usize>>,
    /// All runs, each after its base, and otherwise in the order they were recorded in.
    pub order: Vec<usize>,
}

/// Runs that each continue the next one, and the last one the first. Only damaged metadata or a
/// damaged repository can say that, since a commit can't be its own ancestor.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cycle(pub Vec<usize>);

/// The base and the order of `runs`, which are in the order they were recorded in.
///
/// `repository` gives the parents of a commit, or `None` if it doesn't have it or can't read it.
/// Then those the clean runs of that commit recorded are used. Those of an ephemeral run only
/// count for its own base: it must not lead a clean run to another one.
pub(crate) fn lineage(
    runs: &[Node],
    repository: impl FnMut(&str) -> Option<Vec<String>>,
) -> Result<Lineage, Cycle> {
    let mut history = Commits {
        repository,
        recorded: HashMap::new(),
        last_clean: HashMap::new(),
        nearest: HashMap::new(),
    };
    // The clean run of the same commit that was recorded before a clean run.
    let mut previous = vec![None; runs.len()];
    for (i, run) in runs.iter().enumerate() {
        if !run.ephemeral {
            history.recorded.entry(run.commit).or_insert(run.parents);
            previous[i] = history.last_clean.insert(run.commit.to_string(), i);
        }
    }

    let mut base = Vec::with_capacity(runs.len());
    for (i, run) in runs.iter().enumerate() {
        let same_commit = if run.ephemeral {
            history.last_clean.get(run.commit).copied()
        } else {
            previous[i]
        };
        base.push(match same_commit {
            Some(found) => Some(found),
            None => history.nearest_parent(run),
        });
    }

    // Before anything follows the bases: it would not end in a cycle.
    if let Some(cycle) = cycle(&base) {
        return Err(cycle);
    }

    // Without an earlier commit that has a run, the branch has to do.
    let mut last_on_branch: HashMap<&str, usize> = HashMap::new();
    for (i, run) in runs.iter().enumerate() {
        let Some(branch) = run.branch else {
            continue;
        };
        if base[i].is_none()
            && let Some(&candidate) = last_on_branch.get(branch)
            && !continues(&base, candidate, i)
        {
            base[i] = Some(candidate);
        }
        if !run.ephemeral {
            last_on_branch.insert(branch, i);
        }
    }

    let order = order(&base);
    Ok(Lineage { base, order })
}

/// The first cycle in `base`, if there is one.
fn cycle(base: &[Option<usize>]) -> Option<Cycle> {
    // The run whose history was followed when each run was reached first.
    let mut reached_from = vec![None; base.len()];
    for start in 0..base.len() {
        let mut next = Some(start);
        while let Some(run) = next {
            match reached_from[run] {
                None => reached_from[run] = Some(start),
                Some(from) if from == start => {
                    let rest = std::iter::successors(base[run], |&run| base[run]);
                    let rest = rest.take_while(|&other| other != run);
                    return Some(Cycle(std::iter::once(run).chain(rest).collect()));
                }
                Some(_) => break,
            }
            next = base[run];
        }
    }
    None
}

/// Whether the history of `run` goes back to `other`. `base` must have no cycle.
fn continues(base: &[Option<usize>], run: usize, other: usize) -> bool {
    std::iter::successors(Some(run), |&run| base[run]).any(|run| run == other)
}

/// Every run after its base, and otherwise in ascending order. `base` must have no cycle.
fn order(base: &[Option<usize>]) -> Vec<usize> {
    let mut continued_by = vec![Vec::new(); base.len()];
    let mut ready = BinaryHeap::new();
    for (run, base) in base.iter().enumerate() {
        match base {
            Some(base) => continued_by[*base].push(run),
            None => ready.push(Reverse(run)),
        }
    }
    let mut order = Vec::with_capacity(base.len());
    while let Some(Reverse(run)) = ready.pop() {
        order.push(run);
        ready.extend(continued_by[run].iter().copied().map(Reverse));
    }
    debug_assert_eq!(order.len(), base.len(), "a run continues itself");
    order
}

struct Commits<'a, F> {
    repository: F,
    /// The parents the clean runs recorded.
    recorded: HashMap<&'a str, &'a [String]>,
    /// The clean run of each commit that was recorded last.
    last_clean: HashMap<String, usize>,
    /// What [`Commits::nearest`] found for the commits without a clean run.
    nearest: HashMap<String, Option<usize>>,
}

impl<F: FnMut(&str) -> Option<Vec<String>>> Commits<'_, F> {
    /// The parents of `commit`, or `None` if neither the repository nor a clean run has them.
    fn parents(&mut self, commit: &str) -> Option<Vec<String>> {
        (self.repository)(commit).or_else(|| self.recorded.get(commit).map(|p| p.to_vec()))
    }

    /// The last clean run of the parents of `run`'s commit: of the first one that has one itself
    /// or, going back further, in its own parents.
    fn nearest_parent(&mut self, run: &Node) -> Option<usize> {
        let parents = self.parents(run.commit);
        parents
            .unwrap_or_else(|| run.parents.to_vec())
            .iter()
            .find_map(|parent| self.nearest(parent))
    }

    /// The last clean run of `commit`, or else that of its first parent, then of its other
    /// parents, each in the same way.
    ///
    /// Without recursion, since a history can have 100,000 commits.
    fn nearest(&mut self, commit: &str) -> Option<usize> {
        if let Some(found) = self.known(commit) {
            return found;
        }
        // The commits on the way from `commit`, each with its parents that are left to look at.
        // A commit is in `nearest` from the start, so that even a cycle in damaged metadata
        // ends.
        self.nearest.insert(commit.to_string(), None);
        let parents = self.parents(commit).unwrap_or_default().into_iter();
        let mut path = vec![(commit.to_string(), parents)];
        while let Some((_, parents)) = path.last_mut() {
            let Some(parent) = parents.next() else {
                path.pop();
                continue;
            };
            match self.known(&parent) {
                Some(Some(found)) => {
                    // The parents before this one had nothing, for all commits on the way.
                    for (commit, _) in path {
                        self.nearest.insert(commit, Some(found));
                    }
                    return Some(found);
                }
                Some(None) => {}
                None => {
                    self.nearest.insert(parent.clone(), None);
                    let parents = self.parents(&parent).unwrap_or_default().into_iter();
                    path.push((parent, parents));
                }
            }
        }
        None
    }

    /// [`Commits::nearest`] of `commit`, if it is known without looking at parents.
    fn known(&self, commit: &str) -> Option<Option<usize>> {
        match self.last_clean.get(commit) {
            Some(&run) => Some(Some(run)),
            None => self.nearest.get(commit).copied(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of `commit` whose parents are `parents`, separated by spaces.
    struct Spec(&'static str, &'static str, Option<&'static str>, bool);

    fn clean(commit: &'static str, parents: &'static str) -> Spec {
        Spec(commit, parents, Some("main"), false)
    }

    fn on(branch: &'static str, commit: &'static str, parents: &'static str) -> Spec {
        Spec(commit, parents, Some(branch), false)
    }

    fn ephemeral(commit: &'static str, parents: &'static str) -> Spec {
        Spec(commit, parents, Some("main"), true)
    }

    fn split(parents: &str) -> Vec<String> {
        parents.split_whitespace().map(str::to_string).collect()
    }

    /// The lineage of `runs` with a repository that has the commits of `repository`.
    fn try_with(runs: &[Spec], repository: &[(&str, &str)]) -> Result<Lineage, Cycle> {
        let parents: Vec<Vec<String>> = runs.iter().map(|run| split(run.1)).collect();
        let nodes: Vec<Node> = runs
            .iter()
            .zip(&parents)
            .map(|(&Spec(commit, _, branch, ephemeral), parents)| Node {
                commit,
                parents,
                branch,
                ephemeral,
            })
            .collect();
        lineage(&nodes, |commit| {
            repository
                .iter()
                .find(|(c, _)| *c == commit)
                .map(|(_, parents)| split(parents))
        })
    }

    fn with(runs: &[Spec], repository: &[(&str, &str)]) -> Lineage {
        try_with(runs, repository).unwrap()
    }

    fn bases(runs: &[Spec]) -> Vec<Option<usize>> {
        with(runs, &[]).base
    }

    #[test]
    fn a_linear_history_continues_from_commit_to_commit() {
        let runs = [clean("a", ""), clean("b", "a"), clean("c", "b")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(0), Some(1)]);
        assert_eq!(found.order, [0, 1, 2]);
    }

    #[test]
    fn commits_without_a_run_are_passed_over() {
        let runs = [clean("a", ""), clean("d", "c")];

        let found = with(&runs, &[("c", "b"), ("b", "a")]);

        assert_eq!(found.base, [None, Some(0)]);
    }

    #[test]
    fn main_and_a_branch_recorded_in_turn_keep_their_own_histories() {
        let runs = [
            clean("a", ""),
            on("side", "s1", "a"),
            clean("m1", "a"),
            on("side", "s2", "s1"),
            clean("m2", "m1"),
        ];

        assert_eq!(bases(&runs), [None, Some(0), Some(0), Some(1), Some(2)]);
    }

    #[test]
    fn a_merge_continues_its_first_parent() {
        let runs = [
            clean("a", ""),
            clean("m", "a"),
            on("side", "s", "a"),
            clean("merge", "m s"),
        ];

        assert_eq!(bases(&runs)[3], Some(1));
        // The other parent, if the first one leads to no run.
        let runs = [on("side", "s", ""), clean("merge", "m s")];
        assert_eq!(bases(&runs), [None, Some(0)]);
        // The first parent's history wins, however far back its run is.
        let runs = [clean("a", ""), on("side", "s", "a"), clean("merge", "m s")];
        assert_eq!(with(&runs, &[("m", "a")]).base[2], Some(0));
    }

    #[test]
    fn several_runs_of_a_commit_continue_each_other() {
        let runs = [
            clean("a", ""),
            clean("b", "a"),
            clean("b", "a"),
            ephemeral("b", "a"),
            clean("b", "a"),
            clean("c", "b"),
        ];

        // The ephemeral run and the next commit continue the last one.
        assert_eq!(
            bases(&runs),
            [None, Some(0), Some(1), Some(4), Some(2), Some(4)]
        );
    }

    #[test]
    fn an_ephemeral_run_is_never_a_base() {
        let runs = [clean("a", ""), ephemeral("b", "a"), clean("c", "b")];

        assert_eq!(with(&runs, &[("b", "a")]).base, [None, Some(0), Some(0)]);
    }

    #[test]
    fn the_parents_an_ephemeral_run_recorded_only_count_for_itself() {
        // Only the ephemeral run knows that `b` leads to `a`.
        let runs = [
            clean("a", ""),
            ephemeral("b", "a"),
            on("side", "c", "b"),
            Spec("d", "b", None, true),
        ];

        assert_eq!(bases(&runs), [None, Some(0), None, None]);
    }

    #[test]
    fn an_old_commit_that_is_recorded_last_is_processed_in_its_place() {
        let runs = [clean("a", ""), clean("c", "b"), clean("b", "a")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(2), Some(0)]);
        assert_eq!(found.order, [0, 2, 1]);
    }

    #[test]
    fn without_a_known_earlier_commit_the_branch_has_to_do() {
        let runs = [
            clean("a", ""),
            on("side", "s", "?"),
            clean("c", "b"),
            Spec("d", "?", None, false),
            ephemeral("e", "?"),
            clean("f", "?"),
        ];

        // The ephemeral run is not the last one of the branch.
        assert_eq!(bases(&runs), [None, None, Some(0), None, Some(2), Some(2)]);
    }

    #[test]
    fn the_branch_does_not_make_a_cycle() {
        // `b` was ingested first, and its parent `a` can't be found from `a`'s side.
        let runs = [clean("b", "a"), clean("a", "?")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [Some(1), None]);
        assert_eq!(found.order, [1, 0]);
    }

    #[test]
    fn the_repository_wins_over_the_recorded_parents() {
        let runs = [clean("a", ""), clean("b", ""), clean("c", "a")];

        assert_eq!(with(&runs, &[("c", "b")]).base[2], Some(1));
    }

    #[test]
    fn a_cycle_in_recorded_parents_ends() {
        let runs = [Spec("a", "b", None, false)];

        assert_eq!(with(&runs, &[("b", "c"), ("c", "b")]).base, [None]);
    }

    #[test]
    fn runs_that_continue_each_other_in_a_cycle_are_an_error() {
        // `r` continues nothing, `d` leads into the cycle, and `e` has only its branch.
        let runs = [
            clean("r", ""),
            clean("d", "c"),
            clean("a", "c"),
            clean("b", "a"),
            clean("c", "b"),
            clean("e", "?"),
        ];
        assert_eq!(try_with(&runs, &[]).unwrap_err(), Cycle(vec![4, 3, 2]));

        // Also if only the repository says so, or a commit is its own parent.
        let runs = [clean("a", ""), clean("b", "a")];
        let error = try_with(&runs, &[("a", "x"), ("x", "b")]).unwrap_err();
        assert_eq!(error, Cycle(vec![0, 1]));
        let error = try_with(&[clean("a", "a")], &[]).unwrap_err();
        assert_eq!(error, Cycle(vec![0]));
    }

    #[test]
    fn a_long_history_does_not_overflow() {
        let mut calls = 0;
        let parents = split("99999");
        let nodes = [Node {
            commit: "100000",
            parents: &parents,
            branch: None,
            ephemeral: false,
        }];

        let found = lineage(&nodes, |commit| {
            calls += 1;
            let commit: u32 = commit.parse().unwrap();
            Some(commit.checked_sub(1).iter().map(u32::to_string).collect())
        })
        .unwrap();

        assert_eq!(found.base, [None]);
        assert_eq!(calls, 100_001);
    }
}
