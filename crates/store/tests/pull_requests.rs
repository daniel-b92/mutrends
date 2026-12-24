//! Runs that are not part of the history, such as those of pull requests, and what happens when
//! their code is merged or reverted.

mod common;

use common::{History, Run, file, function, run};

fn main_source() -> String {
    function("f", &["a(v > 0);"])
}

/// With a mutant of a pull request.
fn pr_source() -> String {
    function("f", &["a(v > 0);", "p(v > 0);"])
}

/// Runs like `run` that are not part of the history.
fn outside(run: impl Fn() -> Run) -> [(&'static str, Run); 4] {
    [
        ("pull request", run().branch("side")),
        ("fork", run().branch("someone/project:main")),
        ("diff", run().diff()),
        ("ephemeral", run().dirty()),
    ]
}

#[test]
fn the_history_of_a_new_mutant_starts_when_main_has_it() {
    let (main, pr) = (main_source(), pr_source());
    let pushed_again = function("f", &["a(v > 0);", "p(v > 0);", "n();"]);
    let history = History::new();
    history.add(run("m0", ""), &[file("a.js", &main)]);
    history.add(run("p1", "m0").branch("side"), &[file("a.js", &pr)]);
    history.add(
        run("p2", "p1").branch("side"),
        &[file("a.js", &pushed_again)],
    );
    history.add(run("squash", "m0"), &[file("a.js", &pushed_again)]);
    history.add(run("m1", "squash"), &[file("a.js", &pushed_again)]);

    let db = history.rebuild();

    let old = db.mutants(0, "a.js", &main)["a(v > 0);"];
    for (run, source) in [(1, &pr), (2, &pushed_again), (3, &pushed_again)] {
        let mutants = db.mutants(run, "a.js", source);
        assert_eq!(mutants["a(v > 0);"], old, "run {run}");
        assert!(db.is_new(run, mutants["p(v > 0);"]), "run {run}");
    }
    assert_eq!(db.results(4), db.results(3));
}

#[test]
fn every_push_is_compared_with_main() {
    let main = main_source();
    let without = function("f", &["n();"]);
    let history = History::new();
    history.add(run("m0", ""), &[file("a.js", &main)]);
    history.add(run("p1", "m0").branch("side"), &[file("a.js", &without)]);
    // The mutant is back, and `main` never lost it.
    history.add(run("p2", "p1").branch("side"), &[file("a.js", &main)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(0));
}

#[test]
fn runs_outside_the_history_change_no_identity_in_it() {
    let before = pr_source();
    // Without the other run, the last one starts with new mutants. The other run has the same
    // source, the same commit and a mutant that `a` could be mixed up with.
    let after = function("f", &["n(v > 0);", "a(v > 0);"]);
    let identities = |other: Option<Run>| {
        let history = History::new();
        history.add(run("1", ""), &[file("a.js", &before)]);
        let extra = other.map(|other| history.add(other, &[file("a.js", &after)]));
        history.add(run("2", "1"), &[file("a.js", &after)]);
        history.add(run("3", "2"), &[file("a.js", &before)]);
        let db = history.rebuild();
        assert_eq!(db.summary.in_history, 3);
        let runs = db.summary.runs;
        let in_history = (0..runs).filter(|&run| Some(run) != extra);
        in_history.map(|run| db.identities(run)).collect::<Vec<_>>()
    };

    let expected = identities(None);

    for parent in ["", "1"] {
        for commit in ["1", "2", "p"] {
            for (kind, other) in outside(|| run(commit, parent)) {
                assert_eq!(identities(Some(other)), expected, "{kind} of {commit}");
            }
        }
    }
}

#[test]
fn runs_outside_the_history_do_not_link_those_in_it() {
    // Without a repository, only the other run knows that `b` leads to `a`.
    let first = main_source();
    let second = function("g", &["b(v > 0);"]);
    // Only the run of `m` has its mutant, and no run has its source.
    let third = function("g", &["b(v > 0);", "n();"]);
    let last = |other: Option<Run>| {
        let history = History::new();
        history.add(run("a", ""), &[file("a.js", &first)]);
        if let Some(other) = other {
            history.add(other, &[file("a.js", &first)]);
        }
        history.add(run("m", "a"), &[file("a.js", &second)]);
        let last = history.add(run("c", "b"), &[file("a.js", &third)]);
        history.rebuild().identities(last)
    };

    let expected = last(None);

    for (kind, other) in outside(|| run("b", "a")) {
        assert_eq!(last(Some(other)), expected, "{kind}");
    }
}

#[test]
fn another_branch_can_be_the_main_one() {
    let source = main_source();
    let history = History::new();
    history.add(run("1", "").branch("trunk"), &[file("a.js", &source)]);
    history.add(run("2", "1").branch("trunk"), &[file("a.js", &source)]);
    let rebuild = |main| {
        let db = history.db_path();
        mutrends_store::rebuild(&history.archive, None, main, &db).unwrap()
    };

    let summary = rebuild("trunk");
    assert_eq!((summary.in_history, summary.mutants), (2, 1));
    // Nothing connects the runs.
    let summary = rebuild("main");
    assert_eq!((summary.in_history, summary.mutants), (0, 2));
}

#[test]
fn a_reverted_deletion_brings_the_old_identities_back() {
    let both = pr_source();
    let one = main_source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &both)]);
    history.add(run("2", "1"), &[file("a.js", &one)]);
    // Also for the pull request with the revert, before `main` has it.
    history.add(run("p", "2").branch("side"), &[file("a.js", &both)]);
    history.add(run("3", "2"), &[file("a.js", &both)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(0));
    assert_eq!(db.results(3), db.results(0));
}

#[test]
fn a_reverted_change_brings_the_old_identity_back() {
    let first = function("f", &["x(); a(v > 0);"]);
    let changed = function("f", &["y(); a(v > 0);"]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &first)]);
    history.add(run("2", "1"), &[file("a.js", &changed)]);
    history.add(run("3", "2"), &[file("a.js", &first)]);

    let db = history.rebuild();

    let new = db.mutants(1, "a.js", &changed)["y(); a(v > 0);"];
    assert!(db.is_new(1, new));
    assert_eq!(db.results(2), db.results(0));
}

#[test]
fn the_base_wins_over_an_earlier_run_with_the_same_source() {
    // The last run has the source of the first one, but the mutant in between is another one.
    let first = function("f", &["x();", "a(v > 0);"]);
    let without = function("f", &["x();"]);
    let other = function("f", &["y();", "a(v > 0);"]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &first)]);
    history.add(run("2", "1"), &[file("a.js", &without)]);
    history.add(run("3", "2"), &[file("a.js", &other)]);
    history.add(run("4", "3"), &[file("a.js", &first)]);

    let db = history.rebuild();

    assert_ne!(db.results(2), db.results(0));
    assert_eq!(db.results(3), db.results(2));
}

#[test]
fn a_mutant_that_a_partial_run_leaves_out_is_not_found_by_the_source() {
    // The first of two identical mutants stays while the other one goes, and then a line comes in
    // above it. From there back to the first source, the diff takes it for the second one.
    let two = function("f", &["a(v > 0);", "a(v > 0);"]);
    let one = function("f", &["a(v > 0);"]);
    let below = function("f", &["n();", "a(v > 0);"]);
    // The report of `two` without its second mutant.
    let mut first_only = common::report(&[file("a.js", &two)]);
    let mutants = &mut first_only["files"]["a.js"]["mutants"];
    mutants.as_array_mut().unwrap().truncate(1);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &two)]);
    history.add(run("2", "1"), &[file("a.js", &one)]);
    history.add(run("3", "2"), &[file("a.js", &below)]);
    history.add(run("full", "3").branch("side"), &[file("a.js", &two)]);
    let partial = run("partial", "3").branch("side").diff();
    history.add_report(partial, first_only.to_string().as_bytes());

    let db = history.rebuild();

    let mutant = |run, line| db.results(run)[&("a.js".to_string(), line)];
    let stayed = mutant(0, 2);
    assert_eq!([mutant(1, 2), mutant(2, 3), mutant(3, 3)], [stayed; 3]);
    // By the source, the mutant on the first line would be the one that is now on the second line.
    assert!(db.is_new(3, mutant(3, 2)));
    assert!(db.is_new(4, mutant(4, 2)));
}
