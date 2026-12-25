//! The local archive on a real file system.

use std::fs;
use std::io::{Read, Write};
use std::path::Path;

use flate2::Compression;
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use mutrends_archive::{
    Archive, ArchiveError, Engine, LineRange, Mode, Origin, RunId, RunMetadata, ScopedFile, shown,
    shown_in,
};
use tempfile::TempDir;

#[test]
fn paths_are_shown_as_users_write_them() {
    for (path, expected) in [
        (r"\\?\C:\repo\a.js", r"C:\repo\a.js"),
        (r"\\?\UNC\server\share\repo", r"\\server\share\repo"),
        (r"\\?\Volume{1}\repo", r"\\?\Volume{1}\repo"),
        (r"C:\repo", r"C:\repo"),
        ("/repo/a.js", "/repo/a.js"),
    ] {
        assert_eq!(shown(Path::new(path)), expected);
    }
}

#[test]
fn paths_in_errors_are_shown_as_users_write_them() {
    let root = Path::new(r"\\?\C:\repo");
    for (error, expected) in [
        (r"can't open \\?\C:\repo\.git", r"can't open C:\repo\.git"),
        (
            r#"can't open "\\\\?\\C:\\repo\\.git""#,
            r#"can't open "C:\\repo\\.git""#,
        ),
        ("not found", "not found"),
    ] {
        assert_eq!(shown_in(error, root), expected);
    }
    assert_eq!(
        shown_in("in /repo/.git", Path::new("/repo")),
        "in /repo/.git"
    );
    assert_eq!(shown_in("not found", Path::new("")), "not found");
}

fn metadata(recorded_at_ms: u64) -> RunMetadata {
    RunMetadata {
        recorded_at_ms,
        commit: "1111111111111111111111111111111111111111".to_string(),
        parents: vec!["2222222222222222222222222222222222222222".to_string()],
        branch: Some("main".to_string()),
        dirty: false,
        engine: Engine {
            name: "stryker".to_string(),
            version: Some("10.2.0".to_string()),
        },
        mode: Mode::Diff,
        origin: Origin::Ci,
        started_at_ms: Some(1_000),
        duration_ms: Some(2_000),
        run_dir: "packages/app".to_string(),
        scope: Some(vec![
            ScopedFile {
                path: "packages/app/src/a.ts".to_string(),
                lines: Some(vec![LineRange { start: 3, end: 7 }]),
            },
            ScopedFile {
                path: "packages/app/src/b.ts".to_string(),
                lines: None,
            },
        ]),
    }
}

fn gzip(content: &[u8]) -> Vec<u8> {
    let mut gzip = GzEncoder::new(Vec::new(), Compression::default());
    gzip.write_all(content).unwrap();
    gzip.finish().unwrap()
}

fn gunzip(path: &Path) -> Vec<u8> {
    let mut content = Vec::new();
    GzDecoder::new(fs::File::open(path).unwrap())
        .read_to_end(&mut content)
        .unwrap();
    content
}

/// The names of everything in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

/// Puts `content`, gzipped, into the archive under a made-up id, and returns that id.
fn plant(archive: &Archive, content: &[u8]) -> RunId {
    fs::create_dir_all(archive.dir()).unwrap();
    fs::write(archive.dir().join("planted.run.gz"), gzip(content)).unwrap();
    archive.runs().unwrap().pop().unwrap()
}

#[test]
fn a_run_is_read_back_as_it_was_appended() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    // Line breaks, a CR, no final newline, a BOM, bytes that are no UTF-8, and nothing at all.
    let reports: [&[u8]; 3] = [b"\xef\xbb\xbf{\r\n  \"a\": 1\n}", b"\n\n\0\xff\n", b""];
    let mut empty = metadata(1);
    empty.parents = Vec::new();
    empty.branch = None;
    empty.engine.version = None;
    empty.started_at_ms = None;
    empty.duration_ms = None;
    empty.run_dir = String::new();
    empty.scope = None;
    // A line break in a value must not end the metadata line.
    let mut awkward = metadata(2);
    awkward.branch = Some("a\nb".to_string());
    awkward.scope = Some(Vec::new());

    for metadata in [empty, awkward] {
        for report in reports {
            let id = archive.append(&metadata, report).unwrap();

            let run = archive.read(&id).unwrap();

            assert_eq!(run.metadata, metadata);
            assert_eq!(run.report, report);
        }
    }
}

#[test]
fn the_file_is_a_metadata_line_followed_by_the_report() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let report = b"{\n  \"schemaVersion\": \"2\"\n}\n";

    let id = archive.append(&metadata(42), report).unwrap();

    assert_eq!(names(dir.path()), [format!("{id}.run.gz")]);
    assert!(id.as_str().starts_with("0000000000042-"), "{id}");
    let content = gunzip(&dir.path().join(format!("{id}.run.gz")));
    let end = content.iter().position(|&byte| byte == b'\n').unwrap();
    assert_eq!(&content[end + 1..], report);
    let line: serde_json::Value = serde_json::from_slice(&content[..end]).unwrap();
    assert_eq!(line["format"], 1);
    assert_eq!(line["recordedAtMs"], 42);
    assert_eq!(line["mode"], "diff");
    assert_eq!(line["origin"], "ci");
}

/// Archives outlive the code that wrote them. If this fails, old runs have become unreadable:
/// make the new field optional, or raise the format and keep reading this one.
#[test]
fn a_format_1_run_stays_readable() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let id = plant(
        &archive,
        br#"{"format":1,"recordedAtMs":5,"commit":"abc","parents":[],"branch":null,"dirty":true,"engine":{"name":"stryker","version":null},"mode":"incremental","origin":"local","startedAtMs":null,"durationMs":null,"runDir":"","scope":[{"path":"a.ts","lines":[{"start":1,"end":2}]}]}
report"#,
    );

    let run = archive.read(&id).unwrap();

    assert_eq!(run.report, b"report");
    assert!(run.metadata.is_ephemeral());
    assert_eq!(run.metadata.mode, Mode::Incremental);
    assert_eq!(run.metadata.origin, Origin::Local);
    let scope = run.metadata.scope.unwrap();
    assert_eq!(scope[0].lines, Some(vec![LineRange { start: 1, end: 2 }]));
}

#[test]
fn optional_fields_may_be_left_out_and_unknown_ones_are_ignored() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let id = plant(
        &archive,
        br#"{"format":1,"recordedAtMs":5,"commit":"abc","parents":[],"dirty":false,"engine":{"name":"stryker"},"mode":"full","origin":"ci","runDir":"","somethingNew":{"a":1}}
"#,
    );

    let run = archive.read(&id).unwrap();

    assert!(run.metadata.branch.is_none());
    assert!(run.metadata.scope.is_none());
    assert!(!run.metadata.is_ephemeral());
}

/// `metadata(5)` with the report `report`, as format 1 stores it. Every field has a value, since a
/// renamed optional field would otherwise pass for one that isn't set.
///
/// Never edit this: runs like it are in archives already. If the format changes, add another
/// sample and keep reading this one.
const FORMAT_1: &str = concat!(
    r#"{"format":1,"recordedAtMs":5,"commit":"1111111111111111111111111111111111111111","#,
    r#""parents":["2222222222222222222222222222222222222222"],"branch":"main","dirty":false,"#,
    r#""engine":{"name":"stryker","version":"10.2.0"},"mode":"diff","origin":"ci","#,
    r#""startedAtMs":1000,"durationMs":2000,"runDir":"packages/app","#,
    r#""scope":[{"path":"packages/app/src/a.ts","lines":[{"start":3,"end":7}]},"#,
    r#"{"path":"packages/app/src/b.ts","lines":null}]}"#,
    "\nreport"
);

/// If this fails, values of old runs are lost or misread, maybe without an error.
#[test]
fn every_field_of_a_format_1_run_is_read() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let id = plant(&archive, FORMAT_1.as_bytes());

    let run = archive.read(&id).unwrap();

    assert_eq!(run.metadata, metadata(5));
    assert_eq!(run.report, b"report");
}

/// If this fails, the format has changed: see "Changing the format" in the crate docs for whether
/// that needs a new `FORMAT`.
#[test]
fn a_run_is_written_as_format_1() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());

    let id = archive.append(&metadata(5), b"report").unwrap();

    let content = gunzip(&dir.path().join(format!("{id}.run.gz")));
    assert_eq!(String::from_utf8(content).unwrap(), FORMAT_1);
}

/// Another mode or origin needs a new `FORMAT`: older readers take a name they don't know for
/// damage.
#[test]
fn modes_and_origins_keep_their_names() {
    let modes = [
        (Mode::Full, "full"),
        (Mode::Diff, "diff"),
        (Mode::Incremental, "incremental"),
    ];
    for (mode, name) in modes {
        assert_eq!(serde_json::to_value(mode).unwrap(), name);
        assert_eq!(serde_json::from_value::<Mode>(name.into()).unwrap(), mode);
    }
    for (origin, name) in [(Origin::Ci, "ci"), (Origin::Local, "local")] {
        assert_eq!(serde_json::to_value(origin).unwrap(), name);
        let read: Origin = serde_json::from_value(name.into()).unwrap();
        assert_eq!(read, origin);
    }
}

#[cfg(unix)]
#[test]
fn a_run_file_has_the_permissions_of_any_new_file() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path().join("archive"));
    let id = archive.append(&metadata(1), b"report").unwrap();
    let plain = dir.path().join("plain");
    fs::write(&plain, "x").unwrap();

    let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode();

    let run = archive.dir().join(format!("{id}.run.gz"));
    assert_eq!(mode(&run), mode(&plain));
}

#[test]
fn a_run_cannot_be_replaced() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let id = archive.append(&metadata(1), b"report").unwrap();
    let path = dir.path().join(format!("{id}.run.gz"));
    // Stands for any content under that name: it must survive.
    fs::write(&path, b"first").unwrap();

    let error = archive.append(&metadata(1), b"report").unwrap_err();

    assert!(
        matches!(&error, ArchiveError::AlreadyArchived(other) if *other == id),
        "{error}"
    );
    assert_eq!(fs::read(&path).unwrap(), b"first");
    // No temporary file stays behind.
    assert_eq!(names(dir.path()), [format!("{id}.run.gz")]);
}

#[test]
fn different_runs_get_different_ids() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let mut other_commit = metadata(1);
    other_commit.commit = "3".repeat(40);

    archive.append(&metadata(1), b"report").unwrap();
    archive.append(&metadata(1), b"other report").unwrap();
    archive.append(&other_commit, b"report").unwrap();
    archive.append(&metadata(2), b"report").unwrap();

    assert_eq!(archive.runs().unwrap().len(), 4);
}

#[test]
fn runs_are_listed_by_the_time_they_were_recorded() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    // Numbers of different lengths, which sort wrongly without padding.
    let times = [1_000, 5, 1_800_000_000_000, 20];
    for time in times {
        archive.append(&metadata(time), b"report").unwrap();
    }

    let recorded: Vec<_> = archive
        .runs()
        .unwrap()
        .iter()
        .map(|id| archive.read(id).unwrap().metadata.recorded_at_ms)
        .collect();

    assert_eq!(recorded, [5, 20, 1_000, 1_800_000_000_000]);
}

#[test]
fn other_files_are_not_runs() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    for name in [".tmp-abc", ".tmp-abc.run.gz", "notes.txt", "a.run.gz.bak"] {
        fs::write(dir.path().join(name), "x").unwrap();
    }

    assert_eq!(archive.runs().unwrap(), []);
}

#[test]
fn an_archive_that_does_not_exist_is_empty_and_is_not_created_by_reading() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::in_work_tree(dir.path());

    assert_eq!(archive.runs().unwrap(), []);
    assert!(names(dir.path()).is_empty());
}

#[test]
fn damaged_files_are_errors() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let report = "report ".repeat(1_000);
    let id = archive.append(&metadata(1), report.as_bytes()).unwrap();
    let path = dir.path().join(format!("{id}.run.gz"));
    let whole = fs::read(&path).unwrap();
    let mut flipped = whole.clone();
    let checksum = flipped.len() - 8;
    flipped[checksum] ^= 1;

    for damaged in [
        &whole[..0],
        &whole[..10],
        &whole[..whole.len() / 2],
        &whole[..whole.len() - 1],
        &flipped,
        b"not gzip",
        &gzip(b"no line break"),
        &gzip(b"{}\nreport"),
        &gzip(br#"{"format":1}"#),
        &gzip(b"{\"format\":1}\nreport"),
    ] {
        fs::write(&path, damaged).unwrap();

        let error = archive.read(&id).unwrap_err();

        assert!(matches!(error, ArchiveError::Corrupt { .. }), "{error}");
    }
}

#[test]
fn a_newer_format_is_reported_as_such() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let id = plant(&archive, b"{\"format\":2,\"mode\":\"new\"}\nreport");

    let error = archive.read(&id).unwrap_err();

    assert!(
        matches!(error, ArchiveError::UnsupportedFormat { format: 2, .. }),
        "{error}"
    );
}

#[test]
fn the_work_tree_archive_keeps_itself_out_of_git() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::in_work_tree(dir.path());
    assert_eq!(archive.dir(), dir.path().join(".mutrends/archive"));

    archive.append(&metadata(1), b"report").unwrap();

    let gitignore = dir.path().join(".mutrends/.gitignore");
    assert_eq!(fs::read_to_string(&gitignore).unwrap(), "*\n");

    // One that is there already is left alone.
    fs::write(&gitignore, "mine\n").unwrap();
    archive.append(&metadata(2), b"report").unwrap();

    assert_eq!(fs::read_to_string(&gitignore).unwrap(), "mine\n");
}

/// Kills the first append at its first write, by running this test again in a process that may
/// not write to files.
#[cfg(unix)]
#[test]
fn an_interrupted_first_append_does_not_leave_the_archive_visible_to_git() {
    use std::process::Command;

    const ROOT: &str = "MUTRENDS_TEST_INTERRUPTED_ROOT";
    if let Some(root) = std::env::var_os(ROOT) {
        let _ = Archive::in_work_tree(Path::new(&root)).append(&metadata(1), b"report");
        return;
    }

    let dir = TempDir::new().unwrap();
    let interrupted = Command::new("sh")
        .args(["-c", "ulimit -c 0; ulimit -f 0; exec \"$0\" \"$@\""])
        .arg(std::env::current_exe().unwrap())
        .arg("--exact")
        .arg("an_interrupted_first_append_does_not_leave_the_archive_visible_to_git")
        .env(ROOT, dir.path())
        .output()
        .unwrap();
    assert!(!interrupted.status.success(), "{interrupted:?}");
    assert!(dir.path().join(".mutrends").exists(), "{interrupted:?}");
    let archive = Archive::in_work_tree(dir.path());
    assert_eq!(archive.runs().unwrap(), []);

    archive.append(&metadata(2), b"report").unwrap();

    let gitignore = dir.path().join(".mutrends/.gitignore");
    assert_eq!(fs::read_to_string(&gitignore).unwrap(), "*\n");
}

#[cfg(unix)]
#[test]
fn a_failed_append_has_not_stored_the_run() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path().join("archive"));
    fs::create_dir(archive.dir()).unwrap();
    let set_mode =
        |mode| fs::set_permissions(archive.dir(), fs::Permissions::from_mode(mode)).unwrap();
    // Files can be created in it, but it can't be opened, except by root.
    set_mode(0o300);

    let result = archive.append(&metadata(1), b"report");

    set_mode(0o700);
    let stored: Vec<_> = result.into_iter().collect();
    assert_eq!(archive.runs().unwrap(), stored);
}

/// Libraries can add the path of a temporary file, as Windows writes it.
#[cfg(unix)]
#[test]
fn a_directory_that_is_not_writable_gives_the_error_of_the_system() {
    use std::os::unix::fs::PermissionsExt;

    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o500)).unwrap();

    let result = archive.append(&metadata(1), b"report");

    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o700)).unwrap();
    match result {
        Ok(_) => eprintln!("skipped: the run was stored, running as root?"),
        Err(ArchiveError::Io { source, .. }) => assert!(source.raw_os_error().is_some()),
        Err(error) => panic!("{error}"),
    }
}

#[test]
fn a_file_that_cannot_be_read_is_not_reported_as_damaged() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    // Opening a directory works on Unix, only reading it fails.
    fs::create_dir(dir.path().join("planted.run.gz")).unwrap();
    let id = archive.runs().unwrap().pop().unwrap();

    let error = archive.read(&id).unwrap_err();

    assert!(matches!(error, ArchiveError::Io { .. }), "{error}");
}

#[test]
fn the_metadata_is_read_without_the_report() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    let id = archive.append(&metadata(1), b"report\n").unwrap();
    assert_eq!(archive.metadata(&id).unwrap(), metadata(1));

    let newer = plant(&archive, b"{\"format\":2}\n");
    let error = archive.metadata(&newer).unwrap_err();
    assert!(
        matches!(error, ArchiveError::UnsupportedFormat { format: 2, .. }),
        "{error}"
    );
    for content in [&b"{\"format\":1}"[..], b"not json\n", b""] {
        let damaged = plant(&archive, content);
        let error = archive.metadata(&damaged).unwrap_err();
        assert!(matches!(error, ArchiveError::Corrupt { .. }), "{error}");
    }
}

#[test]
fn finds_the_runs_that_have_a_report() {
    let dir = TempDir::new().unwrap();
    let archive = Archive::new(dir.path());
    assert_eq!(archive.with_report(b"report").unwrap(), []);

    let first = archive.append(&metadata(1), b"report").unwrap();
    // As long as the first one, but not the same.
    archive.append(&metadata(2), b"REPORT").unwrap();
    archive.append(&metadata(3), b"longer report").unwrap();
    let last = archive.append(&metadata(4), b"report").unwrap();

    assert_eq!(
        archive.with_report(b"report").unwrap(),
        [(first, metadata(1)), (last, metadata(4))]
    );
    assert_eq!(archive.with_report(b"other").unwrap(), []);
}
