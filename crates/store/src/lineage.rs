//! Which run each run continues, and the order to process them in.
//!
//! A run continues the history of its *base*: the run of the nearest earlier commit that is part of
//! the history. It is not the run that was recorded before it, since CI records `main` and pull
//! requests in turn. The runs that are not part of the history have a base but never are one. See
//! the module docs of the crate for the rules.

use std::cmp::Reverse;
use std::collections::{BinaryHeap, HashMap, HashSet, VecDeque};

/// What a run says about its place in the history.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node<'a> {
    pub commit: &'a str,
    /// The parents of the commit, according to the run.
    pub parents: &'a [String],
    /// Whether the run is part of the history, so that others can continue it.
    pub in_history: bool,
    /// Whether this is a `diff` run of a clean commit on the main branch.
    pub main_diff: bool,
}

/// The runs as positions in the order they were recorded in.
#[derive(Debug)]
pub(crate) struct Lineage {
    /// The base of each run.
    pub base: Vec<Option<usize>>,
    /// Whether the base of each run is only the one recorded last, since no earlier commit with a
    /// run is known. Then nothing says which of the two commits is the later one.
    pub guessed: Vec<bool>,
    /// The run in the history that has its latest state: of those that no other run in the history
    /// continues and whose commit isn't an ancestor of that of another one, the one recorded last.
    /// A run with a guessed base doesn't count as continuing it.
    pub tip: Option<usize>,
    /// The run of the newest commit that the current state covers: the tip, or a `diff` run that
    /// counts and comes after the runs of the tip's commit. Chosen like the tip: not one whose
    /// commit is an ancestor of that of another one, and of the rest the one recorded last.
    pub head: Option<usize>,
    /// The tip, its base, the base of that and so on, the earliest first: no run comes after one
    /// whose commit contains its own, as far as the parents are known. A guessed base can do that,
    /// so it can come after the run that continues it. The runs of a commit follow each other.
    pub chain: Vec<usize>,
    /// For each `diff` run on the main branch, the latest run of the chain whose commit is its own
    /// or an ancestor of it. That can be a later one than its base, which only follows the first
    /// parent of a merge if that leads to a run.
    pub follows: Vec<Option<usize>>,
    /// All runs, each after its base, and otherwise in the order they were recorded in.
    pub order: Vec<usize>,
}

impl Lineage {
    /// The `diff` runs that count for the current state, each with the run of the chain that it
    /// counts after, in the order they were recorded in. `main_diff` says of each run whether it is
    /// a `diff` run of a clean commit on the main branch.
    pub(crate) fn counted_diffs(
        &self,
        main_diff: impl IntoIterator<Item = bool>,
    ) -> impl Iterator<Item = (usize, usize)> {
        let chain: HashSet<usize> = self.chain.iter().copied().collect();
        let runs = main_diff.into_iter().enumerate();
        runs.filter_map(move |(run, main_diff)| {
            // After a guessed base, the run could be of an earlier commit than that and override
            // newer results.
            if !main_diff || self.guessed[run] {
                return None;
            }
            // A base is in the history, so if it counts, it is in the chain.
            let base = self.base[run].filter(|base| chain.contains(base))?;
            // It can have a base but lead to no run of the chain: with a cycle in damaged metadata,
            // or if the repository doesn't have its commit and an earlier `diff` run led to it.
            Some((run, self.follows[run].unwrap_or(base)))
        })
    }
}

/// Runs that each continue the next one, and the last one the first. Only damaged metadata or a
/// damaged repository can say that, since a commit can't be its own ancestor.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Cycle(pub Vec<usize>);

/// The base and the order of `runs`, which are in the order they were recorded in.
///
/// `repository` gives the parents of a commit, or `None` if it doesn't have it or can't read it.
/// Then those the runs of that commit in the history recorded are used. Those of another run only
/// count for its own base: it must not lead a run to another one.
pub(crate) fn lineage(
    runs: &[Node],
    repository: impl FnMut(&str) -> Option<Vec<String>>,
) -> Result<Lineage, Cycle> {
    let mut history = Commits {
        repository,
        recorded: HashMap::new(),
        last_run: HashMap::new(),
        nearest: HashMap::new(),
    };
    // For each run in the history, the one of the same commit that was recorded before it.
    let mut previous = vec![None; runs.len()];
    for (i, run) in runs.iter().enumerate() {
        if run.in_history {
            history.recorded.entry(run.commit).or_insert(run.parents);
            previous[i] = history.last_run.insert(run.commit.to_string(), i);
        }
    }

    let mut base = Vec::with_capacity(runs.len());
    for (i, run) in runs.iter().enumerate() {
        let same_commit = if run.in_history {
            previous[i]
        } else {
            history.last_run.get(run.commit).copied()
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

    // Without an earlier commit that has a run, the one recorded last has to do. If runs were
    // recorded out of order, it can continue this one, and then the one before it is next.
    let mut recorded = Vec::new();
    let mut guessed = vec![false; runs.len()];
    for (i, run) in runs.iter().enumerate() {
        if base[i].is_none() {
            let mut candidates = recorded.iter().rev().copied();
            base[i] = candidates.find(|&candidate| !continues(&base, candidate, i));
            guessed[i] = base[i].is_some();
        }
        if run.in_history {
            recorded.push(i);
        }
    }

    let tip = history.tip(runs, &base, &guessed);
    let mut chain: Vec<usize> = std::iter::successors(tip, |&run| base[run]).collect();
    chain.reverse();
    let chain = history.earliest_first(runs, chain, &guessed);
    let follows = history.follows(runs, &chain);
    let order = order(&base);
    let mut found = Lineage {
        base,
        guessed,
        tip,
        head: None,
        chain,
        follows,
        order,
    };
    found.head = history.head(runs, &found);
    Ok(found)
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
    /// The parents the runs in the history recorded.
    recorded: HashMap<&'a str, &'a [String]>,
    /// The run of each commit in the history that was recorded last.
    last_run: HashMap<String, usize>,
    /// What [`Commits::nearest`] found for the commits without such a run.
    nearest: HashMap<String, Option<usize>>,
}

impl<F: FnMut(&str) -> Option<Vec<String>>> Commits<'_, F> {
    /// The parents of `commit`, or `None` if neither the repository nor a run in the history has
    /// them.
    fn parents(&mut self, commit: &str) -> Option<Vec<String>> {
        (self.repository)(commit).or_else(|| self.recorded.get(commit).map(|p| p.to_vec()))
    }

    /// The last run in the history of the parents of `run`'s commit: of the first one that has one itself
    /// or, going back further, in its own parents.
    fn nearest_parent(&mut self, run: &Node) -> Option<usize> {
        let parents = self.parents(run.commit);
        parents
            .unwrap_or_else(|| run.parents.to_vec())
            .iter()
            .find_map(|parent| self.nearest(parent))
    }

    /// The last run in the history of `commit`, or else that of its first parent, then of its other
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
        match self.last_run.get(commit) {
            Some(&run) => Some(Some(run)),
            None => self.nearest.get(commit).copied(),
        }
    }

    /// See [`Lineage::tip`]. `base` is that of each of the `runs`, and `guessed` whether it is only
    /// a guess.
    fn tip(&mut self, runs: &[Node], base: &[Option<usize>], guessed: &[bool]) -> Option<usize> {
        let mut continued = vec![false; runs.len()];
        for (i, run) in runs.iter().enumerate() {
            // A guessed base can be of a later commit, such as a merge of this one. It has to stay
            // a candidate, or nothing compares the two.
            if let Some(base) = base[i]
                && run.in_history
                && !guessed[i]
            {
                continued[base] = true;
            }
        }
        // The last one first. Each is of another commit, since the runs of one continue each other.
        let candidates: Vec<usize> = (0..runs.len())
            .rev()
            .filter(|&run| runs[run].in_history && !continued[run])
            .collect();
        self.newest(runs, &candidates)
    }

    /// See [`Lineage::head`]. `lineage` has all but that.
    fn head(&mut self, runs: &[Node], lineage: &Lineage) -> Option<usize> {
        let tip = lineage.tip?;
        let diffs = lineage.counted_diffs(runs.iter().map(|run| run.main_diff));
        let mut candidates: Vec<usize> = diffs
            .filter(|&(_, follows)| runs[follows].commit == runs[tip].commit)
            .map(|(run, _)| run)
            .chain([tip])
            .collect();
        candidates.sort_unstable_by_key(|&run| Reverse(run));
        self.newest(runs, &candidates)
    }

    /// Of the `candidates`, the last recorded one first: the first whose commit isn't an ancestor
    /// of that of another one.
    fn newest(&mut self, runs: &[Node], candidates: &[usize]) -> Option<usize> {
        // A merge continues its first parent, so nothing may continue a run of its other parents,
        // although their commits are older. Going back from all candidates at once finds those. It
        // ends as soon as only one is left, since it can lead through the whole repository.
        let commits = candidates.iter().map(|&run| runs[run].commit);
        let mut left: HashSet<&str> = commits.clone().collect();
        let mut queue: VecDeque<String> = commits.map(str::to_string).collect();
        let mut seen = HashSet::new();
        while left.len() > 1
            && let Some(commit) = queue.pop_front()
        {
            for parent in self.parents(&commit).unwrap_or_default() {
                // The candidates are in the queue from the start.
                if seen.insert(parent.clone()) && !left.remove(parent.as_str()) {
                    queue.push_back(parent);
                }
            }
        }
        let latest = candidates
            .iter()
            .find(|&&run| left.contains(runs[run].commit));
        // Only a cycle in damaged metadata leaves none.
        latest.or(candidates.first()).copied()
    }

    /// Moves the runs of `chain` whose commits are ancestors of that of a run before them to before
    /// that one. The others stay in their order. `chain` has each run after its base.
    ///
    /// Without recursion, like [`Commits::nearest`].
    fn earliest_first(&mut self, runs: &[Node], chain: Vec<usize>, guessed: &[bool]) -> Vec<usize> {
        // From the last guessed base on, each run contains the one before it.
        let Some(last) = chain.iter().rposition(|&run| guessed[run]) else {
            return chain;
        };
        let mut left: HashMap<&str, Vec<usize>> = HashMap::new();
        for &run in &chain {
            left.entry(runs[run].commit).or_default().push(run);
        }
        let mut ordered = Vec::with_capacity(chain.len());
        // Each commit after all that it leads back to.
        let mut seen = HashSet::new();
        for &run in &chain[..last] {
            let commit = runs[run].commit.to_string();
            if !seen.insert(commit.clone()) {
                continue;
            }
            // The commits on the way from `commit`, each with its parents that are left to look at.
            let parents = self.parents(&commit).unwrap_or_default().into_iter();
            let mut path = vec![(commit, parents)];
            while let Some((commit, parents)) = path.last_mut() {
                let Some(parent) = parents.next() else {
                    ordered.extend(left.remove(commit.as_str()).unwrap_or_default());
                    path.pop();
                    continue;
                };
                // One that leads to no run at all needs no look.
                if self.nearest.get(&parent) != Some(&None) && seen.insert(parent.clone()) {
                    let parents = self.parents(&parent).unwrap_or_default().into_iter();
                    path.push((parent, parents));
                }
            }
        }
        for run in chain {
            ordered.extend(left.remove(runs[run].commit).unwrap_or_default());
        }
        ordered
    }

    /// See [`Lineage::follows`].
    fn follows(&mut self, runs: &[Node], chain: &[usize]) -> Vec<Option<usize>> {
        // By commit, the position in `chain` of the last run that it has or leads back to. A commit
        // of the chain needs no look at its parents: they only lead to earlier ones.
        let mut latest: HashMap<String, Option<usize>> = chain
            .iter()
            .enumerate()
            .map(|(position, &run)| (runs[run].commit.to_string(), Some(position)))
            .collect();
        let mut follows = vec![None; runs.len()];
        for (follows, run) in follows.iter_mut().zip(runs) {
            if !run.main_diff {
                continue;
            }
            let position = match latest.get(run.commit) {
                Some(&known) => known,
                None => {
                    // As for its base, what the run recorded only counts for itself. If an earlier
                    // `diff` run led to this commit and nothing had its parents, not even that.
                    let parents = self.parents(run.commit);
                    let parents = parents.unwrap_or_else(|| run.parents.to_vec());
                    let found = parents.iter().map(|p| self.latest(p, &mut latest));
                    found.max().flatten()
                }
            };
            *follows = position.map(|position| chain[position]);
        }
        follows
    }

    /// The greatest position in `latest` that `commit` or an ancestor of it has. Adds what it finds
    /// to `latest`.
    ///
    /// Without recursion, like [`Commits::nearest`].
    fn latest(
        &mut self,
        commit: &str,
        latest: &mut HashMap<String, Option<usize>>,
    ) -> Option<usize> {
        // The commits on the way from `commit`, each with its parents that are left to look at and
        // the greatest position so far. The first entry only stands for whoever asks.
        let mut path = vec![(None, vec![commit.to_string()].into_iter(), None)];
        loop {
            let (_, parents, greatest) = path.last_mut()?;
            if let Some(parent) = parents.next() {
                if let Some(&known) = latest.get(&parent) {
                    *greatest = known.max(*greatest);
                } else if self.nearest.get(&parent) != Some(&None) {
                    // From the start, so that even a cycle in damaged metadata ends.
                    latest.insert(parent.clone(), None);
                    let parents = self.parents(&parent).unwrap_or_default().into_iter();
                    path.push((Some(parent), parents, None));
                }
                // Else it leads to no run at all.
                continue;
            }
            let (commit, _, found) = path.pop()?;
            let Some(commit) = commit else {
                return found;
            };
            latest.insert(commit, found);
            if let Some((_, _, greatest)) = path.last_mut() {
                *greatest = found.max(*greatest);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run of `commit` whose parents are `parents`, separated by spaces, and whether it is in the
    /// history.
    struct Spec(&'static str, &'static str, bool);

    fn on_main(commit: &'static str, parents: &'static str) -> Spec {
        Spec(commit, parents, true)
    }

    /// A run outside the history. It is a `diff` run on the main branch, which only matters for
    /// [`Lineage::follows`].
    fn other(commit: &'static str, parents: &'static str) -> Spec {
        Spec(commit, parents, false)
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
            .map(|(&Spec(commit, _, in_history), parents)| Node {
                commit,
                parents,
                in_history,
                main_diff: !in_history,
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
        let runs = [on_main("a", ""), on_main("b", "a"), on_main("c", "b")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(0), Some(1)]);
        assert_eq!(found.order, [0, 1, 2]);
    }

    #[test]
    fn commits_without_a_run_are_passed_over() {
        let runs = [on_main("a", ""), on_main("b", "a"), on_main("d", "c")];

        let found = with(&runs, &[("c", "a")]);

        assert_eq!(found.base, [None, Some(0), Some(0)]);
    }

    #[test]
    fn every_push_of_a_pull_request_continues_the_commit_of_main_it_started_from() {
        let runs = [
            on_main("a", ""),
            other("s1", "a"),
            on_main("m1", "a"),
            other("s2", "s1"),
            on_main("m2", "m1"),
        ];
        let repository = [("s1", "a")];

        assert_eq!(
            with(&runs, &repository).base,
            [None, Some(0), Some(0), Some(0), Some(2)]
        );
    }

    #[test]
    fn a_merge_continues_its_first_parent() {
        let runs = [on_main("a", ""), on_main("m", "a"), on_main("s", "a")];
        let merge = |parents| on_main("merge", parents);
        let [a, m, s] = runs;

        assert_eq!(bases(&[a, m, s, merge("m s")])[3], Some(1));
        // The other parent, if the first one leads to no run.
        let runs = [on_main("s", ""), merge("m s")];
        assert_eq!(bases(&runs), [None, Some(0)]);
        // The first parent's history wins, however far back its run is.
        let runs = [on_main("a", ""), on_main("s", "a"), merge("m s")];
        assert_eq!(with(&runs, &[("m", "a")]).base[2], Some(0));
    }

    #[test]
    fn several_runs_of_a_commit_continue_each_other() {
        let runs = [
            on_main("a", ""),
            on_main("b", "a"),
            on_main("b", "a"),
            other("b", "a"),
            on_main("b", "a"),
            on_main("c", "b"),
        ];

        // The run that is not in the history and the next commit continue the last one.
        assert_eq!(
            bases(&runs),
            [None, Some(0), Some(1), Some(4), Some(2), Some(4)]
        );
    }

    #[test]
    fn a_run_outside_the_history_is_never_a_base() {
        let runs = [on_main("a", ""), other("b", "a"), on_main("c", "b")];

        assert_eq!(with(&runs, &[("b", "a")]).base, [None, Some(0), Some(0)]);
    }

    #[test]
    fn the_parents_a_run_outside_the_history_recorded_only_count_for_itself() {
        // Only `b` knows that it leads to `a`, so `c` continues what was recorded last.
        let runs = [
            on_main("a", ""),
            other("b", "a"),
            on_main("m", "a"),
            on_main("c", "b"),
        ];

        assert_eq!(bases(&runs), [None, Some(0), Some(0), Some(2)]);
    }

    #[test]
    fn an_old_commit_that_is_recorded_last_is_processed_in_its_place() {
        let runs = [on_main("a", ""), on_main("c", "b"), on_main("b", "a")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(2), Some(0)]);
        assert_eq!(found.order, [0, 2, 1]);
    }

    #[test]
    fn without_a_known_earlier_commit_the_last_run_has_to_do() {
        let runs = [
            other("p", "?"),
            on_main("a", ""),
            other("s", "?"),
            on_main("c", "?"),
        ];

        // There is none before the first run, and `s` is not in the history.
        assert_eq!(bases(&runs), [None, None, Some(1), Some(1)]);
    }

    #[test]
    fn the_last_run_does_not_make_a_cycle() {
        // `b` was ingested first, and its parent `a` can't be found from `a`'s side.
        let runs = [on_main("b", "a"), on_main("a", "?")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [Some(1), None]);
        assert_eq!(found.order, [1, 0]);
    }

    #[test]
    fn the_last_run_that_does_not_continue_it_has_to_do() {
        // `c` was recorded before its parent `b`, so `b` can't continue it, but it can continue `a`.
        let runs = [on_main("a", ""), on_main("c", "b"), on_main("b", "?")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(2), Some(0)]);
        assert_eq!(found.order, [0, 2, 1]);
        // Also if several runs continue it.
        let runs = [
            on_main("a", ""),
            on_main("c", "b"),
            on_main("d", "c"),
            on_main("b", "?"),
        ];
        assert_eq!(bases(&runs), [None, Some(3), Some(1), Some(0)]);
    }

    #[test]
    fn the_repository_wins_over_the_recorded_parents() {
        let runs = [on_main("a", ""), on_main("b", ""), on_main("c", "a")];

        assert_eq!(with(&runs, &[("c", "b")]).base[2], Some(1));
    }

    #[test]
    fn a_cycle_in_recorded_parents_ends() {
        let runs = [on_main("a", "b")];

        assert_eq!(with(&runs, &[("b", "c"), ("c", "b")]).base, [None]);
    }

    #[test]
    fn runs_that_continue_each_other_in_a_cycle_are_an_error() {
        // `r` continues nothing, `d` leads into the cycle, and `e` has only the run before.
        let runs = [
            on_main("r", ""),
            on_main("d", "c"),
            on_main("a", "c"),
            on_main("b", "a"),
            on_main("c", "b"),
            on_main("e", "?"),
        ];
        assert_eq!(try_with(&runs, &[]).unwrap_err(), Cycle(vec![4, 3, 2]));

        // Also if only the repository says so, or a commit is its own parent.
        let runs = [on_main("a", ""), on_main("b", "a")];
        let error = try_with(&runs, &[("a", "x"), ("x", "b")]).unwrap_err();
        assert_eq!(error, Cycle(vec![0, 1]));
        let error = try_with(&[on_main("a", "a")], &[]).unwrap_err();
        assert_eq!(error, Cycle(vec![0]));
    }

    #[test]
    fn a_base_that_no_parent_leads_to_is_guessed() {
        let runs = [
            on_main("c", "b"),
            other("a", ""),
            on_main("b", "a"),
            other("d", "c"),
            other("x", "?"),
        ];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [Some(2), Some(0), None, Some(0), Some(2)]);
        assert_eq!(found.guessed, [false, true, false, false, true]);
    }

    #[test]
    fn the_tip_is_the_run_that_no_run_in_the_history_continues() {
        let runs = [on_main("a", ""), on_main("c", "b"), on_main("b", "a")];
        assert_eq!(with(&runs, &[]).tip, Some(1));

        // A run outside the history doesn't continue it.
        let runs = [on_main("a", ""), other("b", "a")];
        assert_eq!(with(&runs, &[]).tip, Some(0));
        assert_eq!(with(&[other("a", "")], &[]).tip, None);
    }

    #[test]
    fn of_several_tips_the_one_recorded_last_counts() {
        let runs = [on_main("a", ""), on_main("b", "a"), on_main("c", "a")];

        assert_eq!(with(&runs, &[]).tip, Some(2));
    }

    #[test]
    fn a_commit_that_a_merge_leads_past_is_never_the_tip() {
        // `m` merges `x`, but continues `a` through the local commit `s`.
        let repository = [("s", "a"), ("m", "s y"), ("y", "x")];
        let runs = [on_main("a", ""), on_main("m", "s y"), on_main("x", "a")];

        let found = with(&runs, &repository);
        assert_eq!(found.base, [None, Some(0), Some(0)]);
        assert_eq!(found.tip, Some(1));

        // Also if it runs again once `m` is continued.
        let runs = [
            on_main("a", ""),
            on_main("x", "a"),
            on_main("m", "s y"),
            on_main("n", "m"),
            on_main("x", "a"),
        ];
        assert_eq!(with(&runs, &repository).tip, Some(3));

        // Also if no earlier commit has a run, so that the base of `x` is only a guess.
        let runs = [on_main("r", "a"), on_main("m", "r x"), on_main("x", "a")];
        let found = with(&runs, &[]);
        assert_eq!(found.base, [None, Some(0), Some(1)]);
        assert_eq!(found.guessed, [false, false, true]);
        assert_eq!(found.tip, Some(1));
        assert_eq!(found.chain, [0, 1]);
    }

    #[test]
    fn a_run_with_a_guessed_base_is_the_tip_if_no_other_run_contains_it() {
        // As in a shallow clone: nothing says that `d` comes after `b`.
        let runs = [on_main("a", ""), on_main("b", "a"), on_main("d", "c")];

        let found = with(&runs, &[]);

        assert_eq!(found.guessed, [false, false, true]);
        assert_eq!(found.tip, Some(2));
        assert_eq!(found.chain, [0, 1, 2]);
    }

    #[test]
    fn a_run_with_a_guessed_base_comes_before_the_runs_of_the_chain_that_contain_it() {
        // `m` merges `y`, but was recorded before it and its parent `x`.
        let runs = [
            on_main("a", "0"),
            on_main("m", "a y"),
            on_main("x", "0"),
            on_main("y", "x"),
            on_main("y", "x"),
            on_main("c", "y m"),
            other("d", "s m"),
        ];

        let found = with(&runs, &[("s", "y")]);

        assert_eq!(found.base[..4], [None, Some(0), Some(1), Some(2)]);
        assert_eq!(found.guessed[..4], [false, false, true, false]);
        assert_eq!(found.tip, Some(5));
        assert_eq!(found.chain, [0, 2, 3, 4, 1, 5]);
        // The `diff` run contains both `y` and `m`, and `m` is the later one.
        assert_eq!(found.base[6], Some(4));
        assert_eq!(found.follows[6], Some(1));
    }

    #[test]
    fn a_cycle_in_recorded_parents_leaves_every_run_in_the_chain_once() {
        // `x` has a guessed base, and each of `m` and `y` is an ancestor of the other.
        let runs = [
            on_main("a", "0"),
            on_main("m", "a y"),
            on_main("x", "0"),
            on_main("y", "x m"),
        ];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(0), Some(1), Some(2)]);
        let mut chain = found.chain;
        chain.sort();
        assert_eq!(chain, [0, 1, 2, 3]);
    }

    #[test]
    fn a_cycle_in_recorded_parents_leaves_a_tip() {
        // Each of `x` and `y` is an ancestor of the other, but both continue `a`.
        let runs = [on_main("a", ""), on_main("x", "a y"), on_main("y", "a x")];

        let found = with(&runs, &[]);

        assert_eq!(found.base, [None, Some(0), Some(0)]);
        assert_eq!(found.tip, Some(2));
    }

    #[test]
    fn a_diff_run_follows_the_latest_run_that_its_commit_contains() {
        // `d` merges `c`, but its first parent, the local commit `s`, leads past it.
        let repository = [("s", "a"), ("d", "s y"), ("y", "c"), ("e", "d")];
        let runs = [
            on_main("a", ""),
            on_main("c", "b"),
            on_main("b", "a"),
            other("d", "s y"),
            other("e", "d"),
            other("s", "a"),
            other("c", "b"),
        ];

        let found = with(&runs, &repository);

        assert_eq!(found.chain, [0, 2, 1]);
        assert_eq!(found.base[3..], [Some(0), Some(0), Some(0), Some(1)]);
        assert_eq!(found.follows[..3], [None; 3]);
        assert_eq!(found.follows[3..], [Some(1), Some(1), Some(0), Some(1)]);
        // Without the repository, only its own parents are known.
        let runs = [on_main("a", ""), on_main("c", "a"), other("d", "a c")];
        assert_eq!(with(&runs, &[]).follows[2], Some(1));
    }

    #[test]
    fn a_diff_run_only_follows_runs_of_the_chain() {
        // `x` was dropped from the main branch, or a merge led past it.
        let runs = [
            on_main("a", ""),
            on_main("x", "a"),
            on_main("c", "a"),
            other("d", "a x"),
            other("n", "?"),
        ];

        let found = with(&runs, &[]);

        assert_eq!(found.chain, [0, 2]);
        assert_eq!(found.follows[3..], [Some(0), None]);
    }

    #[test]
    fn a_cycle_ends_when_looking_for_the_run_that_a_diff_run_follows() {
        let runs = [on_main("a", ""), other("d", "a x")];

        let found = with(&runs, &[("x", "y"), ("y", "x a")]);

        assert_eq!(found.follows, [None, Some(0)]);
    }

    #[test]
    fn the_head_is_the_tip_or_the_diff_run_after_it() {
        let linear = [on_main("a", ""), on_main("b", "a")];
        assert_eq!(with(&linear, &[]).head, Some(1));
        assert_eq!(with(&[other("a", "")], &[]).head, None);

        let [a, b] = linear;
        let runs = [a, b, other("c", "b")];
        assert_eq!(with(&runs, &[]).head, Some(2));

        // Recorded before the tip, but of a later commit.
        let runs = [on_main("a", ""), other("c", "b"), on_main("b", "a")];
        assert_eq!(with(&runs, &[("c", "b")]).head, Some(1));
        // If the repository doesn't have it, nothing says that it is the later one.
        assert_eq!(with(&runs, &[]).head, Some(2));
    }

    #[test]
    fn the_head_is_never_before_another_diff_run_after_the_tip() {
        // `d` is ingested before `c`, whose commit it contains.
        let runs = [on_main("a", ""), other("d", "c"), other("c", "a")];
        let repository = [("c", "a"), ("d", "c")];
        assert_eq!(with(&runs, &repository).head, Some(1));

        // Neither contains the other: the one recorded last.
        let runs = [on_main("a", ""), other("x", "a"), other("y", "a")];
        assert_eq!(with(&runs, &[]).head, Some(2));
        let runs = [on_main("a", ""), other("y", "a"), other("x", "a")];
        assert_eq!(with(&runs, &[]).head, Some(2));
    }

    #[test]
    fn a_diff_run_that_is_ingested_late_is_not_the_head() {
        let runs = [on_main("a", ""), on_main("c", "b"), other("b", "a")];

        assert_eq!(with(&runs, &[("b", "a")]).head, Some(1));
    }

    #[test]
    fn a_diff_run_with_a_guessed_base_is_not_the_head() {
        // Nothing says whether `x` is older or newer than `b`.
        let runs = [on_main("b", "a"), other("x", "?")];

        let found = with(&runs, &[]);

        assert_eq!(found.guessed, [false, true]);
        assert_eq!(found.head, Some(0));
    }

    #[test]
    fn a_diff_run_of_a_merge_that_leads_past_the_tip_is_the_head() {
        // `git pull`: the first parent `s` of `m` leads to `a`, but `m` contains `b`. The merge of a
        // pull request from `main` into another branch looks the same, which is a known limitation.
        let repository = [("s", "a"), ("m", "s b"), ("b", "a")];
        let and_then = |last| [on_main("a", ""), on_main("b", "a"), other("m", "s b"), last];

        let found = with(&and_then(on_main("b", "a"))[..3], &repository);

        assert_eq!(found.base[2], Some(0));
        assert_eq!((found.tip, found.head), (Some(1), Some(2)));

        // Another run of `b` doesn't end it, but any run of a newer commit does.
        let found = with(&and_then(on_main("b", "a")), &repository);
        assert_eq!((found.tip, found.head), (Some(3), Some(2)));
        for newer in [on_main("c", "b"), other("c", "b")] {
            assert_eq!(with(&and_then(newer), &repository).head, Some(3));
        }
    }

    #[test]
    fn a_diff_run_of_a_dropped_commit_is_the_head_until_a_run_of_a_commit_it_does_not_contain() {
        // `x` was dropped from the main branch, and `c` is on `a` now.
        let runs = [on_main("a", ""), other("x", "a"), on_main("c", "a")];
        assert_eq!(with(&runs, &[]).head, Some(2));

        // If it is recorded after `c`, it isn't after the tip anyway.
        let runs = [on_main("a", ""), on_main("c", "a"), other("x", "a")];
        assert_eq!(with(&runs, &[]).head, Some(1));

        // The main branch is back at `a`, but that looks like an old commit that ran again. This is
        // a known limitation.
        let runs = [on_main("a", ""), other("x", "a"), on_main("a", "")];
        let found = with(&runs, &[("x", "a")]);
        assert_eq!((found.tip, found.head), (Some(2), Some(1)));
        // Without `x` in the repository, nothing says that it contains `a`.
        assert_eq!(with(&runs, &[]).head, Some(2));
    }

    #[test]
    fn the_commits_of_a_long_side_branch_are_read_once_for_all_diff_runs() {
        // A branch of 100,000 commits from the root `0`, merged into each of the commits with a run.
        let parents = split("m 100000");
        let diff = |commit| Node {
            commit,
            parents: &parents,
            in_history: false,
            main_diff: true,
        };
        let main = Node {
            commit: "m",
            parents: &[],
            in_history: true,
            main_diff: false,
        };
        let mut calls = 0;

        let found = lineage(&[main, diff("d"), diff("e")], |commit| {
            calls += 1;
            let commit: u32 = commit.parse().ok()?;
            Some(commit.checked_sub(1).iter().map(u32::to_string).collect())
        })
        .unwrap();

        assert_eq!(found.follows, [None, Some(0), Some(0)]);
        assert!(calls < 100_020, "{calls}");
    }

    #[test]
    fn a_long_history_does_not_overflow() {
        let mut calls = 0;
        let parents = split("99999");
        let nodes = [Node {
            commit: "100000",
            parents: &parents,
            in_history: true,
            main_diff: false,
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
