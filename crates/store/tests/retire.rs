//! Which mutants a rebuild retires from `current_state`, with real repositories.

mod common;

use std::fs;

use common::{Db, History, file, function, git, run, some};
use tempfile::TempDir;

const A: &str = "a(v > 0);";
const B: &str = "b(v > 0);";
const C: &str = "c(v > 0);";

/// Two mutants, on lines 2 and 3.
fn source() -> String {
    function("f", &[A, B])
}

/// [`source`] with another first line.
fn changed() -> String {
    function("f", &[C, B])
}

/// A repository, and the runs of its commits.
struct Repo {
    dir: TempDir,
    history: History,
}

impl Repo {
    fn new() -> Self {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"], "");
        Self {
            dir,
            history: History::new(),
        }
    }

    /// Commits these changes: a file without content is deleted. Returns the commit.
    fn commit(&self, files: &[(&str, Option<&str>)]) -> String {
        for &(path, content) in files {
            let path = self.dir.path().join(path);
            match content {
                Some(content) => {
                    fs::create_dir_all(path.parent().unwrap()).unwrap();
                    fs::write(path, content).unwrap();
                }
                None => fs::remove_file(path).unwrap(),
            }
        }
        self.commit_all()
    }

    fn commit_all(&self) -> String {
        git(self.dir.path(), &["add", "-A"], "");
        let arguments = ["commit", "-q", "--allow-empty", "-m", "change"];
        git(self.dir.path(), &arguments, "");
        git(self.dir.path(), &["rev-parse", "HEAD"], "")
    }

    fn rebuild(&self) -> Db {
        self.history.rebuild_in(self.dir.path())
    }
}

/// The file and line of each mutant of the current state.
fn rows(db: &Db) -> Vec<(String, i64)> {
    db.current().into_keys().collect()
}

fn at(path: &str, lines: &[i64]) -> Vec<(String, i64)> {
    lines.iter().map(|&line| (path.to_string(), line)).collect()
}

/// The paths that could not be checked.
fn unchecked(db: &Db) -> Vec<&str> {
    let unchecked = db.summary.unchecked.iter();
    unchecked.map(|file| file.path.as_str()).collect()
}

/// A repository whose first commit has [`source`] in `a.js` and `b.js`, with a full run of it.
fn two_files() -> (Repo, String) {
    let repo = Repo::new();
    let source = source();
    let first = repo.commit(&[("a.js", Some(&source)), ("b.js", Some(&source))]);
    let files = [file("a.js", &source), file("b.js", &source)];
    repo.history.add(run(&first, ""), &files);
    (repo, first)
}

#[test]
fn the_mutants_of_a_deleted_file_are_retired() {
    let (repo, first) = two_files();
    let second = repo.commit(&[("b.js", None)]);
    repo.history
        .add(run(&second, &first), &[file("a.js", &source())]);

    let db = repo.rebuild();

    assert_eq!(rows(&db), at("a.js", &[2, 3]));
    assert_eq!(db.summary.current.values().sum::<usize>(), 2);
    assert_eq!(unchecked(&db), [""; 0]);
    // The history has them as before.
    assert_eq!(db.results(0).len(), 4);
    assert_eq!(db.summary.mutants, 4);
}

#[test]
fn a_renamed_file_loses_its_old_mutants() {
    let repo = Repo::new();
    let source = source();
    let first = repo.commit(&[("a.js", Some(&source))]);
    repo.history.add(run(&first, ""), &[file("a.js", &source)]);
    let second = repo.commit(&[("a.js", None), ("b.js", Some(&source))]);
    repo.history
        .add(run(&second, &first), &[file("b.js", &source)]);

    assert_eq!(rows(&repo.rebuild()), at("b.js", &[2, 3]));
}

#[test]
fn a_file_without_mutants_anymore_loses_them() {
    let (repo, first) = two_files();
    let without = function("f", &["a();"]);
    let second = repo.commit(&[("b.js", Some(&without))]);
    // StrykerJS leaves such a file out of its report.
    repo.history
        .add(run(&second, &first), &[file("a.js", &source())]);

    assert_eq!(rows(&repo.rebuild()), at("a.js", &[2, 3]));
}

#[test]
fn a_file_that_a_report_leaves_out_keeps_the_mutants_of_unchanged_lines() {
    let (repo, first) = two_files();
    let second = repo.commit(&[("README.md", Some("read me\n"))]);
    repo.history
        .add(run(&second, &first), &[file("a.js", &source())]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
    drop(db);

    let third = repo.commit(&[("b.js", Some(&changed()))]);
    repo.history
        .add(run(&third, &second), &[file("a.js", &source())]);

    assert_eq!(
        rows(&repo.rebuild()),
        [at("a.js", &[2, 3]), at("b.js", &[3])].concat()
    );
}

#[test]
fn a_diff_run_after_the_tip_retires_the_mutants_of_changed_lines() {
    for with_the_file in [true, false] {
        let (repo, first) = two_files();
        let changed = changed();
        let second = repo.commit(&[("a.js", Some(&changed))]);
        let files = if with_the_file {
            // Only the new mutant, which the state gets with the next full run.
            vec![some("a.js", &changed, &[C])]
        } else {
            vec![some("b.js", &source(), &[])]
        };
        repo.history.add(run(&second, &first).diff(), &files);

        let db = repo.rebuild();

        assert_eq!(
            rows(&db),
            [at("a.js", &[3]), at("b.js", &[2, 3])].concat(),
            "{with_the_file}"
        );
    }
}

#[test]
fn a_diff_run_that_is_ingested_late_retires_nothing() {
    let (repo, first) = two_files();
    let second = repo.commit(&[("b.js", None)]);
    let source = source();
    let third = repo.commit(&[("b.js", Some(&source))]);
    let files = [file("a.js", &source), file("b.js", &source)];
    repo.history.add(run(&third, &second), &files);
    repo.history
        .add(run(&second, &first).diff(), &[file("a.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
}

#[test]
fn runs_that_do_not_count_retire_nothing() {
    let (repo, first) = two_files();
    let second = repo.commit(&[("b.js", None)]);
    let source = source();
    let run = || run(&second, &first);
    for other in [
        run().branch("side"),
        run().branch("side").diff(),
        run().branch("someone/project:main").diff(),
        run().dirty(),
        run().dirty().diff(),
    ] {
        repo.history.add(other, &[file("a.js", &source)]);
    }

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
}

#[test]
fn a_revert_brings_the_mutants_back_as_they_were() {
    let source = source();
    let both = [file("a.js", &source), file("b.js", &source)];
    let (repo, first) = two_files();
    let second = repo.commit(&[("b.js", None)]);
    repo.history
        .add(run(&second, &first), &[file("a.js", &source)]);
    assert_eq!(rows(&repo.rebuild()), at("a.js", &[2, 3]));

    let third = repo.commit(&[("b.js", Some(&source))]);
    repo.history.add(run(&third, &second), &both);

    let db = repo.rebuild();

    assert_eq!(
        db.mutants(2, "b.js", &source),
        db.mutants(0, "b.js", &source)
    );
    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
}

#[test]
fn a_revert_that_only_diff_runs_saw_brings_the_mutants_back() {
    let (repo, first) = two_files();
    let source = source();
    let second = repo.commit(&[("b.js", None)]);
    repo.history
        .add(run(&second, &first).diff(), &[file("a.js", &source)]);
    let third = repo.commit(&[("b.js", Some(&source))]);
    repo.history
        .add(run(&third, &second).diff(), &[file("a.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
}

#[test]
fn each_engine_and_run_directory_is_compared_from_its_own_last_run() {
    let repo = Repo::new();
    let source = source();
    let first = repo.commit(&[
        ("one/a.js", Some(&source)),
        ("two/a.js", Some(&source)),
        ("b.js", Some(&source)),
    ]);
    let history = &repo.history;
    history.add(run(&first, "").dir("one"), &[file("a.js", &source)]);
    history.add(run(&first, "").dir("two"), &[file("a.js", &source)]);
    history.add(run(&first, "").engine("other"), &[file("b.js", &source)]);
    let second = repo.commit(&[("two/a.js", Some(&changed())), ("b.js", None)]);
    history.add(run(&second, &first).dir("one"), &[file("a.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("one/a.js", &[2, 3]), at("two/a.js", &[3])].concat()
    );
}

#[test]
fn a_byte_order_mark_and_other_line_endings_retire_nothing() {
    let repo = Repo::new();
    // With a mutant on the first line, which a byte order mark is part of.
    let source = "x(v > 0);\ny(v > 0);\n";
    let marked = format!("\u{feff}{}", source.replace('\n', "\r\n"));
    let other = self::source();
    let first = repo.commit(&[("a.js", Some(source)), ("b.js", Some(&marked))]);
    // The engine can also change them.
    let files = [file("a.js", source), file("b.js", source)];
    repo.history.add(run(&first, ""), &files);
    let second = repo.commit(&[("a.js", Some(&marked)), ("b.js", Some(source))]);
    repo.history
        .add(run(&second, &first).diff(), &[file("c.js", &other)]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[1, 2]), at("b.js", &[1, 2])].concat()
    );
    assert_eq!(unchecked(&db), [""; 0]);
    drop(db);

    let changed = marked.replace("y(", "z(");
    let third = repo.commit(&[("a.js", Some(&changed))]);
    repo.history
        .add(run(&third, &second).diff(), &[file("c.js", &other)]);

    assert_eq!(
        rows(&repo.rebuild()),
        [at("a.js", &[1]), at("b.js", &[1, 2])].concat()
    );
}

#[test]
fn a_file_whose_content_in_git_is_not_the_source_of_the_report_is_not_checked() {
    let repo = Repo::new();
    let source = source();
    // As with Git LFS.
    let first = repo.commit(&[("a.js", Some("version 1\n"))]);
    repo.history.add(run(&first, ""), &[file("a.js", &source)]);
    let second = repo.commit(&[("a.js", Some("version 2\n"))]);
    repo.history
        .add(run(&second, &first).diff(), &[file("b.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(rows(&db), at("a.js", &[2, 3]));
    assert_eq!(unchecked(&db), ["a.js"]);
    let reason = &db.summary.unchecked[0].reason;
    assert!(
        reason.contains("isn't the source of the report"),
        "{reason}"
    );
}

#[cfg(unix)]
#[test]
fn a_file_that_became_a_symlink_is_not_checked() {
    let (repo, first) = two_files();
    let path = repo.dir.path().join("b.js");
    fs::remove_file(&path).unwrap();
    std::os::unix::fs::symlink("a.js", path).unwrap();
    let second = repo.commit_all();
    repo.history
        .add(run(&second, &first), &[file("a.js", &source())]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
    assert_eq!(unchecked(&db), ["b.js"]);
}

#[test]
fn a_file_that_became_a_submodule_is_gone() {
    let (repo, first) = two_files();
    fs::remove_file(repo.dir.path().join("b.js")).unwrap();
    // Only the entry in the tree matters, so there is no need for another repository.
    let entry = format!("160000,{first},b.js");
    git(repo.dir.path(), &["rm", "-q", "--cached", "b.js"], "");
    let arguments = ["update-index", "--add", "--cacheinfo", &entry];
    git(repo.dir.path(), &arguments, "");
    git(repo.dir.path(), &["commit", "-q", "-m", "change"], "");
    let second = git(repo.dir.path(), &["rev-parse", "HEAD"], "");
    repo.history
        .add(run(&second, &first), &[file("a.js", &source())]);

    let db = repo.rebuild();

    assert_eq!(rows(&db), at("a.js", &[2, 3]));
    assert_eq!(unchecked(&db), [""; 0]);
}

#[test]
fn a_file_without_mutants_is_never_unchecked() {
    let repo = Repo::new();
    let source = source();
    let one = "1".repeat(40);
    let two = "2".repeat(40);
    let files = [file("a.js", &source), some("b.js", &source, &[])];
    repo.history.add(run(&one, ""), &files);
    repo.history.add(run(&two, &one), &[file("a.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(rows(&db), at("a.js", &[2, 3]));
    assert_eq!(unchecked(&db), [""; 0]);
}

#[test]
fn without_the_commits_every_mutant_stays() {
    let repo = Repo::new();
    let source = source();
    let both = [file("a.js", &source), file("b.js", &source)];
    let one = "1".repeat(40);
    let two = "2".repeat(40);
    repo.history.add(run(&one, ""), &both);
    repo.history.add(run(&two, &one), &[file("a.js", &source)]);

    let db = repo.rebuild();

    assert_eq!(
        rows(&db),
        [at("a.js", &[2, 3]), at("b.js", &[2, 3])].concat()
    );
    // The last run has `a.js`, so there is nothing to compare.
    assert_eq!(unchecked(&db), ["b.js"]);
    let reason = &db.summary.unchecked[0].reason;
    assert!(reason.contains("shallow clone"), "{reason}");
    drop(db);

    // Without a repository, that is what the caller chose.
    let db = repo.history.rebuild();
    assert_eq!(rows(&db).len(), 4);
    assert_eq!(unchecked(&db), [""; 0]);
}
