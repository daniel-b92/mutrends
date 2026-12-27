//! Which results belong to the same mutant.

mod common;

use common::{History, file, function, run, some};

/// Two mutants in a function, told apart by their lines.
fn two() -> String {
    function("f", &["a(v > 0);", "b(v > 0);"])
}

#[test]
fn an_identical_mutant_inserted_above_does_not_take_the_history() {
    let before = function("f", &["if (v > 0) { a(); }"]);
    let after = function("f", &["if (v > 0) { n(); }", "if (v > 0) { a(); }"]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &before)]);
    history.add(run("2", "1"), &[file("a.js", &after)]);

    let db = history.rebuild();

    let old = db.mutants(0, "a.js", &before)["if (v > 0) { a(); }"];
    let new = db.mutants(1, "a.js", &after);
    assert_eq!(new["if (v > 0) { a(); }"], old);
    assert!(db.is_new(1, new["if (v > 0) { n(); }"]));
    // The new one has the `id` the old one had, so the `id` would have mixed them up.
    let fingerprint = |mutant: i64| -> Vec<u8> {
        let sql = "SELECT fingerprint FROM mutants WHERE id = ?1";
        db.connection
            .query_row(sql, [mutant], |row| row.get(0))
            .unwrap()
    };
    assert_eq!(fingerprint(new["if (v > 0) { n(); }"]), fingerprint(old));
}

#[test]
fn code_deleted_on_a_branch_keeps_its_history_on_main() {
    let both = two();
    let one = function("f", &["a(v > 0);"]);
    let history = History::new();
    history.add(run("m1", ""), &[file("a.js", &both)]);
    history.add(run("s", "m1").branch("side"), &[file("a.js", &one)]);
    history.add(run("m2", "m1"), &[file("a.js", &both)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(0));
    assert_eq!(db.summary.mutants, 2);
    assert_eq!(db.summary.seen_before(), 3);
}

#[test]
fn what_a_partial_run_leaves_out_keeps_its_history() {
    let same = two();
    let changed = function("f", &["a(v > 0);", "b(v > 0);", "c(v > 0);"]);
    for (source, reported) in [(&same, "b(v > 0);"), (&changed, "a(v > 0);")] {
        let history = History::new();
        history.add(run("1", ""), &[file("a.js", &same)]);
        history.add(run("2", "1").diff(), &[some("a.js", source, &[reported])]);
        history.add(run("3", "2"), &[file("a.js", source)]);

        let db = history.rebuild();

        let first = db.mutants(0, "a.js", &same);
        let partial = db.mutants(1, "a.js", source);
        let full = db.mutants(2, "a.js", source);
        assert_eq!(full["a(v > 0);"], first["a(v > 0);"]);
        assert_eq!(full["b(v > 0);"], first["b(v > 0);"]);
        assert_eq!(full[reported], partial[reported]);
        assert_eq!(db.summary.mutants, full.len());
    }
}

#[test]
fn a_partial_run_with_the_second_of_two_identical_mutants_does_not_take_the_first() {
    // Both lines read the same, so the results are told apart by their line.
    let source = function("f", &["if (v > 0) { a(); }", "if (v > 0) { a(); }"]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    let mut second = common::report(&[file("a.js", &source)]);
    second["files"]["a.js"]["mutants"]
        .as_array_mut()
        .unwrap()
        .remove(0);
    history.add_report(run("2", "1").diff(), second.to_string().as_bytes());
    history.add(run("3", "2"), &[file("a.js", &source)]);

    let db = history.rebuild();

    let line = |run, line| db.results(run)[&("a.js".to_string(), line)];
    assert_eq!(line(1, 3), line(0, 3));
    assert_eq!(db.results(2), db.results(0));
}

/// A report of `source` with a mutant at the start of each of these lines that inserts code, so it
/// has no text.
fn inserts(source: &str, lines: &[usize]) -> Vec<u8> {
    let mut report = common::report(&[file("a.js", source)]);
    let mutants: Vec<_> = lines
        .iter()
        .map(|line| {
            let start = serde_json::json!({ "line": line, "column": 3 });
            serde_json::json!({
                "id": line.to_string(),
                "mutatorName": "Insert",
                "replacement": "return;",
                "location": { "start": start, "end": start },
                "status": "Survived",
            })
        })
        .collect();
    report["files"]["a.js"]["mutants"] = mutants.into();
    report.to_string().into_bytes()
}

#[test]
fn a_partial_run_keeps_mutants_without_text_apart() {
    // Their `id` depends on which of them the report has.
    let source = function("f", &["a();", "b();"]);
    let history = History::new();
    history.add_report(run("1", ""), &inserts(&source, &[2, 3]));
    history.add_report(run("2", "1").diff(), &inserts(&source, &[3]));
    history.add_report(run("3", "2"), &inserts(&source, &[2, 3]));

    let db = history.rebuild();

    let line = |run, line| db.results(run)[&("a.js".to_string(), line)];
    assert_eq!(line(1, 3), line(0, 3));
    assert_eq!(db.results(2), db.results(0));
}

#[test]
fn a_full_run_finds_a_mutant_by_the_source_that_its_base_has_in_the_same_file() {
    // The mutant stays while the lines above it go, and others come in there.
    let moving = "a(v > 0);";
    let before = function("f", &[moving, "n();", "m();"]);
    let alone = function("f", &[moving]);
    let below = function("f", &["n();", "m();", moving]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &before)]);
    history.add(run("2", "1"), &[file("a.js", &alone)]);
    history.add(run("3", "2"), &[file("a.js", &below)]);
    // Back to the first source. The diff keeps the two lines, not the one of the mutant.
    history.add(run("4", "3"), &[file("a.js", &before)]);

    let db = history.rebuild();

    let old = db.mutants(0, "a.js", &before)[moving];
    assert_eq!(db.mutants(2, "a.js", &below)[moving], old);
    assert_eq!(db.mutants(3, "a.js", &before)[moving], old);
}

#[test]
fn mutants_without_text_are_kept_apart_after_a_revert() {
    // The base has other code, so they are found by the source.
    let source = function("f", &["a();", "b();"]);
    let other = function("g", &["c();"]);
    let history = History::new();
    history.add_report(run("1", ""), &inserts(&source, &[2, 3]));
    history.add(run("2", "1"), &[file("a.js", &other)]);
    history.add_report(run("3", "2").diff(), &inserts(&source, &[3]));

    let db = history.rebuild();

    let line = |run, line| db.results(run)[&("a.js".to_string(), line)];
    assert_eq!(line(2, 3), line(0, 3));
}

#[test]
fn a_new_mutant_does_not_take_the_history_of_an_identical_one_on_an_unchanged_line() {
    // A partial report doesn't even have the old one.
    let (old, new) = ("if (v > 0) a();", "if (v > 0) a(b);");
    let before = function("f", &[old]);
    for lines in [[old, new], [new, old]] {
        let after = function("f", &lines);
        let history = History::new();
        history.add(run("1", ""), &[file("a.js", &before)]);
        history.add(run("p", "1").diff(), &[some("a.js", &after, &[new])]);
        history.add(run("2", "1"), &[file("a.js", &after)]);

        let db = history.rebuild();

        assert!(
            db.is_new(1, db.mutants(1, "a.js", &after)[new]),
            "{lines:?}"
        );
        let full = db.mutants(2, "a.js", &after);
        assert_eq!(full[old], db.mutants(0, "a.js", &before)[old], "{lines:?}");
        assert!(db.is_new(2, full[new]), "{lines:?}");
    }
}

#[test]
fn line_endings_do_not_matter() {
    let lf = two();
    let crlf = lf.replace('\n', "\r\n");
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &lf)]);
    history.add(run("2", "1").diff(), &[some("a.js", &crlf, &["b(v > 0);"])]);
    history.add(run("3", "2"), &[file("a.js", &crlf)]);

    let db = history.rebuild();

    assert_eq!(db.summary.mutants, 2);
    assert_eq!(db.results(2), db.results(0));
}

#[test]
fn packages_and_engines_do_not_disturb_each_other() {
    let before = two();
    let after = function("f", &["n();", "a(v > 0);", "b(v > 0);"]);
    let history = History::new();
    for (commit, parent, source) in [("1", "", &before), ("2", "1", &after)] {
        let report = [file("a.js", source)];
        history.add(run(commit, parent).dir("packages/a"), &report);
        history.add(run(commit, parent).dir("packages/b"), &report);
        history.add(
            run(commit, parent).dir("packages/a").engine("other"),
            &report,
        );
    }

    let db = history.rebuild();

    assert_eq!(db.summary.mutants, 6);
    let results = |run, package: &str, source| db.mutants(run, &format!("{package}/a.js"), source);
    for (first, package) in [(0, "packages/a"), (1, "packages/b"), (2, "packages/a")] {
        assert_eq!(
            results(first + 3, package, &after),
            results(first, package, &before)
        );
    }
    assert_ne!(
        results(0, "packages/a", &before),
        results(2, "packages/a", &before)
    );
}

#[test]
fn files_that_cannot_be_used_are_skipped_and_the_rest_is_stored() {
    let source = two();
    let history = History::new();
    let mut report = common::report(&[
        file("a.js", &source),
        file("App.vue", &source),
        file("bad.js", &source),
        file("./c.js", &source),
        file("c.js", &source),
        file("../outside.js", &source),
    ]);
    report["files"]["bad.js"]["source"] = "".into();
    let report = report.to_string();
    history.add_report(run("1", ""), report.as_bytes());
    history.add_report(run("2", "1"), report.as_bytes());

    let db = history.rebuild();

    let stored: Vec<String> = db.results(0).into_keys().map(|(path, _)| path).collect();
    assert_eq!(stored, ["a.js", "a.js", "c.js", "c.js"]);
    assert_eq!(db.results(1), db.results(0));
    let skipped: Vec<(&str, usize)> = db
        .summary
        .skipped
        .iter()
        .map(|file| (file.path.as_str(), file.runs))
        .collect();
    assert_eq!(
        skipped,
        [
            ("../outside.js", 2),
            ("App.vue", 2),
            ("bad.js", 2),
            ("c.js", 2)
        ]
    );
    assert!(
        db.summary.skipped[1]
            .reason
            .starts_with("unsupported file type")
    );
    // Every mutant of every report is in `results` or counted here.
    let skipped_mutants: i64 = db
        .connection
        .query_row("SELECT sum(mutants) FROM skipped_files", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(db.summary.results as i64 + skipped_mutants, 2 * 6 * 2);
}

#[test]
fn a_file_that_cannot_be_used_keeps_its_older_history() {
    let source = two();
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &source)]);
    let mut broken = common::report(&[file("a.js", &source)]);
    broken["files"]["a.js"]["source"] = "".into();
    history.add_report(run("2", "1"), broken.to_string().as_bytes());
    history.add(run("3", "2"), &[file("a.js", &source)]);

    let db = history.rebuild();

    assert_eq!(db.results(2), db.results(0));
}
