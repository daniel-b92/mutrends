//! `rebuild` as a whole: the database it leaves behind.

mod common;

use std::fs;
use std::path::Path;
use std::time::{Duration, SystemTime};

use common::{History, file, function, run, some};
use mutrends_archive::Archive;
use mutrends_store::{DB_VERSION, RebuildError, rebuild};
use rusqlite::Connection;

/// Some runs of all kinds.
fn some_history() -> History {
    let one = function("f", &["a(v > 0);"]);
    let two = function("f", &["a(v > 0);", "b(v > 0);"]);
    let history = History::new();
    history.add(run("1", ""), &[file("a.js", &one), file("b.vue", &one)]);
    history.add(
        run("2", "1").branch("side").diff(),
        &[some("a.js", &two, &[])],
    );
    history.add(run("3", "1"), &[file("a.js", &two)]);
    history.add(run("3", "1").dirty(), &[file("a.js", &one)]);
    history
}

#[test]
fn rebuilding_again_gives_the_same_rows() {
    let history = some_history();
    let first = history.rebuild().dump();

    let again = history.rebuild().dump();

    assert_eq!(again, first);
    // Also from a copy of the archive whose files were written in another order.
    let copy = history.dir.path().join("copy");
    fs::create_dir(&copy).unwrap();
    for id in history.archive.runs().unwrap().into_iter().rev() {
        let from = history.archive.path(&id);
        fs::copy(&from, copy.join(from.file_name().unwrap())).unwrap();
    }
    let db = history.dir.path().join("copy.db");
    rebuild(&Archive::new(copy), None, "main", &db).unwrap();
    let mut copied = history.rebuild();
    copied.connection = Connection::open(db).unwrap();
    assert_eq!(copied.dump(), first);
}

#[test]
fn stores_the_runs_and_their_commits() {
    let history = some_history();

    let db = history.rebuild();

    let summary = &db.summary;
    assert_eq!(
        (summary.runs, summary.commits, summary.in_history),
        (4, 3, 2)
    );
    assert_eq!(summary.ephemeral, 1);
    let count = |sql: &str| -> i64 { db.connection.query_row(sql, [], |row| row.get(0)).unwrap() };
    assert_eq!(count("PRAGMA user_version"), i64::from(DB_VERSION));
    assert_eq!(count("SELECT count(*) FROM runs"), 4);
    assert_eq!(count("SELECT count(*) FROM commits"), 3);
    assert_eq!(count("SELECT count(*) FROM commit_parents"), 2);
    assert_eq!(
        count("SELECT count(*) FROM mutants"),
        summary.mutants as i64
    );
    assert_eq!(
        count("SELECT count(*) FROM results"),
        summary.results as i64
    );
    let runs: Vec<(Option<i64>, String, i64, i64)> = db
        .connection
        .prepare("SELECT base_run_id, mode, ephemeral, in_history FROM runs ORDER BY id")
        .unwrap()
        .query_map([], |row| {
            Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
        })
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let full = "full".to_string();
    assert_eq!(
        runs,
        [
            (None, full.clone(), 0, 1),
            (Some(1), "diff".to_string(), 0, 0),
            (Some(1), full.clone(), 0, 1),
            (Some(3), full, 1, 0),
        ]
    );
}

#[test]
fn a_damaged_run_stops_the_rebuild_and_leaves_the_old_database() {
    let history = some_history();
    history.rebuild();
    let old = fs::read(history.db_path()).unwrap();
    let ids = history.archive.runs().unwrap();
    let damaged = history.archive.path(&ids[2]);
    let content = fs::read(&damaged).unwrap();
    fs::write(&damaged, &content[..content.len() - 4]).unwrap();

    let error = history.try_rebuild().unwrap_err();

    assert!(error.to_string().contains(path(&damaged)), "{error}");
    assert_eq!(fs::read(history.db_path()).unwrap(), old);
    assert_eq!(temporary_files(history.dir.path()), 0);
}

#[test]
fn only_old_temporary_databases_are_deleted() {
    let history = some_history();
    let hours_ago = |hours: u64| SystemTime::now() - Duration::from_secs(hours * 60 * 60);
    let write = |name: &str, time| {
        let path = history.dir.path().join(name);
        let file = fs::File::create(&path).unwrap();
        file.set_modified(time).unwrap();
        path
    };
    let stale = write(".tmp-rebuild-abc", hours_ago(25));
    // Another rebuild may be writing the first one. The others are not of a rebuild.
    let kept = [
        write(".tmp-rebuild-def", hours_ago(1)),
        write(".tmp-ghi", hours_ago(25)),
        write("notes.txt", hours_ago(25)),
    ];
    // Can have the old database.
    let aside = history.dir.path().join(".tmp-rebuild-abc.old");
    fs::create_dir(&aside).unwrap();
    let old = write(".tmp-rebuild-abc.old/history.db", hours_ago(25));
    // Only Unix can open a directory.
    #[cfg(unix)]
    {
        let aside = fs::File::open(&aside).unwrap();
        aside.set_modified(hours_ago(25)).unwrap();
    }

    history.try_rebuild().unwrap();

    assert!(!stale.exists());
    for path in kept.iter().chain([&old]) {
        assert!(path.exists(), "{}", path.display());
    }
}

/// SQLite doesn't let Windows replace a database that it has open.
#[test]
fn a_database_that_is_open_elsewhere_is_replaced_except_on_windows() {
    let history = some_history();
    history.rebuild();
    let old = fs::read(history.db_path()).unwrap();
    history.add(run("4", "3"), &[file("a.js", "")]);
    let reader = Connection::open(history.db_path()).unwrap();
    let runs = || {
        reader
            .query_row("SELECT count(*) FROM runs", [], |row| row.get::<_, i64>(0))
            .unwrap()
    };
    assert_eq!(runs(), 4);

    let result = history.try_rebuild();

    if cfg!(windows) {
        let error = result.unwrap_err();
        assert!(matches!(error, RebuildError::Io { .. }), "{error}");
        assert_eq!(fs::read(history.db_path()).unwrap(), old);
    } else {
        assert_eq!(result.unwrap().runs, 5);
    }
    // The reader keeps the database it opened.
    assert_eq!(runs(), 4);
    assert_eq!(temporary_files(history.dir.path()), 0);
    drop(reader);
    assert_eq!(history.try_rebuild().unwrap().runs, 5);
}

#[test]
fn files_sqlite_left_next_to_the_old_database_do_not_get_into_the_new_one() {
    let history = some_history();
    let expected = history.rebuild().dump();
    let db = history.db_path();
    let beside = |suffix: &str| history.dir.path().join(format!("history.db{suffix}"));
    // What a tool leaves that writes to the database and is killed. Closing the connection would
    // clean up, so the files are read before.
    let tool = Connection::open(&db).unwrap();
    tool.pragma_update(None, "journal_mode", "WAL").unwrap();
    tool.execute_batch("PRAGMA foreign_keys = OFF; DELETE FROM results; DELETE FROM mutants;")
        .unwrap();
    let left = ["", "-wal"].map(|suffix| (beside(suffix), fs::read(beside(suffix)).unwrap()));
    drop(tool);
    for (path, content) in left {
        fs::write(path, content).unwrap();
    }
    fs::write(beside("-journal"), "old").unwrap();

    history.try_rebuild().unwrap();

    for suffix in ["-wal", "-shm", "-journal"] {
        assert!(!beside(suffix).exists(), "{suffix}");
    }
    assert_eq!(temporary_files(history.dir.path()), 0);
    let rebuilt = common::Db {
        connection: Connection::open(&db).unwrap(),
        summary: Default::default(),
    };
    assert_eq!(rebuilt.dump(), expected);
}

/// Such a file can't be moved while another program has it open on Windows, e.g. a virus scanner.
#[test]
fn a_side_file_that_cannot_be_moved_leaves_the_old_database() {
    let history = some_history();
    history.rebuild();
    let old = fs::read(history.db_path()).unwrap();
    let journal = history.dir.path().join("history.db-journal");
    let wal = history.dir.path().join("history.db-wal");
    fs::write(&journal, "old").unwrap();
    #[cfg(windows)]
    let open = {
        use std::os::windows::fs::OpenOptionsExt;
        fs::write(&wal, "old").unwrap();
        let mut options = fs::OpenOptions::new();
        options.read(true).share_mode(0).open(&wal).unwrap()
    };
    // Elsewhere, a directory that isn't writable can't be moved into another one, except by root.
    #[cfg(unix)]
    let set_mode = |mode| {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&wal, fs::Permissions::from_mode(mode)).unwrap();
    };
    #[cfg(unix)]
    {
        fs::create_dir(&wal).unwrap();
        set_mode(0o500);
    }

    let result = history.try_rebuild();

    #[cfg(windows)]
    drop(open);
    #[cfg(unix)]
    if result.is_ok() {
        eprintln!("skipped: the directory was moved, running as root?");
        return;
    }
    #[cfg(unix)]
    set_mode(0o700);
    let error = result.unwrap_err();
    assert!(matches!(error, RebuildError::Io { .. }), "{error}");
    assert_eq!(fs::read(history.db_path()).unwrap(), old);
    assert_eq!(fs::read(&journal).unwrap(), b"old");
    assert!(wal.exists());
    assert_eq!(temporary_files(history.dir.path()), 0);
}

/// On Windows, that can happen while another program has the old database open.
#[cfg(unix)]
#[test]
fn an_old_database_that_cannot_be_deleted_is_named() {
    use std::os::unix::fs::PermissionsExt;

    let history = some_history();
    assert_eq!(history.try_rebuild().unwrap().leftover, None);
    // Can be moved, but only root can delete the file in it.
    let wal = history.dir.path().join("history.db-wal");
    let locked = wal.join("locked");
    fs::create_dir_all(&locked).unwrap();
    fs::write(locked.join("file"), "").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o500)).unwrap();

    let summary = history.try_rebuild().unwrap();

    assert!(!wal.exists());
    let Some(leftover) = summary.leftover else {
        eprintln!("skipped: the directory was deleted, running as root?");
        return;
    };
    let locked = leftover.join("history.db-wal/locked");
    assert!(locked.exists());
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o700)).unwrap();
}

/// Libraries can add the path of a temporary file, as Windows writes it.
#[cfg(unix)]
#[test]
fn a_directory_that_is_not_writable_gives_the_error_of_the_system() {
    use std::os::unix::fs::PermissionsExt;

    let history = some_history();
    let dir = history.dir.path().join("locked");
    fs::create_dir(&dir).unwrap();
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();

    let result = rebuild(&history.archive, None, "main", &dir.join("history.db"));

    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    match result {
        Ok(_) => eprintln!("skipped: the database was written, running as root?"),
        Err(RebuildError::Io { source, .. }) => assert!(source.raw_os_error().is_some()),
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn a_report_that_does_not_parse_stops_the_rebuild() {
    let history = History::new();
    history.add_report(run("1", ""), b"not a report");

    let error = history.try_rebuild().unwrap_err();

    let file = history.archive.path(&history.archive.runs().unwrap()[0]);
    assert!(matches!(error, RebuildError::Report { .. }), "{error}");
    assert!(error.to_string().contains(path(&file)), "{error}");
    assert!(!history.db_path().exists());
    assert_eq!(temporary_files(history.dir.path()), 0);
}

#[test]
fn parents_that_form_a_cycle_stop_the_rebuild_and_leave_the_old_database() {
    let source = function("f", &["a(v > 0);"]);
    // Each run with its parent. The last run continues none of the others by its commit, so
    // the run before it is looked at.
    for (runs, in_cycle) in [
        (&[("a", "b"), ("b", "a")][..], &[0, 1][..]),
        (&[("a", "a")], &[0]),
        (&[("r", ""), ("a", "b"), ("b", "a"), ("c", "?")], &[1, 2]),
        (&[("a", "b"), ("b", "a"), ("c", "b")], &[0, 1]),
    ] {
        let history = History::new();
        fs::write(history.db_path(), "old").unwrap();
        for (commit, parent) in runs {
            history.add(run(commit, parent), &[file("a.js", &source)]);
        }

        let error = history.try_rebuild().unwrap_err();

        assert!(matches!(error, RebuildError::Cycle { .. }), "{error}");
        let message = error.to_string();
        for (i, id) in history.archive.runs().unwrap().iter().enumerate() {
            let named = message.contains(path(&history.archive.path(id)));
            assert_eq!(named, in_cycle.contains(&i), "{runs:?}: {message}");
        }
        assert_eq!(fs::read(history.db_path()).unwrap(), b"old");
        assert_eq!(temporary_files(history.dir.path()), 0);
    }
}

#[test]
fn an_archive_without_runs_is_an_error_and_leaves_the_database_alone() {
    let history = History::new();
    fs::write(history.db_path(), "old").unwrap();

    let error = history.try_rebuild().unwrap_err();

    assert!(matches!(error, RebuildError::NoRuns { .. }), "{error}");
    assert!(error.to_string().contains(path(history.archive.dir())));
    assert_eq!(fs::read(history.db_path()).unwrap(), b"old");
}

#[test]
fn stores_the_reports_of_the_stryker_sample() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stryker-sample");
    let history = History::new();
    let reports = [
        "full.json",
        "incremental.json",
        "incremental-scoped.json",
        "full-after.json",
    ];
    for (i, report) in reports.iter().enumerate() {
        let report = fs::read(fixtures.join("reports").join(report)).unwrap();
        history.add_report(run(&i.to_string(), ""), &report);
    }

    let db = history.rebuild();

    assert_eq!(db.summary.skipped, []);
    for (i, report) in reports.iter().enumerate() {
        let results: i64 = db
            .connection
            .query_row(
                "SELECT count(*) FROM results WHERE run_id = ?1",
                [i as i64 + 1],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(results, 62, "{report}");
    }
}

fn path(path: &Path) -> &str {
    path.to_str().unwrap()
}

fn temporary_files(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|entry| {
            let name = entry.as_ref().unwrap().file_name();
            name.to_string_lossy().starts_with(".tmp-")
        })
        .count()
}
