//! What holds now for each mutant: which result says it, and which run tested it last. No SQL.
//!
//! See the section "Current state" in the module docs of the crate for the rules.

use std::collections::HashMap;

use mutrends_ingest::report::MutantStatus;

use crate::history::Placed;

/// What a run says about its place in time.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Node<'a> {
    pub commit: &'a str,
    pub kind: Kind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    /// Part of the history, see [`crate::lineage`].
    History,
    /// A `diff` run of a clean commit on the main branch.
    MainDiff,
    /// A pull request, another branch or an ephemeral run.
    Other,
}

/// When a run tested, as far as the current state goes. Later is greater.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    /// The position in the chain of the commit of the run, or of its base for a `diff` run.
    commit: usize,
    /// Whether this is a `diff` run of a commit after that one.
    after: bool,
    /// The position in the archive.
    recorded: usize,
}

#[derive(Debug, Clone, Copy)]
struct Counted {
    key: Key,
    diff: bool,
}

/// Which runs the current state is made of, and in which order. All of it is known before any
/// report is read.
#[derive(Debug)]
pub(crate) struct Timeline {
    tip: Option<usize>,
    /// For each run, `None` if it doesn't count.
    runs: Vec<Option<Counted>>,
}

impl Timeline {
    /// The timeline of `runs`, which are in the order they were recorded in. `base` is that of
    /// [`crate::lineage`].
    pub(crate) fn new(runs: &[Node], base: &[Option<usize>]) -> Self {
        let in_history = |run: usize| runs[run].kind == Kind::History;
        let mut continued = vec![false; runs.len()];
        for (run, base) in base.iter().enumerate() {
            if let Some(base) = *base
                && in_history(run)
            {
                continued[base] = true;
            }
        }
        let tip = (0..runs.len())
            .rev()
            .find(|&run| in_history(run) && !continued[run]);

        // The tip, its base, the base of that and so on, the earliest first.
        let mut chain: Vec<usize> = std::iter::successors(tip, |&run| base[run]).collect();
        chain.reverse();
        // The runs of a commit follow each other in the chain.
        let mut commits = HashMap::new();
        let mut counted = vec![None; runs.len()];
        for (position, &run) in chain.iter().enumerate() {
            let commit = *commits.entry(runs[run].commit).or_insert(position);
            counted[run] = Some(Counted {
                key: Key {
                    commit,
                    after: false,
                    recorded: run,
                },
                diff: false,
            });
        }
        for (run, node) in runs.iter().enumerate() {
            if node.kind != Kind::MainDiff {
                continue;
            }
            // A base is in the history, so if it counts, it is in the chain.
            let Some((base, of_base)) = base[run].and_then(|base| Some((base, counted[base]?)))
            else {
                continue;
            };
            counted[run] = Some(Counted {
                key: Key {
                    commit: of_base.key.commit,
                    after: node.commit != runs[base].commit,
                    recorded: run,
                },
                diff: true,
            });
        }
        Self { tip, runs: counted }
    }

    /// The run in the history that the current state is the one after.
    pub(crate) fn tip(&self) -> Option<usize> {
        self.tip
    }
}

/// How much a result says. Higher wins.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Rank {
    /// The run has no outcome for the mutant.
    Untested,
    /// The run took the result over from an earlier one.
    Reused,
    Observed,
}

impl Rank {
    fn of(status: MutantStatus, reused: bool, diff: bool) -> Self {
        match status {
            MutantStatus::Pending => Self::Untested,
            // Stryker.NET reports every mutant outside its `--since` diff like that.
            MutantStatus::Ignored if diff => Self::Untested,
            _ if reused => Self::Reused,
            _ => Self::Observed,
        }
    }
}

/// The result that says most about a mutant.
#[derive(Debug, Clone, Copy)]
struct Best {
    rank: Rank,
    key: Key,
    run: usize,
    status: MutantStatus,
}

/// What holds for a mutant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Observation {
    pub status: MutantStatus,
    /// The run that the status is from, or `None` if no run tested it.
    pub tested: Option<usize>,
}

/// The best result so far of each mutant. The order the runs are added in doesn't matter.
#[derive(Debug)]
pub(crate) struct Observations {
    timeline: Timeline,
    /// By mutant number.
    best: Vec<Option<Best>>,
}

impl Observations {
    pub(crate) fn new(timeline: Timeline) -> Self {
        Self {
            timeline,
            best: Vec::new(),
        }
    }

    /// Takes the results of the run at position `run`, if it counts.
    pub(crate) fn add(&mut self, run: usize, placed: &Placed) {
        for result in placed.files.iter().flat_map(|file| &file.results) {
            self.observe(run, result.mutant, result.status, result.reused);
        }
    }

    fn observe(&mut self, run: usize, mutant: usize, status: MutantStatus, reused: bool) {
        let Some(Counted { key, diff }) = self.timeline.runs[run] else {
            return;
        };
        let rank = Rank::of(status, reused, diff);
        if self.best.len() <= mutant {
            self.best.resize(mutant + 1, None);
        }
        let best = &mut self.best[mutant];
        if best.is_none_or(|best| (rank, key) > (best.rank, best.key)) {
            *best = Some(Best {
                rank,
                key,
                run,
                status,
            });
        }
    }

    /// What holds for `mutant`, if a run that counts has it.
    pub(crate) fn get(&self, mutant: usize) -> Option<Observation> {
        let best = self.best.get(mutant).copied().flatten()?;
        Some(Observation {
            status: best.status,
            tested: (best.rank == Rank::Observed).then_some(best.run),
        })
    }
}

#[cfg(test)]
mod tests {
    use MutantStatus::{Ignored, Killed, NoCoverage, Pending, Survived};

    use super::*;

    fn history(commit: &str) -> Node<'_> {
        Node {
            commit,
            kind: Kind::History,
        }
    }

    fn diff(commit: &str) -> Node<'_> {
        Node {
            commit,
            kind: Kind::MainDiff,
        }
    }

    fn other(commit: &str) -> Node<'_> {
        Node {
            commit,
            kind: Kind::Other,
        }
    }

    /// The runs that count, the earliest first.
    fn counted(timeline: &Timeline) -> Vec<usize> {
        let mut runs: Vec<_> = timeline
            .runs
            .iter()
            .enumerate()
            .filter_map(|(run, counted)| Some((counted.as_ref()?.key, run)))
            .collect();
        runs.sort();
        runs.into_iter().map(|(_, run)| run).collect()
    }

    #[test]
    fn the_tip_is_the_run_that_no_run_in_the_history_continues() {
        let runs = [history("a"), history("c"), history("b")];

        let timeline = Timeline::new(&runs, &[None, Some(2), Some(0)]);

        assert_eq!(timeline.tip(), Some(1));
        assert_eq!(counted(&timeline), [0, 2, 1]);

        // A run outside the history doesn't continue it.
        let runs = [history("a"), diff("b"), other("b")];
        let timeline = Timeline::new(&runs, &[None, Some(0), Some(0)]);
        assert_eq!(timeline.tip(), Some(0));
    }

    #[test]
    fn of_several_tips_the_one_recorded_last_counts() {
        let runs = [history("a"), history("b"), history("c")];

        let timeline = Timeline::new(&runs, &[None, Some(0), Some(0)]);

        assert_eq!(timeline.tip(), Some(2));
        assert_eq!(counted(&timeline), [0, 2]);
    }

    #[test]
    fn without_a_run_in_the_history_none_counts() {
        let runs = [diff("a"), other("b")];

        let timeline = Timeline::new(&runs, &[None, None]);

        assert_eq!(timeline.tip(), None);
        assert_eq!(counted(&timeline), [0; 0]);
    }

    #[test]
    fn only_diff_runs_of_the_main_branch_count_beside_the_chain() {
        let runs = [history("a"), diff("b"), other("b"), diff("c"), history("d")];
        // The second `diff` run is compared with a run that is not in the chain.
        let base = [None, Some(0), Some(0), None, Some(0)];

        let timeline = Timeline::new(&runs, &base);

        assert_eq!(counted(&timeline), [0, 1, 4]);
    }

    #[test]
    fn a_diff_run_follows_the_runs_of_its_base_commit_and_precedes_the_next_one() {
        // All recorded after the full runs.
        let runs = [
            history("a"),
            history("c"),
            diff("b"),
            diff("a"),
            history("a"),
        ];
        let base = [None, Some(4), Some(4), Some(4), Some(0)];

        let timeline = Timeline::new(&runs, &base);

        // The `diff` run of `a` itself counts in the order it was recorded in, that of `b` after all
        // runs of `a`.
        assert_eq!(counted(&timeline), [0, 3, 4, 2, 1]);
    }

    /// What holds for a mutant with these results of the runs `a`, a `diff` run of `b` and `c`.
    fn holds(results: &[(usize, MutantStatus, bool)]) -> Option<(MutantStatus, Option<usize>)> {
        let runs = [history("a"), diff("b"), history("c")];
        let timeline = Timeline::new(&runs, &[None, Some(0), Some(0)]);
        let mut observations = Observations::new(timeline);
        for &(run, status, reused) in results {
            observations.observe(run, 3, status, reused);
        }
        let found = observations.get(3)?;
        Some((found.status, found.tested))
    }

    #[test]
    fn the_latest_observed_result_wins_in_any_order() {
        let results = [
            (0, Killed, false),
            (1, Survived, false),
            (2, NoCoverage, false),
        ];

        for (i, j, k) in [(0, 1, 2), (2, 1, 0), (1, 2, 0)] {
            let results = [results[i], results[j], results[k]];
            assert_eq!(holds(&results), Some((NoCoverage, Some(2))));
        }
        assert_eq!(holds(&results[..2]), Some((Survived, Some(1))));
        assert_eq!(holds(&[]), None);
    }

    #[test]
    fn a_reused_result_is_no_observation() {
        let observed = (0, Killed, false);
        let reused = (2, Survived, true);

        assert_eq!(holds(&[observed, reused]), Some((Killed, Some(0))));
        assert_eq!(holds(&[reused]), Some((Survived, None)));
    }

    #[test]
    fn an_untested_result_says_least() {
        let reused = (0, Killed, true);

        assert_eq!(holds(&[reused, (2, Pending, false)]), Some((Killed, None)));
        assert_eq!(holds(&[reused, (1, Ignored, false)]), Some((Killed, None)));
        assert_eq!(holds(&[(2, Pending, false)]), Some((Pending, None)));
        // Only in a `diff` run.
        assert_eq!(
            holds(&[reused, (2, Ignored, false)]),
            Some((Ignored, Some(2)))
        );
    }
}
