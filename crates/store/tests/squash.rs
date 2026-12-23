//! Histories after merges, squash merges, rebases and reverts, where a run's base doesn't have all
//! of its mutants.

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
fn a_rebased_branch_finds_its_mutants_in_all_versions_of_a_file() {
    let none = function("f", &[]);
    let first = function("f", &["a(v > 0);", "b(v > 0);"]);
    let second = function("f", &["x(v > 0);", "b(v > 0);"]);
    let rebased = function("f", &["x(v > 0);", "c(v > 0);", "n();"]);
    for diff in [false, true] {
        let history = History::new();
        history.add(run("m0", ""), &[file("a.js", &none)]);
        let push = |commit, parent| run(commit, parent).branch("side");
        history.add(push("p1", "m0").diff(), &[file("a.js", &first)]);
        // From here on, the branch has two versions: `b` was last seen in the first.
        history.add(
            push("p2", "p1").diff(),
            &[some("a.js", &second, &["x(v > 0);"])],
        );
        history.add(run("m1", "m0"), &[file("a.js", &none)]);
        let last = push("p3", "m1");
        let last = if diff { last.diff() } else { last };
        history.add(last, &[file("a.js", &rebased)]);

        let db = history.rebuild();

        let before = db.mutants(1, "a.js", &first);
        let after = db.mutants(4, "a.js", &rebased);
        assert_eq!(after["x(v > 0);"], before["a(v > 0);"], "diff: {diff}");
        assert_eq!(after["c(v > 0);"], before["b(v > 0);"], "diff: {diff}");
    }
}

#[test]
fn partial_pushes_of_the_same_source_do_not_mix_up_identical_mutants() {
    let main = function("f", &[]);
    // Both lines read the same, so the results are told apart by their line.
    let pr = function("f", &["if (v > 0) { a(); }", "if (v > 0) { a(); }"]);
    let all = common::report(&[file("a.js", &pr)]);
    let only = |mutant: usize| {
        let mut report = all.clone();
        let mutants = report["files"]["a.js"]["mutants"].as_array_mut().unwrap();
        *mutants = vec![mutants[mutant].clone()];
        report.to_string()
    };
    let history = History::new();
    history.add(run("m0", ""), &[file("a.js", &main)]);
    let push = |commit, parents| run(commit, parents).branch("side");
    history.add_report(push("x1", "m0 p1").diff(), only(0).as_bytes());
    history.add_report(push("x2", "m0 p2").diff(), only(1).as_bytes());
    history.add(push("x3", "m0 p3"), &[file("a.js", &pr)]);

    let db = history.rebuild();

    let line = |run, line| db.results(run)[&("a.js".to_string(), line)];
    assert_ne!(line(1, 2), line(2, 3));
    assert_eq!(line(3, 2), line(1, 2));
    assert_eq!(line(3, 3), line(2, 3));
}

#[test]
fn a_merge_commit_keeps_new_mutants_only_if_main_did_not_change_the_file() {
    // Known limitation: the run of the second parent is only found by its source.
    let (main, pr) = (main_source(), pr_source());
    let moved_on = function("f", &["a(v > 0);", "n();"]);
    let both = function("f", &["a(v > 0);", "p(v > 0);", "n();"]);
    for (on_main, merged, kept) in [(&main, &pr, true), (&moved_on, &both, false)] {
        let history = History::new();
        history.add(run("m0", ""), &[file("a.js", &main)]);
        history.add(run("p", "m0").branch("side"), &[file("a.js", &pr)]);
        history.add(run("m1", "m0"), &[file("a.js", on_main)]);
        history.add(run("merge", "m1 p"), &[file("a.js", merged)]);

        let db = history.rebuild();

        let in_pr = db.mutants(1, "a.js", &pr);
        let results = db.mutants(3, "a.js", merged);
        assert_eq!(results["a(v > 0);"], in_pr["a(v > 0);"]);
        assert_eq!(results["p(v > 0);"] == in_pr["p(v > 0);"], kept);
        assert_eq!(db.is_new(3, results["p(v > 0);"]), !kept);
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

#[test]
fn a_pull_request_can_change_which_identical_mutant_a_revert_brings_back() {
    // Known limitation: of the runs with the same source, the one processed last counts, even if
    // it is not in the history of the base.
    let (x, y) = ("x(v > 0);", "y(v > 0);");
    let both = function("f", &[x, y]);
    let second = function("f", &[y]);
    // Step by step, this is the second mutant. In one step from `both`, it is the first.
    let edited = function("f", &[x]);
    let none = function("f", &[]);
    for with_pull_request in [false, true] {
        let history = History::new();
        history.add(run("m1", ""), &[file("a.js", &both)]);
        history.add(run("m2", "m1"), &[file("a.js", &second)]);
        history.add(run("m3", "m2"), &[file("a.js", &edited)]);
        if with_pull_request {
            history.add(run("p", "m1").branch("side"), &[file("a.js", &edited)]);
        }
        history.add(run("m4", "m3"), &[file("a.js", &none)]);
        let reverted = history.add(run("m5", "m4"), &[file("a.js", &edited)]);

        let db = history.rebuild();

        let first = db.mutants(0, "a.js", &both);
        assert_eq!(db.mutants(2, "a.js", &edited)[x], first[y]);
        let expected = if with_pull_request {
            first[x]
        } else {
            first[y]
        };
        assert_eq!(db.mutants(reverted, "a.js", &edited)[x], expected);
    }
}
