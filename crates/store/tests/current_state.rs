//! What a rebuild says holds now: the table `current_state`.

mod common;

use std::collections::BTreeMap;
use std::fs;
use std::path::Path;

use common::{Db, History, Run, file, function, run, some};
use mutrends_ingest::report::MutantStatus;

const A: &str = "a(v > 0);";
const B: &str = "b(v > 0);";

/// Two mutants, on lines 2 and 3.
fn source() -> String {
    function("f", &[A, B])
}

/// What holds for each mutant of a source in `a.js`, by its line.
fn current(db: &Db) -> Vec<(i64, String, Option<usize>)> {
    db.current()
        .into_iter()
        .map(|((path, line), (status, tested))| {
            assert_eq!(path, "a.js");
            (line, status, tested)
        })
        .collect()
}

fn holds(line: i64, status: &str, tested: Option<usize>) -> (i64, String, Option<usize>) {
    (line, status.to_string(), tested)
}

#[test]
fn a_diff_run_only_changes_what_it_has() {
    let source = source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    let diff = some("a.js", &source, &[A]).status(A, "Killed");
    history.add(run("2", "1").diff(), &[diff]);

    let db = history.rebuild();

    assert_eq!(
        current(&db),
        [holds(2, "Killed", Some(1)), holds(3, "Survived", Some(0))]
    );
    assert_eq!(
        db.summary.current,
        BTreeMap::from([(MutantStatus::Killed, 1), (MutantStatus::Survived, 1)])
    );
    assert_eq!(db.summary.never_tested, 0);
}

#[test]
fn a_reused_result_is_no_observation() {
    let source = source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source).status(A, "Killed")]);
    let reused = file("a.js", &source)
        .reused(A, "Survived")
        .reused(B, "Survived");
    history.add(run("2", "1").incremental(), &[reused]);

    let db = history.rebuild();

    assert_eq!(db.summary.reused, 2);
    assert_eq!(
        current(&db),
        [holds(2, "Killed", Some(0)), holds(3, "Survived", Some(0))]
    );
    // The last run has both, so its results say where they are now.
    let reported: i64 = db
        .connection
        .query_row(
            "SELECT count(*) FROM current_state WHERE reported_run_id = 2",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(reported, 2);
}

#[test]
fn a_mutant_with_only_reused_results_was_never_tested() {
    let source = function("f", &[A]);
    let history = History::new();
    let reused = file("a.js", &source).reused(A, "Killed");
    history.add(run("1", "").incremental(), &[reused]);

    let db = history.rebuild();

    assert_eq!(current(&db), [holds(2, "Killed", None)]);
    assert_eq!(db.summary.never_tested, 1);
}

#[test]
fn a_diff_run_that_is_ingested_late_does_not_override_a_later_run() {
    let source = source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    history.add(run("3", "2"), &[file("a.js", &source)]);
    let diff = file("a.js", &source).status(A, "Killed");
    history.add(run("2", "1").diff(), &[diff]);

    let db = history.rebuild();

    assert_eq!(current(&db)[0], holds(2, "Survived", Some(1)));
}

#[test]
fn a_diff_run_of_a_commit_before_all_others_does_not_override_them() {
    let source = source();
    let history = History::new();
    history.add(run("5", "4"), &[file("a.js", &source)]);
    // No earlier commit has a run, so it is compared with the one of commit 5.
    let diff = file("a.js", &source).status(A, "Killed");
    history.add(run("3", "2").diff(), &[diff]);

    let db = history.rebuild();

    assert_eq!(
        current(&db),
        [holds(2, "Survived", Some(0)), holds(3, "Survived", Some(0))]
    );
}

#[test]
fn a_run_of_a_commit_that_a_merge_leads_past_does_not_replace_the_state() {
    let before = function("f", &[A]);
    let merged = source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &before)]);
    // The first parent of the merge leads past commit 2, whose run ends later.
    let killed = file("a.js", &merged).status(A, "Killed");
    history.add(run("m", "1 2"), &[killed]);
    history.add(run("2", "1"), &[file("a.js", &before)]);

    let expected = [holds(2, "Killed", Some(1)), holds(3, "Survived", Some(1))];
    assert_eq!(current(&history.rebuild()), expected);

    // Also if it runs again after the merge is continued.
    let killed = file("a.js", &merged).status(A, "Killed");
    history.add(run("3", "m"), &[killed]);
    history.add(run("2", "1"), &[file("a.js", &before)]);

    let expected = [holds(2, "Killed", Some(3)), holds(3, "Survived", Some(3))];
    assert_eq!(current(&history.rebuild()), expected);
}

#[test]
fn a_first_run_of_a_merged_commit_does_not_replace_the_state_without_an_earlier_run() {
    let source = function("f", &[A]);
    let history = History::new();
    // Commit 0 has no run, so the last run is compared with the one of the merge.
    history.add(run("1", "0"), &[file("a.js", &source)]);
    let killed = file("a.js", &source).status(A, "Killed");
    history.add(run("m", "1 2"), &[killed]);
    history.add(run("2", "0"), &[file("a.js", &source)]);

    let expected = [holds(2, "Killed", Some(1))];
    assert_eq!(current(&history.rebuild()), expected);
}

#[test]
fn a_late_run_of_a_merged_commit_does_not_override_the_merge_once_it_is_continued() {
    let source = function("f", &[A]);
    let killed = || file("a.js", &source).status(A, "Killed");
    let history = History::new();
    // Commit 0 has no run, so the run of commit 2 is compared with the one of the merge.
    history.add(run("1", "0"), &[file("a.js", &source)]);
    history.add(run("m", "1 2"), &[killed()]);
    history.add(run("2", "0"), &[file("a.js", &source)]);
    // Continues commit 2, and through that the merge.
    let reused = file("a.js", &source).reused(A, "Killed");
    history.add(run("c", "2 m").incremental(), &[reused]);

    assert_eq!(current(&history.rebuild()), [holds(2, "Killed", Some(1))]);
}

#[test]
fn a_diff_run_of_a_merge_overrides_the_runs_that_it_contains() {
    let source = function("f", &[A]);
    let killed = || file("a.js", &source).status(A, "Killed");
    // The first parent can lead past commit 2 (`git pull`), or the other one.
    for parents in ["1 2", "2 1"] {
        let history = History::new();
        history.add(run("1", ""), &[file("a.js", &source)]);
        history.add(run("2", "1"), &[file("a.js", &source)]);
        history.add(run("m", parents).diff(), &[killed()]);

        let expected = [holds(2, "Killed", Some(2))];
        assert_eq!(current(&history.rebuild()), expected, "{parents}");
    }

    // Not those that it doesn't contain, also if it is recorded later.
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    history.add(run("2", "1"), &[file("a.js", &source)]);
    history.add(run("s", "1").diff(), &[killed()]);

    let expected = [holds(2, "Survived", Some(1))];
    assert_eq!(current(&history.rebuild()), expected);
}

#[test]
fn a_mutant_outside_the_diff_of_a_diff_run_is_not_ignored() {
    let source = function("f", &[A]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source).status(A, "Pending")]);
    let ignored = file("a.js", &source).status(A, "Ignored");
    history.add(run("2", "1").diff(), &[ignored]);

    let db = history.rebuild();

    assert_eq!(current(&db), [holds(2, "Pending", None)]);
}

#[test]
fn runs_of_the_same_commit_count_in_the_order_they_were_recorded() {
    let source = function("f", &[A]);
    let full = || (run("1", ""), "Survived");
    let diff = || (run("1", "").diff(), "Killed");
    let order = |runs: [(Run, &str); 2]| {
        let history = History::new();
        for (run, status) in runs {
            history.add(run, &[file("a.js", &source).status(A, status)]);
        }
        current(&history.rebuild())
    };

    assert_eq!(order([diff(), full()]), [holds(2, "Survived", Some(1))]);
    assert_eq!(order([full(), diff()]), [holds(2, "Killed", Some(1))]);
}

#[test]
fn a_run_without_an_outcome_keeps_the_earlier_status() {
    let source = source();
    let history = History::new();
    let killed = file("a.js", &source)
        .status(A, "Killed")
        .status(B, "Killed");
    history.add(run("1", ""), &[killed]);
    let pending = file("a.js", &source)
        .status(A, "Pending")
        .status(B, "Pending");
    history.add(run("2", "1"), &[pending]);
    // Stryker.NET reports the mutants outside its diff like that.
    let ignored = file("a.js", &source)
        .status(A, "Ignored")
        .status(B, "Ignored");
    history.add(run("3", "2").diff(), &[ignored]);

    let db = history.rebuild();

    assert_eq!(
        current(&db),
        [holds(2, "Killed", Some(0)), holds(3, "Killed", Some(0))]
    );
}

#[test]
fn a_mutant_that_a_full_run_ignores_is_ignored() {
    let source = function("f", &[A]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    history.add(run("2", "1"), &[file("a.js", &source).status(A, "Ignored")]);

    let db = history.rebuild();

    assert_eq!(current(&db), [holds(2, "Ignored", Some(1))]);
}

#[test]
fn a_mutant_that_only_a_diff_run_has_is_left_out_until_main_has_it() {
    let before = function("f", &[A]);
    let after = source();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &before)]);
    history.add(
        run("2", "1").diff(),
        &[some("a.js", &after, &[B]).status(B, "Killed")],
    );

    let db = history.rebuild();

    assert_eq!(current(&db), [holds(2, "Survived", Some(0))]);

    // The next run takes the result over, which is no observation. It is of a later commit: one of
    // the same commit would be what the `diff` run is compared with.
    let reused = file("a.js", &after).reused(B, "Killed");
    history.add(run("3", "2").incremental(), &[reused]);

    // Windows doesn't let a database that is open be replaced.
    drop(db);
    let db = history.rebuild();

    assert_eq!(
        current(&db),
        [holds(2, "Survived", Some(2)), holds(3, "Killed", None)]
    );
}

#[test]
fn runs_that_do_not_count_change_nothing() {
    let source = source();
    let state = |other: Option<Run>| {
        let history = History::new();
        history.add(run("1", ""), &[file("a.js", &source)]);
        history.add(run("2", "1"), &[file("a.js", &source)]);
        if let Some(other) = other {
            let killed = file("a.js", &source)
                .status(A, "Killed")
                .status(B, "Killed");
            history.add(other, &[killed]);
        }
        current(&history.rebuild())
    };

    let expected = state(None);

    for parent in ["", "1"] {
        for commit in ["1", "2", "p"] {
            let run = || run(commit, parent);
            for (kind, other) in [
                ("pull request", run().branch("side")),
                ("diff run of a pull request", run().branch("side").diff()),
                ("fork", run().branch("someone/project:main")),
                ("ephemeral", run().dirty()),
                ("ephemeral diff run", run().dirty().diff()),
            ] {
                assert_eq!(state(Some(other)), expected, "{kind} of {commit}");
            }
        }
    }
}

#[test]
fn a_file_that_a_report_leaves_out_keeps_its_mutants() {
    let source = function("f", &[A]);
    let killed = |path| file(path, &source).status(A, "Killed");
    let history = History::new();
    history.add(
        run("1", ""),
        &[file("a.js", &source), file("b.js", &source)],
    );
    history.add(run("2", "1"), &[killed("a.js")]);

    let db = history.rebuild();

    let state = |status: &str, tested| (status.to_string(), Some(tested));
    assert_eq!(
        db.current(),
        BTreeMap::from([
            (("a.js".to_string(), 2), state("Killed", 1)),
            (("b.js".to_string(), 2), state("Survived", 0)),
        ])
    );
}

#[test]
fn the_runs_of_several_packages_and_engines_add_up() {
    let source = function("f", &[A]);
    let history = History::new();
    history.add(run("1", "").dir("one"), &[file("a.js", &source)]);
    history.add(run("1", "").dir("two"), &[file("a.js", &source)]);
    history.add(run("1", "").engine("other"), &[file("b.js", &source)]);
    history.add(run("2", "1").dir("one"), &[file("a.js", &source)]);

    let db = history.rebuild();

    let state = |tested| ("Survived".to_string(), Some(tested));
    assert_eq!(
        db.current(),
        BTreeMap::from([
            (("b.js".to_string(), 2), state(2)),
            (("one/a.js".to_string(), 2), state(3)),
            (("two/a.js".to_string(), 2), state(1)),
        ])
    );
}

#[test]
fn of_two_runs_that_nothing_continues_the_one_recorded_last_holds() {
    let source = function("f", &[A]);
    let killed = file("a.js", &source).status(A, "Killed");
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    history.add(run("2", "1"), std::slice::from_ref(&killed));
    history.add(run("3", "1"), &[file("a.js", &source)]);
    // Compared with a run that the state is not made of.
    history.add(run("2", "1").diff(), &[killed]);

    let db = history.rebuild();

    assert_eq!(current(&db), [holds(2, "Survived", Some(2))]);
}

#[test]
fn without_a_run_in_the_history_nothing_is_known() {
    let history = History::new();
    history.add(run("1", "").branch("side"), &[file("a.js", &source())]);
    history.add(run("1", "").diff(), &[file("a.js", &source())]);

    let db = history.rebuild();

    assert_eq!(current(&db), []);
    assert_eq!(db.summary.current, BTreeMap::new());
}

#[test]
fn an_incremental_run_of_stryker_keeps_the_tested_run_of_what_it_reuses() {
    let reports =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stryker-sample/reports");
    let history = History::new();
    let report = fs::read(reports.join("full.json")).unwrap();
    history.add_report(run("1", ""), &report);
    let report = fs::read(reports.join("incremental.json")).unwrap();
    history.add_report(run("2", "1").incremental(), &report);

    let db = history.rebuild();

    // How many mutants the second run reused or not, by the run that tested them.
    let tested: Vec<(bool, i64, i64)> = db
        .connection
        .prepare(
            "SELECT r.reused, c.tested_run_id, count(*) FROM current_state c
             JOIN results r ON r.run_id = 2 AND r.mutant_id = c.mutant_id
             GROUP BY 1, 2 ORDER BY 1, 2",
        )
        .unwrap()
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(db.summary.current.values().sum::<usize>(), 62);
    assert_eq!(db.summary.never_tested, 0);
    assert_eq!(db.summary.reused, 46);
    assert_eq!(tested, [(false, 2, 16), (true, 1, 46)]);
}
