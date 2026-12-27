//! How a rebuild follows mutants to other files, with real repositories.

mod common;

use std::fs;

use common::{Repo, at, file, function, git, partial_clone, rows, run, some};
use tempfile::TempDir;

const A: &str = "first.check(v > 0);";
const B: &str = "second.check(v > 0);";
const C: &str = "third.check(v > 0);";

/// Two mutants, on lines 2 and 3.
fn source() -> String {
    function("f", &[A, B])
}

/// [`source`] with another first line.
fn changed() -> String {
    function("f", &[C, B])
}

/// A repository whose first commit has [`source`] in `a.js`, with a full run of it.
fn one_file() -> (Repo, String) {
    let repo = Repo::new();
    let source = source();
    let first = repo.commit(&[("a.js", Some(&source))]);
    repo.history.add(run(&first, ""), &[file("a.js", &source)]);
    (repo, first)
}

/// Commits `source` at `to` instead of the file at `from`.
fn rename(repo: &Repo, from: &str, to: &str, source: &str) -> String {
    repo.commit(&[(from, None), (to, Some(source))])
}

#[test]
fn a_renamed_file_keeps_the_mutants_of_unchanged_lines() {
    for source in [source(), changed()] {
        let (repo, first) = one_file();
        let second = rename(&repo, "a.js", "sub/b.js", &source);
        repo.history
            .add(run(&second, &first), &[file("sub/b.js", &source)]);

        let db = repo.rebuild();

        let before = db.mutants(0, "a.js", &self::source());
        let after = db.mutants(1, "sub/b.js", &source);
        assert_eq!(after[B], before[B]);
        match after.get(A) {
            Some(&mutant) => assert_eq!(mutant, before[A]),
            None => assert!(db.is_new(1, after[C])),
        }
        assert_eq!(rows(&db), at("sub/b.js", &[2, 3]), "{source}");
    }
}

#[test]
fn a_reverted_rename_gives_the_mutants_back() {
    for renamed in [source(), changed()] {
        let (repo, first) = one_file();
        let source = source();
        let second = rename(&repo, "a.js", "b.js", &renamed);
        repo.history
            .add(run(&second, &first), &[file("b.js", &renamed)]);
        let third = rename(&repo, "b.js", "a.js", &source);
        repo.history
            .add(run(&third, &second), &[file("a.js", &source)]);

        let db = repo.rebuild();

        assert_eq!(
            db.mutants(2, "a.js", &source),
            db.mutants(0, "a.js", &source),
            "{renamed}"
        );
        assert_eq!(rows(&db), at("a.js", &[2, 3]));
    }
}

#[test]
fn a_function_keeps_its_mutants_when_it_moves_to_another_file_and_back() {
    let moving = function("moving", &[A, B]);
    let staying = function("staying", &[C]);
    // It has a mutant, so that the report has `b.js` also without the moved function.
    let other = function("other", &["other.check(v > 0);"]);
    for existing in [false, true] {
        let repo = Repo::new();
        let both = format!("{staying}{moving}");
        let old = existing.then_some(other.as_str());
        let mut files = vec![("a.js", Some(both.as_str()))];
        let mut report = vec![file("a.js", &both)];
        files.extend(old.map(|old| ("b.js", Some(old))));
        report.extend(old.map(|old| file("b.js", old)));
        let first = repo.commit(&files);
        repo.history.add(run(&first, ""), &report);
        let moved = format!("{}{moving}", old.unwrap_or_default());
        let second = repo.commit(&[("a.js", Some(&staying)), ("b.js", Some(&moved))]);
        let files = [file("a.js", &staying), file("b.js", &moved)];
        repo.history.add(run(&second, &first), &files);
        let third = repo.commit(&[("a.js", Some(&both)), ("b.js", old)]);
        let mut report = vec![file("a.js", &both)];
        report.extend(old.map(|old| file("b.js", old)));
        repo.history.add(run(&third, &second), &report);

        let db = repo.rebuild();

        let before = db.mutants(0, "a.js", &both);
        let after = db.mutants(1, "b.js", &moved);
        assert_eq!((after[A], after[B]), (before[A], before[B]), "{existing}");
        assert_eq!(db.mutants(2, "a.js", &both), before, "{existing}");
    }
}

#[test]
fn a_reverted_move_out_of_a_file_without_other_mutants_gives_the_mutants_back() {
    let moving = function("moving", &[A, B]);
    let staying = function("staying", &[C]);
    let other = function("other", &["n();"]);
    let both = format!("{staying}{moving}");
    let moved = format!("{other}{moving}");
    let repo = Repo::new();
    let first = repo.commit(&[("a.js", Some(&both)), ("b.js", Some(&other))]);
    repo.history.add(run(&first, ""), &[file("a.js", &both)]);
    let second = repo.commit(&[("a.js", Some(&staying)), ("b.js", Some(&moved))]);
    let files = [file("a.js", &staying), file("b.js", &moved)];
    repo.history.add(run(&second, &first), &files);
    // StrykerJS leaves `b.js` out again.
    let third = repo.commit(&[("a.js", Some(&both)), ("b.js", Some(&other))]);
    repo.history
        .add(run(&third, &second), &[file("a.js", &both)]);

    let db = repo.rebuild();

    let before = db.mutants(0, "a.js", &both);
    let after = db.mutants(1, "b.js", &moved);
    assert_eq!((after[A], after[B]), (before[A], before[B]));
    assert_eq!(db.mutants(2, "a.js", &both), before);
    assert_eq!(rows(&db), at("a.js", &[2, 5, 6]));
}

#[test]
fn a_copy_takes_no_mutant_from_a_changed_file_that_the_report_does_not_cover() {
    let moving = function("moving", &[A, B]);
    let staying = function("staying", &[C]);
    let both = format!("{staying}{moving}");
    let edited = format!("{moving}{}", function("other", &["n();"]));
    for skipped in [false, true] {
        let repo = Repo::new();
        let first = repo.commit(&[("a/x.js", Some(&both))]);
        repo.history.add(run(&first, ""), &[file("a/x.js", &both)]);
        let second = repo.commit(&[("a/x.js", Some(&staying)), ("b/y.js", Some(&moving))]);
        let files = [file("a/x.js", &staying), file("b/y.js", &moving)];
        repo.history.add(run(&second, &first), &files);
        // `moving` is copied back, and `b/y.js` still has it.
        let third = repo.commit(&[("a/x.js", Some(&both)), ("b/y.js", Some(&edited))]);
        if skipped {
            let mut report = common::report(&[file("a/x.js", &both), file("b/y.js", &edited)]);
            let mutant = &mut report["files"]["b/y.js"]["mutants"][0];
            mutant["location"]["end"]["line"] = 999.into();
            let report = report.to_string();
            repo.history
                .add_report(run(&third, &second), report.as_bytes());
        } else {
            repo.history
                .add(run(&third, &second).dir("a"), &[file("x.js", &both)]);
        }

        let db = repo.rebuild();

        assert_eq!(db.summary.skipped.len(), usize::from(skipped));
        let copy = db.mutants(2, "a/x.js", &both);
        assert!(db.is_new(2, copy[A]) && db.is_new(2, copy[B]), "{skipped}");
    }
}

#[test]
fn a_function_that_leaves_a_file_without_mutants_has_new_ones() {
    let moving = function("moving", &[A, B]);
    let staying = function("staying", &["n();"]);
    let repo = Repo::new();
    let both = format!("{staying}{moving}");
    let first = repo.commit(&[("a.js", Some(&both))]);
    repo.history.add(run(&first, ""), &[file("a.js", &both)]);
    let second = repo.commit(&[("a.js", Some(&staying)), ("b.js", Some(&moving))]);
    // StrykerJS leaves `a.js` out. A known limitation: nothing says what it has now.
    repo.history
        .add(run(&second, &first), &[file("b.js", &moving)]);

    let db = repo.rebuild();

    let after = db.mutants(1, "b.js", &moving);
    assert!(db.is_new(1, after[A]) && db.is_new(1, after[B]));
    // The old ones are still retired.
    assert_eq!(rows(&db), at("b.js", &[2, 3]));
}

#[test]
fn a_rename_that_only_a_diff_run_covers_keeps_the_state() {
    let (repo, first) = one_file();
    let changed = changed();
    let second = rename(&repo, "a.js", "b.js", &changed);
    let files = [some("b.js", &changed, &[C])];
    repo.history.add(run(&second, &first).diff(), &files);

    let db = repo.rebuild();

    // The row has the path of the run that reported it. The new mutant comes with a full run.
    assert_eq!(rows(&db), at("a.js", &[3]));
    let old = db.mutants(0, "a.js", &source());
    drop(db);

    let third = repo.commit(&[("README.md", Some("read me\n"))]);
    repo.history
        .add(run(&third, &second), &[file("b.js", &changed)]);

    let db = repo.rebuild();

    assert_eq!(db.mutants(2, "b.js", &changed)[B], old[B]);
    assert_eq!(rows(&db), at("b.js", &[2, 3]));
}

#[test]
fn a_diff_run_updates_the_mutants_of_a_renamed_file() {
    let (repo, first) = one_file();
    let source = source();
    let second = rename(&repo, "a.js", "b.js", &source);
    let files = [file("b.js", &source).status(B, "Killed")];
    repo.history.add(run(&second, &first).diff(), &files);

    let db = repo.rebuild();

    let status = &db.current()[&("a.js".to_string(), 3)];
    assert_eq!(status, &("Killed".to_string(), Some(1)));
}

#[test]
fn the_mutants_at_a_path_of_the_state_are_the_current_ones() {
    let repo = Repo::new();
    let source = source();
    let first = repo.commit(&[("a.js", Some(&source))]);
    repo.history.add(run(&first, ""), &[file("a.js", &source)]);
    // Another engine has not reported `b.js`, so it says nothing about the mutants of this one.
    let second = rename(&repo, "a.js", "b.js", &source);
    let other = run(&second, &first).engine("other");
    repo.history.add(other, &[file("b.js", &source)]);

    assert_eq!(
        rows(&repo.rebuild()),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
}

#[test]
fn a_rename_that_the_matching_does_not_see_leaves_no_mutant_twice() {
    let (repo, first) = one_file();
    let source = source();
    let second = rename(&repo, "a.js", "b.js", &source);
    // Another package, whose run of the second commit comes first and has no mutants.
    repo.history.add(run(&second, &first).dir("other"), &[]);
    // Its base is that run, of the same commit, so no files changed since then.
    repo.history
        .add(run(&second, &first), &[file("b.js", &source)]);

    let db = repo.rebuild();

    // A known limitation: they count as new. The old ones are still retired.
    let after = db.mutants(2, "b.js", &source);
    assert!(db.is_new(2, after[A]) && db.is_new(2, after[B]));
    assert_eq!(rows(&db), at("b.js", &[2, 3]));
}

#[test]
fn a_file_that_was_renamed_twice_is_once_in_the_state() {
    let (repo, first) = one_file();
    let source = source();
    let second = rename(&repo, "a.js", "b.js", &source);
    // As above: the matching misses this rename, so the history has both paths.
    repo.history.add(run(&second, &first).dir("other"), &[]);
    repo.history
        .add(run(&second, &first), &[file("b.js", &source)]);
    // Both lead to `c.js`, which the history doesn't have yet.
    let third = rename(&repo, "b.js", "c.js", &source);
    repo.history
        .add(run(&third, &second).diff(), &[file("c.js", &source)]);

    assert_eq!(rows(&repo.rebuild()), at("b.js", &[2, 3]));
}

#[test]
fn a_deleted_file_does_not_retire_one_that_takes_its_path() {
    let repo = Repo::new();
    let (source, old) = (source(), function("old", &[C, "n();", "m();"]));
    let first = repo.commit(&[("b.js", Some(&old))]);
    repo.history.add(run(&first, ""), &[file("b.js", &old)]);
    let second = repo.commit(&[("b.js", None), ("a.js", Some(&source))]);
    repo.history
        .add(run(&second, &first), &[file("a.js", &source)]);
    // The history still has the deleted `b.js`, but `a.js` was reported later.
    let third = rename(&repo, "a.js", "b.js", &source);
    repo.history
        .add(run(&third, &second).diff(), &[file("b.js", &source)]);

    assert_eq!(rows(&repo.rebuild()), at("a.js", &[2, 3]));
}

#[test]
fn a_copy_of_code_whose_renamed_file_is_not_reported_is_new() {
    let (repo, first) = one_file();
    let source = source();
    let copy = format!("{}{source}", function("other", &["n();", "m();"]));
    let files = [
        ("a.js", None),
        ("b.js", Some(source.as_str())),
        ("c.js", Some(copy.as_str())),
    ];
    let second = repo.commit(&files);
    repo.history
        .add(run(&second, &first), &[file("c.js", &copy)]);
    let third = repo.commit(&[("README.md", Some("read me\n"))]);
    let files = [file("b.js", &source), file("c.js", &copy)];
    repo.history.add(run(&third, &second), &files);

    let db = repo.rebuild();

    let after = db.mutants(1, "c.js", &copy);
    assert!(db.is_new(1, after[A]) && db.is_new(1, after[B]));
    assert_eq!(db.mutants(2, "c.js", &copy), after);
}

#[test]
fn two_functions_that_end_the_same_way_can_move_to_different_files() {
    let repo = Repo::new();
    let end = "return v > 0;";
    let first_function = function("first", &[A, end]);
    let second_function = function("second", &[B, "n();", "m();"]);
    let other = function("other", &["k();", end]);
    // So much else that git doesn't take the old file for one of the new ones.
    let filler = |name: &str| -> String { (0..40).map(|i| format!("{name}({i});\n")).collect() };
    let old = format!("{}{first_function}\n{second_function}", filler("before"));
    let new = format!("{}{other}\n{second_function}", filler("after"));
    let first = repo.commit(&[("a.js", Some(&old))]);
    repo.history.add(run(&first, ""), &[file("a.js", &old)]);
    let files = [
        ("a.js", None),
        ("b.js", Some(first_function.as_str())),
        ("c.js", Some(new.as_str())),
    ];
    let second = repo.commit(&files);
    let files = [file("b.js", &first_function), file("c.js", &new)];
    repo.history.add(run(&second, &first), &files);

    let db = repo.rebuild();

    let before = db.mutants(0, "a.js", &old);
    let first = db.mutants(1, "b.js", &first_function);
    assert_eq!((first[A], first[end]), (before[A], before[end]));
    let second = db.mutants(1, "c.js", &new);
    assert_eq!(second[B], before[B]);
    assert!(db.is_new(1, second[end]));
}

#[test]
fn a_copy_at_the_old_path_takes_no_mutant_from_the_new_one() {
    for with_the_new_path in [false, true] {
        let (repo, first) = one_file();
        let source = source();
        let second = rename(&repo, "a.js", "b.js", &source);
        repo.history
            .add(run(&second, &first), &[file("b.js", &source)]);
        let third = repo.commit(&[("a.js", Some(&source))]);
        let mut report = vec![file("a.js", &source)];
        if with_the_new_path {
            report.push(file("b.js", &source));
        }
        repo.history.add(run(&third, &second), &report);

        let db = repo.rebuild();

        let copy = db.mutants(2, "a.js", &source);
        assert!(
            db.is_new(2, copy[A]) && db.is_new(2, copy[B]),
            "{with_the_new_path}"
        );
        if with_the_new_path {
            let renamed = db.mutants(2, "b.js", &source);
            assert_eq!(renamed, db.mutants(0, "a.js", &source));
        }
        assert_eq!(
            rows(&db),
            [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat(),
            "{with_the_new_path}"
        );
    }
}

#[test]
fn a_pull_request_that_renames_a_file_leaves_the_history_of_main() {
    let (repo, first) = one_file();
    let source = source();
    git(repo.dir.path(), &["checkout", "-q", "-b", "side"], "");
    let pushed = rename(&repo, "a.js", "b.js", &source);
    let side = run(&pushed, &first).branch("side");
    repo.history.add(side, &[file("b.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(
        db.mutants(1, "b.js", &source),
        db.mutants(0, "a.js", &source)
    );
    assert_eq!(rows(&db), at("a.js", &[2, 3]));
    drop(db);

    git(repo.dir.path(), &["checkout", "-q", "main"], "");
    let arguments = ["merge", "-q", "--no-ff", "-m", "merge", "side"];
    git(repo.dir.path(), &arguments, "");
    let merge = git(repo.dir.path(), &["rev-parse", "HEAD"], "");
    let parents = format!("{first} {pushed}");
    repo.history
        .add(run(&merge, &parents), &[file("b.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(
        db.mutants(2, "b.js", &source),
        db.mutants(0, "a.js", &source)
    );
    assert_eq!(rows(&db), at("b.js", &[2, 3]));
}

#[test]
fn without_git_a_renamed_file_has_new_mutants() {
    let (repo, first) = one_file();
    let source = source();
    let second = rename(&repo, "a.js", "b.js", &source);
    repo.history
        .add(run(&second, &first), &[file("b.js", &source)]);
    let new_and_old = |db: common::Db, uncompared: usize| {
        assert_eq!(db.summary.uncompared, uncompared);
        let after = db.mutants(1, "b.js", &source);
        assert!(db.is_new(1, after[A]) && db.is_new(1, after[B]));
        assert_eq!(
            rows(&db),
            [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
        );
    };

    // That is what the caller chose, so nothing is counted.
    new_and_old(repo.history.rebuild(), 0);

    let clone = TempDir::new().unwrap();
    let url = format!("file://{}", repo.dir.path().display());
    git(
        clone.path(),
        &["clone", "-q", "--depth", "1", &url, "."],
        "",
    );
    new_and_old(repo.history.rebuild_in(clone.path()), 1);
}

#[test]
fn a_partial_clone_says_that_it_may_have_missed_a_rename() {
    let (repo, first) = one_file();
    let changed = changed();
    let second = rename(&repo, "a.js", "b.js", &changed);
    let diff = run(&second, &first).diff();
    repo.history.add(diff, &[some("b.js", &changed, &[C])]);
    let clone = partial_clone(repo.dir.path());

    let db = repo.history.rebuild_in(clone.path());

    // The `diff` run is not in the history.
    assert_eq!(db.summary.uncompared, 0);
    assert_eq!(db.summary.maybe_renamed, ["a.js"]);
    assert_eq!(rows(&db), []);
    drop(db);

    repo.history
        .add(run(&second, &first), &[file("b.js", &changed)]);

    let db = repo.history.rebuild_in(clone.path());

    assert_eq!(db.summary.uncompared, 1);
    // The state has the file at its new path now.
    assert_eq!(db.summary.maybe_renamed, [""; 0]);
    assert_eq!(rows(&db), at("b.js", &[2, 3]));
    drop(db);

    // With the contents, git sees the rename.
    let db = repo.rebuild();
    assert_eq!(db.summary.uncompared, 0);
    assert_eq!(db.summary.maybe_renamed, [""; 0]);
}

#[test]
fn runs_of_one_commit_never_count_as_uncompared() {
    let repo = Repo::new();
    let source = source();
    // The repository doesn't have it.
    let missing = "1".repeat(40);
    for dir in ["", "", "sub"] {
        let run = run(&missing, "").dir(dir);
        let path = if dir.is_empty() { "a.js" } else { "sub/a.js" };
        repo.history.add(run, &[file(path, &source)]);
    }

    let db = repo.rebuild();

    assert_eq!(db.summary.uncompared, 0);
    assert_eq!(
        db.mutants(1, "a.js", &source),
        db.mutants(0, "a.js", &source)
    );
}

#[test]
fn a_file_that_is_renamed_and_edited_too_much_has_new_mutants() {
    let (repo, first) = one_file();
    let other = function("g", &["x();", "y();", A, "z();", "w();", "u();", "t();"]);
    fs::remove_file(repo.dir.path().join("a.js")).unwrap();
    let second = repo.commit(&[("b.js", Some(&other))]);
    repo.history
        .add(run(&second, &first), &[file("b.js", &other)]);

    let db = repo.rebuild();

    assert!(db.is_new(1, db.mutants(1, "b.js", &other)[A]));
    assert_eq!(rows(&db), at("b.js", &[4]));
}
