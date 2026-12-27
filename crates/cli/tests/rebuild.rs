//! `mutrends rebuild`, run as a process in real repositories.

mod common;

use std::fs;
use std::path::PathBuf;

use common::*;
use rusqlite::Connection;
use tempfile::TempDir;

#[test]
fn rebuilds_the_database_from_the_runs_of_several_commits() {
    let repo = Repo::new(&["src/a.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));
    // A commit without a run, which the history passes over.
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    write(repo.path(), "README.md", "read me again\n");
    commit_all(repo.path());
    // On another branch, so that only the repository leads back to the first run.
    git(repo.path(), &["checkout", "-q", "-b", "side"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &["--again"]));

    let out = repo.mutrends("src", &["rebuild"]);

    assert_eq!(
        succeeded(&out),
        "Rebuilt .mutrends/history.db from 2 runs of 2 commits\n  \
         history:   1 run\n  \
         mutants:   1\n  \
         results:   2, 1 of them of a mutant seen before\n  \
         current:   1 mutant: 1 Survived\n"
    );
    let db = Connection::open(repo.path().join(".mutrends/history.db")).unwrap();
    let base: i64 = db
        .query_row("SELECT base_run_id FROM runs WHERE id = 2", [], |row| {
            row.get(0)
        })
        .unwrap();
    assert_eq!(base, 1);
    // The database stays out of git.
    assert_eq!(git(repo.path(), &["status", "--porcelain"]), "");
}

#[test]
fn keeps_the_database_out_of_git_if_the_archive_was_copied() {
    let repo = Repo::new(&["src/a.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));
    // Copying `.mutrends/archive/` to another work tree leaves this file behind.
    fs::remove_file(repo.path().join(".mutrends/.gitignore")).unwrap();

    succeeded(&repo.mutrends("", &["rebuild"]));

    assert!(repo.path().join(".mutrends/history.db").exists());
    assert_eq!(git(repo.path(), &["status", "--porcelain"]), "");
}

#[test]
fn a_damaged_repository_does_not_stop_the_rebuild() {
    let repo = Repo::new(&["src/a.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));
    let tree = git(repo.path(), &["rev-parse", "HEAD:src"]);
    write(repo.path(), "src/notes.txt", "note\n");
    commit_all(repo.path());
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &["--again"]));
    // The commits and their top directories are still there, but they can't be compared.
    let object = format!(".git/objects/{}/{}", &tree[..2], &tree[2..]);
    fs::remove_file(repo.path().join(object)).unwrap();

    let out = succeeded(&repo.mutrends("", &["rebuild"]));

    assert!(out.contains("results:   2, 1 of them"), "{out}");
}

#[test]
fn a_commit_that_cannot_be_read_does_not_stop_the_rebuild() {
    let repo = Repo::new(&["src/a.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));
    write(repo.path(), "README.md", "read me\n");
    let between = commit_all(repo.path());
    write(repo.path(), "README.md", "read me again\n");
    commit_all(repo.path());
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &["--again"]));
    assert_eq!(rebuild_warnings(&repo), "");
    // What a power failure can leave. Git makes its objects read-only, so it is replaced.
    let object = format!(".git/objects/{}/{}", &between[..2], &between[2..]);
    let object = repo.path().join(object);
    fs::remove_file(&object).unwrap();
    fs::write(&object, "").unwrap();

    let warnings = rebuild_warnings(&repo);

    assert!(
        warnings.starts_with("warning: 1 commit could not be read from the repository"),
        "{warnings}"
    );
    assert!(warnings.contains(&between), "{warnings}");
    assert_eq!(warnings.lines().count(), 1, "{warnings}");
}

/// What a rebuild that succeeds prints to stderr. It must find the one mutant of two runs again.
#[track_caller]
fn rebuild_warnings(repo: &Repo) -> String {
    let out = repo.mutrends("", &["rebuild"]);
    let summary = succeeded(&out);
    assert!(summary.contains("results:   2, 1 of them"), "{summary}");
    String::from_utf8(out.stderr).unwrap()
}

#[test]
fn names_ephemeral_runs_and_skipped_files() {
    let repo = Repo::new(&["a.vue", "b.vue", "c.vue", "d.vue", "e.js"]);
    let files = ["a.vue", "b.vue", "c.vue", "d.vue", "e.js"];
    write(repo.path(), "e.js", &format!("{SOURCE}\n"));
    let mut report = report(&files);
    report["files"]["e.js"]["source"] = format!("{SOURCE}\n").into();
    succeeded(&repo.ingest(&bytes(&report), &[]));

    let out = repo.mutrends("", &["rebuild"]);

    let out = succeeded(&out);
    let lines: Vec<&str> = out.lines().collect();
    // The only run is not part of the history.
    assert_eq!(lines[4], "  current:   0 mutants");
    assert_eq!(lines[5], "  ephemeral: 1 run");
    assert_eq!(lines[6], "Skipped files:");
    assert!(
        lines[7].starts_with("  a.vue in 1 run: unsupported file type"),
        "{out}"
    );
    assert!(lines[9].starts_with("  c.vue in 1 run: "), "{out}");
    assert_eq!(lines[10], "  and 1 more");
    assert_eq!(lines.len(), 11);
}

#[test]
fn warns_if_no_run_is_one_of_the_main_branch() {
    let repo = Repo::new(&["src/a.js"]);
    git(repo.path(), &["checkout", "-q", "-b", "trunk"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));

    let out = repo.mutrends("", &["rebuild"]);

    assert!(succeeded(&out).contains("history:   0 runs"));
    let warning = String::from_utf8(out.stderr).unwrap();
    assert!(warning.contains("branch main"), "{warning}");
    assert!(warning.contains("--main-branch"), "{warning}");

    let out = repo.mutrends("", &["rebuild", "--main-branch", "trunk"]);

    assert!(succeeded(&out).contains("history:   1 run\n"));
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
}

#[test]
fn marks_and_counts_reused_results() {
    let repo = Repo::new(&["src/a.js"]);
    let mut report = report(&["src/a.js"]);
    report["files"]["src/a.js"]["mutants"][0]["duration"] = 3.into();
    succeeded(&repo.ingest(&bytes(&report), &[]));
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    // The next run reuses the result, which StrykerJS shows by leaving out the duration.
    report["config"] = serde_json::json!({ "incremental": true });
    let mutant = report["files"]["src/a.js"]["mutants"][0]
        .as_object_mut()
        .unwrap();
    mutant.remove("duration");
    succeeded(&repo.ingest(&bytes(&report), &[]));

    let summary = succeeded(&repo.mutrends("", &["rebuild"]));

    assert!(
        summary.contains("  reused:    1 result of an earlier run\n"),
        "{summary}"
    );
    let db = Connection::open(repo.path().join(".mutrends/history.db")).unwrap();
    let mut query = db
        .prepare("SELECT reused FROM results ORDER BY run_id")
        .unwrap();
    let reused: Vec<bool> = query
        .query_map([], |row| row.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    assert_eq!(reused, [false, true]);
}

#[test]
fn a_diff_run_on_main_updates_the_current_state() {
    let repo = Repo::new(&["src/a.js"]);
    let mut report = report(&["src/a.js"]);
    succeeded(&repo.ingest(&bytes(&report), &[]));
    write(repo.path(), "README.md", "read me\n");
    let second = commit_all(repo.path());
    report["files"]["src/a.js"]["mutants"][0]["status"] = "Killed".into();
    succeeded(&repo.ingest(&bytes(&report), &["--mode", "diff"]));

    let summary = succeeded(&repo.mutrends("", &["rebuild"]));

    assert!(
        summary.contains("  current:   1 mutant: 1 Killed\n"),
        "{summary}"
    );
    assert!(!summary.contains("untested"), "{summary}");
    let db = Connection::open(repo.path().join(".mutrends/history.db")).unwrap();
    let tested: String = db
        .query_row(
            "SELECT sha FROM current_state
             JOIN runs ON runs.id = tested_run_id JOIN commits ON commits.id = commit_id",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(tested, second);
}

#[test]
fn the_mutants_of_a_deleted_file_leave_the_current_state() {
    let repo = Repo::new(&["src/a.js", "src/b.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js", "src/b.js"])), &[]));
    fs::remove_file(repo.path().join("src/b.js")).unwrap();
    git(repo.path(), &["add", "-A"]);
    git(repo.path(), &["commit", "-q", "-m", "delete"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));

    let out = repo.mutrends("", &["rebuild"]);

    let summary = succeeded(&out);
    assert!(summary.contains("  mutants:   2\n"), "{summary}");
    assert!(
        summary.contains("  current:   1 mutant: 1 Survived\n"),
        "{summary}"
    );
    assert_eq!(String::from_utf8(out.stderr).unwrap(), "");
}

#[test]
fn warns_if_git_cannot_tell_whether_code_is_still_there() {
    let repo = Repo::new(&["src/a.js", "src/b.js"]);
    let first = git(repo.path(), &["rev-parse", "HEAD"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js", "src/b.js"])), &[]));
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));
    // As in a shallow clone.
    let object = format!(".git/objects/{}/{}", &first[..2], &first[2..]);
    fs::remove_file(repo.path().join(object)).unwrap();

    let out = repo.mutrends("", &["rebuild"]);

    let summary = succeeded(&out);
    assert!(
        summary.contains("  current:   2 mutants: 2 Survived\n"),
        "{summary}"
    );
    let warnings = String::from_utf8(out.stderr).unwrap();
    let (uncompared, warnings) = warnings.split_once('\n').unwrap();
    assert!(
        uncompared.starts_with("warning: git can't compare the commits of 1 run with those of "),
        "{uncompared}"
    );
    assert!(
        warnings.starts_with(
            "warning: git can't tell whether the code of 1 file is still there, so its mutants \
             stay in the current state. The first is src/b.js: "
        ),
        "{warnings}"
    );
    assert!(warnings.contains("shallow clone"), "{warnings}");
    assert_eq!(warnings.lines().count(), 1, "{warnings}");
}

#[test]
fn warns_if_git_cannot_tell_whether_a_file_was_renamed() {
    let repo = Repo::new(&["src/a.js", "src/b.js"]);
    let blob = git(repo.path(), &["rev-parse", "HEAD:src/b.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js", "src/b.js"])), &[]));
    fs::remove_file(repo.path().join("src/b.js")).unwrap();
    write(repo.path(), "src/c.js", "something else\n");
    commit_all(repo.path());
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &["--mode", "diff"]));
    // As in a partial clone.
    let object = format!(".git/objects/{}/{}", &blob[..2], &blob[2..]);
    fs::remove_file(repo.path().join(object)).unwrap();

    let out = repo.mutrends("", &["rebuild"]);

    succeeded(&out);
    let warnings = String::from_utf8(out.stderr).unwrap();
    assert!(
        warnings.starts_with(
            "warning: git can't tell whether 1 file was deleted or only renamed, so the mutants \
             there left the current state. The first is src/b.js. "
        ),
        "{warnings}"
    );
}

#[test]
fn counts_the_mutants_that_no_run_of_the_main_branch_tested() {
    let repo = Repo::new(&["src/a.js"]);
    let mut report = report(&["src/a.js"]);
    report["files"]["src/a.js"]["mutants"][0]["status"] = "Pending".into();
    succeeded(&repo.ingest(&bytes(&report), &[]));

    let summary = succeeded(&repo.mutrends("", &["rebuild"]));

    assert!(
        summary.contains(
            "  current:   1 mutant: 1 Pending\n  untested:  1 of them, not tested by any run that counts for the main branch\n"
        ),
        "{summary}"
    );
}

#[cfg(windows)]
#[test]
fn says_to_close_the_database_if_another_program_has_it_open() {
    let repo = Repo::new(&["src/a.js"]);
    succeeded(&repo.ingest(&bytes(&report(&["src/a.js"])), &[]));
    succeeded(&repo.mutrends("", &["rebuild"]));
    let db = repo.path().join(".mutrends/history.db");

    // With a WAL file next to it, the rebuild already fails when it removes the old database.
    for journal_mode in ["DELETE", "WAL"] {
        let open = Connection::open(&db).unwrap();
        open.pragma_update(None, "journal_mode", journal_mode)
            .unwrap();
        let runs: i64 = open
            .query_row("SELECT count(*) FROM runs", [], |row| row.get(0))
            .unwrap();
        assert_eq!(runs, 1);

        let error = failed(&repo.mutrends("", &["rebuild"]));

        assert!(error.contains("close it"), "{journal_mode}: {error}");
    }
}

#[test]
fn an_archive_without_runs_is_an_error() {
    let repo = Repo::new(&["src/a.js"]);

    let out = repo.mutrends("", &["rebuild"]);

    let error = failed(&out);
    let root = if cfg!(windows) {
        // Not the whole path: Windows can spell the temporary directory in several ways.
        PathBuf::from(repo.path().file_name().unwrap())
    } else {
        repo.path().canonicalize().unwrap()
    };
    let archive = root.join(".mutrends").join("archive");
    assert!(error.contains(archive.to_str().unwrap()), "{error}");
    assert!(!repo.path().join(".mutrends").exists());
}

#[test]
fn outside_a_repository_is_an_error() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("a.js"), SOURCE).unwrap();

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_mutrends"))
        .arg("rebuild")
        .current_dir(dir.path())
        .output()
        .unwrap();

    let error = failed(&out);
    assert!(error.contains("no git repository"), "{error}");
}
