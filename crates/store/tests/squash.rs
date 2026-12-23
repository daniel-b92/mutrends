//! Histories after squash merges, rebases and reverts, where the commits of the runs don't lead
//! to each other.

mod common;

use common::{File, History, file, function, run, some};

fn main_source() -> String {
    function("f", &["a(v > 0);"])
}

/// With a mutant of a pull request.
fn pr_source() -> String {
    function("f", &["a(v > 0);", "p(v > 0);"])
}

fn other(source: &str) -> File {
    file("other.js", source)
}

#[test]
fn a_squashed_pull_request_keeps_the_identity_of_its_new_mutants() {
    let main = main_source();
    let unchanged = other("const x = 1;\n");
    let changed = other("const x = 2;\n");
    for (main_moves_on, partial) in [(false, false), (true, false), (false, true), (true, true)] {
        // A partial run would take a new mutant that is identical to one it did not test for
        // that one, see the known limitations. So the new one of the diff run is another one.
        let (pr, added) = if partial {
            let added = "w(v > 0, 1);";
            (main_source() + &function("g", &[added]), added)
        } else {
            (pr_source(), "p(v > 0);")
        };
        let history = History::new();
        history.add(run("m0", ""), &[file("a.js", &main), unchanged.clone()]);
        let pull_request = run("p", "m0").branch("side");
        let in_pr = if partial {
            history.add(pull_request.diff(), &[some("a.js", &pr, &[added])])
        } else {
            history.add(pull_request, &[file("a.js", &pr), unchanged.clone()])
        };
        let (parent, others) = if main_moves_on {
            history.add(run("m1", "m0"), &[file("a.js", &main), changed.clone()]);
            ("m1", &changed)
        } else {
            ("m0", &unchanged)
        };
        let squashed = history.add(run("s", parent), &[file("a.js", &pr), others.clone()]);

        let db = history.rebuild();

        let case = format!("main moves on: {main_moves_on}, partial: {partial}");
        let first = db.mutants(0, "a.js", &main)["a(v > 0);"];
        let new = db.mutants(in_pr, "a.js", &pr)[added];
        let squashed = db.mutants(squashed, "a.js", &pr);
        assert_ne!(new, first, "{case}");
        assert_eq!(squashed["a(v > 0);"], first, "{case}");
        assert_eq!(squashed[added], new, "{case}");
    }
}

#[test]
fn new_mutants_start_over_if_main_changed_the_file_since_the_pull_request() {
    let (main, pr) = (main_source(), pr_source());
    let moved_on = function("f", &["a(v > 0);", "n();"]);
    let squashed = function("f", &["a(v > 0);", "p(v > 0);", "n();"]);
    let history = History::new();
    history.add(run("m0", ""), &[file("a.js", &main)]);
    history.add(run("p", "m0").branch("side"), &[file("a.js", &pr)]);
    history.add(run("m1", "m0"), &[file("a.js", &moved_on)]);
    history.add(run("s", "m1"), &[file("a.js", &squashed)]);

    let db = history.rebuild();

    let results = db.mutants(3, "a.js", &squashed);
    assert_eq!(
        results["a(v > 0);"],
        db.mutants(0, "a.js", &main)["a(v > 0);"]
    );
    assert!(db.is_new(3, results["p(v > 0);"]));
}

#[test]
fn pushes_that_share_only_main_keep_the_identity_of_new_mutants() {
    // As with GitHub's merge commits, or a rebased branch.
    let (main, pr) = (main_source(), pr_source());
    let pushed_again = function("f", &["a(v > 0);", "p(v > 0);", "n();"]);
    for second in [&pr, &pushed_again] {
        let history = History::new();
        history.add(run("m0", ""), &[file("a.js", &main)]);
        history.add(run("x1", "m0 p1").branch("side"), &[file("a.js", &pr)]);
        history.add(run("x2", "m0 p2").branch("side"), &[file("a.js", second)]);

        let db = history.rebuild();

        assert_eq!(db.summary.mutants, 2);
        assert_eq!(db.mutants(2, "a.js", second), db.mutants(1, "a.js", &pr));
    }
}

#[test]
fn pushes_of_two_packages_keep_the_identity_of_new_mutants() {
    let (main, pr) = (main_source(), pr_source());
    let pushed_again = function("f", &["a(v > 0);", "p(v > 0);", "n();"]);
    let history = History::new();
    for package in ["a", "b"] {
        history.add(run("m0", "").dir(package), &[file("x.js", &main)]);
    }
    for (commit, parents, source) in [("x1", "m0 p1", &pr), ("x2", "m0 p2", &pushed_again)] {
        for package in ["a", "b"] {
            let run = run(commit, parents).branch("side").dir(package);
            history.add(run, &[file("x.js", source)]);
        }
    }

    let db = history.rebuild();

    assert_eq!(db.summary.mutants, 4);
    for (first, package) in [(2, "a"), (3, "b")] {
        let path = format!("{package}/x.js");
        assert_eq!(
            db.mutants(first + 2, &path, &pushed_again),
            db.mutants(first, &path, &pr)
        );
    }
}

#[test]
fn the_squashed_commit_may_be_recorded_before_the_pull_request() {
    let (main, pr) = (main_source(), pr_source());
    let history = History::new();
    history.add(run("m0", ""), &[file("a.js", &main)]);
    history.add(run("s", "m0"), &[file("a.js", &pr)]);
    history.add(run("p", "m0").branch("side"), &[file("a.js", &pr)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(1));
    assert_eq!(db.summary.mutants, 2);
}

#[test]
fn the_base_wins_over_a_run_with_the_same_source() {
    let before = two_lines("f", "x(); a(v > 0);");
    let after = two_lines("f", "n(); x(); a(v > 0);");
    let history = History::new();
    history.add(run("other", "").branch("other"), &[file("a.js", &after)]);
    history.add(run("1", ""), &[file("a.js", &before)]);
    history.add(run("2", "1"), &[file("a.js", &after)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(1));
    assert_ne!(db.results(2), db.results(0));
}

fn two_lines(name: &str, line: &str) -> String {
    function(name, &[line])
}

#[test]
fn a_mutant_the_run_carries_along_is_not_found_elsewhere() {
    let start = two_lines("f", "x(); a(v > 0);");
    let renamed = two_lines("g", "x(); a(v > 0);");
    let rewritten = two_lines("g", "y(); if (v > 0) z();");
    for diff in [false, true] {
        let history = History::new();
        history.add(run("1", ""), &[file("a.js", &start)]);
        // Over two steps, the mutant is followed into `rewritten`.
        history.add(run("s1", "1").branch("side"), &[file("a.js", &renamed)]);
        history.add(run("s2", "s1").branch("side"), &[file("a.js", &rewritten)]);
        // In one step, it isn't.
        let direct = run("2", "1");
        let direct = if diff { direct.diff() } else { direct };
        history.add(direct, &[file("a.js", &rewritten)]);

        let db = history.rebuild();

        let followed = db.results(2);
        assert_eq!(followed.values().next(), db.results(0).values().next());
        // A partial run keeps the old mutant, which may still be there, so this is another one.
        assert_eq!(db.results(3) == followed, !diff, "diff: {diff}");
    }
}

#[test]
fn a_reverted_deletion_brings_the_old_identities_back() {
    let both = pr_source();
    let one = main_source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &both)]);
    history.add(run("2", "1"), &[file("a.js", &one)]);
    history.add(run("3", "2"), &[file("a.js", &both)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(0));
}
