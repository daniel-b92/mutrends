//! `mutrends ingest`, run as a process in real repositories made with the `git` command line.

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use mutrends_archive::{Archive, Mode, Origin, Run};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The variables `mutrends` reads. The tests may run in CI themselves.
const CI_VARIABLES: [&str; 9] = [
    "CI",
    "GITHUB_EVENT_PATH",
    "GITHUB_HEAD_REF",
    "GITHUB_REF_NAME",
    "GITHUB_REF_TYPE",
    "CI_MERGE_REQUEST_PROJECT_PATH",
    "CI_MERGE_REQUEST_SOURCE_BRANCH_NAME",
    "CI_MERGE_REQUEST_SOURCE_PROJECT_PATH",
    "CI_COMMIT_BRANCH",
];

const SOURCE: &str = "export const add = (a, b) => a + b;\n";

/// Runs `git` in `dir` with a fixed identity and no user or system config.
fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args([
            "-c",
            "commit.gpgsign=false",
            "-c",
            "init.defaultBranch=main",
        ])
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .expect("git is installed");
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout).unwrap().trim().to_string()
}

fn write(dir: &Path, path: &str, content: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

fn commit_all(dir: &Path) -> String {
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "change"]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A repository with one commit that has `files`, with [`SOURCE`] in each. Reports are written
/// outside of it, in `reports`.
struct Repo {
    dir: TempDir,
    reports: TempDir,
}

impl Repo {
    fn new(files: &[&str]) -> Self {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"]);
        for file in files {
            write(dir.path(), file, SOURCE);
        }
        commit_all(dir.path());
        Self {
            dir,
            reports: TempDir::new().unwrap(),
        }
    }

    fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `mutrends ingest` in `dir`, a directory of the repository, on `report`.
    fn command(&self, dir: &str, report: &[u8], args: &[&str], vars: &[(&str, &str)]) -> Command {
        let path = self.reports.path().join("mutation.json");
        fs::write(&path, report).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mutrends"));
        command
            .arg("ingest")
            .arg(&path)
            .args(["--engine", "stryker"])
            .args(args)
            .current_dir(self.path().join(dir));
        for name in CI_VARIABLES {
            command.env_remove(name);
        }
        command.envs(vars.iter().copied());
        command
    }

    fn ingest_in(&self, dir: &str, report: &[u8], args: &[&str], vars: &[(&str, &str)]) -> Output {
        self.command(dir, report, args, vars).output().unwrap()
    }

    fn ingest(&self, report: &[u8], args: &[&str]) -> Output {
        self.ingest_in("", report, args, &[])
    }

    /// All archived runs, oldest first.
    fn runs(&self) -> Vec<Run> {
        let archive = Archive::in_work_tree(self.path());
        let ids = archive.runs().unwrap();
        ids.iter().map(|id| archive.read(id).unwrap()).collect()
    }

    fn only_run(&self) -> Run {
        let mut runs = self.runs();
        assert_eq!(runs.len(), 1);
        runs.remove(0)
    }
}

/// A report with one mutant in each of `files`, which all have [`SOURCE`].
fn report(files: &[&str]) -> Value {
    let files: serde_json::Map<String, Value> = files
        .iter()
        .map(|file| {
            let result = json!({
                "language": "javascript",
                "source": SOURCE,
                "mutants": [{
                    "id": "0",
                    "mutatorName": "ArithmeticOperator",
                    "replacement": "a - b",
                    "location": {
                        "start": { "line": 1, "column": 31 },
                        "end": { "line": 1, "column": 36 }
                    },
                    "status": "Survived"
                }]
            });
            (file.to_string(), result)
        })
        .collect();
    json!({
        "schemaVersion": "1.0",
        "framework": { "name": "StrykerJS", "version": "10.2.0" },
        "files": files
    })
}

/// Adds a test file with this source to the report.
fn add_test_file(report: &mut Value, path: &str, source: &str) {
    report["testFiles"][path] = json!({ "source": source, "tests": [] });
}

fn bytes(report: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(report).unwrap()
}

#[track_caller]
fn succeeded(out: &Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// The error message of an ingest that failed.
#[track_caller]
fn failed(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    String::from_utf8(out.stderr.clone()).unwrap()
}

/// The error message of an ingest that failed and stored nothing, in a repository without runs.
#[track_caller]
fn refused(repo: &Repo, out: &Output) -> String {
    assert!(!repo.path().join(".mutrends").exists());
    failed(out)
}

#[test]
fn stores_the_report_with_the_state_of_the_repository() {
    let repo = Repo::new(&["src/a.js"]);
    let first = git(repo.path(), &["rev-parse", "HEAD"]);
    write(repo.path(), "README.md", "read me\n");
    let commit = commit_all(repo.path());
    let report = bytes(&report(&["src/a.js"]));

    let summary = succeeded(&repo.ingest(&report, &[]));

    let run = repo.only_run();
    assert_eq!(run.report, report);
    let metadata = run.metadata;
    assert_eq!(metadata.commit, commit);
    assert_eq!(metadata.parents, [first]);
    assert_eq!(metadata.branch.as_deref(), Some("main"));
    assert!(!metadata.dirty);
    assert_eq!(metadata.engine.name, "stryker");
    assert_eq!(metadata.engine.version.as_deref(), Some("10.2.0"));
    assert_eq!(metadata.mode, Mode::Full);
    assert_eq!(metadata.origin, Origin::Local);
    assert_eq!(metadata.started_at_ms, None);
    assert_eq!(metadata.duration_ms, None);
    assert_eq!(metadata.run_dir, "");
    assert_eq!(metadata.scope, None);

    for expected in [
        &format!("commit:   {} on main", &commit[..12]),
        "engine:   stryker 10.2.0, full run, local",
        "report:   1 mutant in 1 file",
        "statuses: 1 Survived",
    ] {
        assert!(summary.contains(expected), "{expected:?} in {summary}");
    }
    assert!(!summary.contains("Ephemeral"), "{summary}");
}

#[test]
fn takes_the_details_of_the_run_from_the_arguments() {
    let repo = Repo::new(&["a.js"]);
    let args = [
        "--mode",
        "diff",
        "--origin",
        "ci",
        "--branch",
        "topic",
        "--started-at",
        "1700000000",
        "--duration",
        "12.5",
    ];

    succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &args));

    let metadata = repo.only_run().metadata;
    assert_eq!(metadata.mode, Mode::Diff);
    assert_eq!(metadata.origin, Origin::Ci);
    assert_eq!(metadata.branch.as_deref(), Some("topic"));
    assert_eq!(metadata.started_at_ms, Some(1_700_000_000_000));
    assert_eq!(metadata.duration_ms, Some(12_500));
}

#[test]
fn a_report_of_an_incremental_run_says_so_itself() {
    let repo = Repo::new(&["a.js"]);
    let mut report = report(&["a.js"]);
    report["config"] = json!({ "incremental": true });

    succeeded(&repo.ingest(&bytes(&report), &[]));

    assert_eq!(repo.only_run().metadata.mode, Mode::Incremental);
}

#[test]
fn takes_origin_and_the_branch_of_a_detached_head_from_ci() {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["checkout", "-q", "--detach"]);
    let vars = [
        ("CI", "true"),
        ("GITHUB_HEAD_REF", ""),
        ("GITHUB_REF_NAME", "release"),
        ("GITHUB_REF_TYPE", "branch"),
    ];

    succeeded(&repo.ingest_in("", &bytes(&report(&["a.js"])), &[], &vars));

    let metadata = repo.only_run().metadata;
    assert_eq!(metadata.origin, Origin::Ci);
    assert_eq!(metadata.branch.as_deref(), Some("release"));
}

/// The branch recorded for a detached `HEAD` with these variables.
#[track_caller]
fn branch_in_ci(vars: &[(&str, &str)]) -> Option<String> {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["checkout", "-q", "--detach"]);
    succeeded(&repo.ingest_in("", &bytes(&report(&["a.js"])), &[], vars));
    repo.only_run().metadata.branch
}

#[test]
fn a_github_pull_request_from_a_fork_is_not_on_a_branch_of_this_repository() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("event.json");
    let branch = |head_repo: Value| {
        let event = json!({ "pull_request": {
            "head": { "ref": "main", "repo": head_repo },
            "base": { "ref": "main", "repo": { "full_name": "owner/project" } }
        }});
        fs::write(&path, bytes(&event)).unwrap();
        branch_in_ci(&[
            ("GITHUB_HEAD_REF", "main"),
            ("GITHUB_EVENT_PATH", path.to_str().unwrap()),
            // As GitHub sets them for a pull request.
            ("GITHUB_REF_NAME", "7/merge"),
            ("GITHUB_REF_TYPE", "branch"),
        ])
    };

    let own = branch(json!({ "full_name": "owner/project" }));
    assert_eq!(own.as_deref(), Some("main"));
    let fork = branch(json!({ "full_name": "someone/project" }));
    assert_eq!(fork.as_deref(), Some("someone/project:main"));
    // The fork was deleted.
    assert_eq!(branch(Value::Null), None);
}

#[test]
fn a_github_pull_request_from_an_unknown_repository_has_no_branch() {
    let vars = [
        ("GITHUB_HEAD_REF", "main"),
        ("GITHUB_REF_NAME", "7/merge"),
        ("GITHUB_REF_TYPE", "branch"),
    ];

    assert_eq!(branch_in_ci(&vars), None);
}

#[test]
fn a_gitlab_merge_request_from_a_fork_is_not_on_a_branch_of_this_repository() {
    let target = ("CI_MERGE_REQUEST_PROJECT_PATH", "group/project");
    let source = "CI_MERGE_REQUEST_SOURCE_PROJECT_PATH";
    let branch = ("CI_MERGE_REQUEST_SOURCE_BRANCH_NAME", "main");

    let own = branch_in_ci(&[target, branch, (source, "group/project")]);
    assert_eq!(own.as_deref(), Some("main"));
    let fork = branch_in_ci(&[target, branch, (source, "someone/project")]);
    assert_eq!(fork.as_deref(), Some("someone/project:main"));
    assert_eq!(branch_in_ci(&[target, branch]), None);
}

#[test]
fn a_detached_head_outside_ci_has_no_branch() {
    let repo = Repo::new(&["a.js"]);
    git(repo.path(), &["checkout", "-q", "--detach"]);

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &[]));

    assert!(summary.contains("on no branch"), "{summary}");
    assert_eq!(repo.only_run().metadata.branch, None);
}

#[test]
fn the_current_branch_wins_over_the_one_from_ci() {
    let repo = Repo::new(&["a.js"]);
    let vars = [("GITHUB_HEAD_REF", "other")];

    succeeded(&repo.ingest_in("", &bytes(&report(&["a.js"])), &[], &vars));

    assert_eq!(repo.only_run().metadata.branch.as_deref(), Some("main"));
}

#[test]
fn a_run_on_a_dirty_tree_is_ephemeral() {
    let repo = Repo::new(&["a.js", "test.js"]);
    write(repo.path(), "test.js", "// a new test\n");

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(
        summary.contains("Ephemeral") && summary.contains("Tracked files differ"),
        "{summary}"
    );
}

#[test]
fn a_run_that_mutated_an_untracked_file_is_ephemeral() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "new.js", SOURCE);

    let summary = succeeded(&repo.ingest(&bytes(&report(&["a.js", "new.js"])), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(
        summary.contains("Git doesn't track files of the report: new.js"),
        "{summary}"
    );
}

#[test]
fn a_second_run_is_not_made_dirty_by_the_archive_of_the_first() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));

    succeeded(&repo.ingest(&report, &[]));
    succeeded(&repo.ingest(&report, &["--again"]));

    let runs = repo.runs();
    assert_eq!(runs.len(), 2);
    assert!(runs.iter().all(|run| !run.metadata.dirty));
}

#[test]
fn a_report_is_stored_once_per_commit() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));

    succeeded(&repo.ingest(&report, &[]));
    let second = succeeded(&repo.ingest(&report, &[]));

    assert!(second.contains("nothing stored"), "{second}");
    assert_eq!(repo.runs().len(), 1);

    succeeded(&repo.ingest(&report, &["--again"]));
    assert_eq!(repo.runs().len(), 2);
}

#[test]
fn a_report_left_over_from_another_commit_is_refused() {
    let repo = Repo::new(&["a.js"]);
    let report = bytes(&report(&["a.js"]));
    succeeded(&repo.ingest(&report, &[]));
    let first = repo.only_run().metadata.commit;
    write(repo.path(), "README.md", "read me\n");
    commit_all(repo.path());

    let error = failed(&repo.ingest(&report, &[]));

    assert!(
        error.contains(&first) && error.contains("--again"),
        "{error}"
    );
    assert_eq!(repo.runs().len(), 1);

    // The engine did run again. From then on, the report is one of this commit too.
    succeeded(&repo.ingest(&report, &["--again"]));
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");
    assert_eq!(repo.runs().len(), 2);
}

#[test]
fn an_ephemeral_run_does_not_stand_in_for_a_clean_one() {
    let repo = Repo::new(&["a.js", "lock"]);
    let report = bytes(&report(&["a.js"]));
    write(repo.path(), "lock", "changed\n");
    succeeded(&repo.ingest(&report, &[]));
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");

    git(repo.path(), &["checkout", "-q", "lock"]);
    succeeded(&repo.ingest(&report, &[]));

    let dirty: Vec<bool> = repo.runs().iter().map(|run| run.metadata.dirty).collect();
    assert_eq!(dirty, [true, false]);

    // The other way round, the clean run says it all.
    write(repo.path(), "lock", "changed\n");
    let repeated = succeeded(&repo.ingest(&report, &[]));
    assert!(repeated.contains("nothing stored"), "{repeated}");
}

#[test]
fn a_report_ingested_before_the_commit_can_be_ingested_after_it() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "new.js", SOURCE);
    let report = bytes(&report(&["a.js", "new.js"]));
    succeeded(&repo.ingest(&report, &[]));
    let commit = commit_all(repo.path());

    succeeded(&repo.ingest(&report, &[]));

    let runs = repo.runs();
    assert_eq!(runs.len(), 2);
    assert!(!runs[1].metadata.dirty);
    assert_eq!(runs[1].metadata.commit, commit);
}

#[test]
fn finds_the_run_directory_of_a_package() {
    let repo = Repo::new(&["packages/a/src/a.js"]);
    let report = bytes(&report(&["src/a.js"]));
    let mut with_root = serde_json::from_slice::<Value>(&report).unwrap();
    with_root["projectRoot"] = repo.path().join("packages/a").to_str().unwrap().into();

    // From `projectRoot`, from `--run-dir` and from the current directory.
    let summary = succeeded(&repo.ingest(&bytes(&with_root), &[]));
    succeeded(&repo.ingest(&report, &["--run-dir", "packages/a", "--again"]));
    succeeded(&repo.ingest_in("packages/a", &report, &["--again"], &[]));

    assert!(summary.contains("run dir:  packages/a"), "{summary}");
    let runs = repo.runs();
    assert_eq!(runs.len(), 3);
    for run in runs {
        assert_eq!(run.metadata.run_dir, "packages/a");
        assert!(!run.metadata.dirty);
    }
}

#[test]
fn a_project_root_of_another_machine_is_ignored() {
    let repo = Repo::new(&["a.js"]);
    let elsewhere = TempDir::new().unwrap();
    let mut report = report(&["a.js"]);
    report["projectRoot"] = elsewhere.path().to_str().unwrap().into();

    succeeded(&repo.ingest(&bytes(&report), &[]));

    assert_eq!(repo.only_run().metadata.run_dir, "");
}

#[test]
fn a_wrong_run_directory_is_refused() {
    let repo = Repo::new(&["packages/a/src/a.js"]);
    let report = bytes(&report(&["src/a.js"]));

    let error = refused(&repo, &repo.ingest(&report, &[]));
    assert!(error.contains("is the run directory right?"), "{error}");

    let outside = TempDir::new().unwrap();
    let args = ["--run-dir", outside.path().to_str().unwrap()];
    refused(&repo, &repo.ingest(&report, &args));
}

#[test]
fn a_report_of_other_code_is_refused() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "a.js", "export const add = 1;\n");
    commit_all(repo.path());

    let error = refused(&repo, &repo.ingest(&bytes(&report(&["a.js"])), &[]));

    assert!(error.contains("a.js differs"), "{error}");
}

#[test]
fn a_report_of_other_tests_is_refused() {
    let repo = Repo::new(&["a.js", "a.test.js"]);
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "a.test.js", SOURCE);
    let report = bytes(&report);

    write(repo.path(), "a.test.js", "// a better test\n");
    commit_all(repo.path());
    let error = refused(&repo, &repo.ingest(&report, &[]));
    assert!(error.contains("a.test.js differs"), "{error}");

    git(repo.path(), &["rm", "-q", "a.test.js"]);
    commit_all(repo.path());
    let error = refused(&repo, &repo.ingest(&report, &[]));
    assert!(error.contains("\"a.test.js\" is not in"), "{error}");
}

#[test]
fn a_run_with_an_untracked_test_file_is_ephemeral() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "new.test.js", SOURCE);
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "new.test.js", SOURCE);

    let summary = succeeded(&repo.ingest(&bytes(&report), &[]));

    assert!(repo.only_run().metadata.is_ephemeral());
    assert!(summary.contains("report: new.test.js"), "{summary}");
}

/// Compiled tests, tests the report has no source for, and tests outside the repository.
#[test]
fn test_files_that_cannot_belong_to_a_commit_are_not_compared() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), ".gitignore", "dist/\n");
    commit_all(repo.path());
    write(repo.path(), "dist/a.test.js", "// compiled again\n");
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "dist/a.test.js", SOURCE);
    add_test_file(&mut report, "dist/deleted.test.js", SOURCE);
    add_test_file(&mut report, "../a.test.js", SOURCE);
    report["testFiles"][""] = json!({ "tests": [] });

    succeeded(&repo.ingest(&bytes(&report), &[]));

    assert!(!repo.only_run().metadata.dirty);
}

#[test]
fn a_tracked_test_file_is_compared_even_if_a_gitignore_matches_it() {
    let repo = Repo::new(&["a.js", "dist/a.test.js"]);
    write(repo.path(), ".gitignore", "dist/\n");
    write(repo.path(), "dist/a.test.js", "// a better test\n");
    commit_all(repo.path());
    let mut report = report(&["a.js"]);
    add_test_file(&mut report, "dist/a.test.js", SOURCE);

    let error = refused(&repo, &repo.ingest(&bytes(&report), &[]));

    assert!(error.contains("dist/a.test.js differs"), "{error}");
}

#[test]
fn a_report_without_files_is_refused() {
    let repo = Repo::new(&["a.js"]);

    let error = refused(&repo, &repo.ingest(&bytes(&report(&[])), &[]));

    assert!(error.contains("no mutated files"), "{error}");
}

/// The run is stored by then, and a failure would make the caller store it again.
#[test]
fn a_summary_that_nobody_reads_does_not_fail_the_ingest() {
    let repo = Repo::new(&["a.js"]);
    let (reader, writer) = std::io::pipe().unwrap();
    drop(reader);

    let out = repo
        .command("", &bytes(&report(&["a.js"])), &[], &[])
        .stdout(writer)
        .output()
        .unwrap();

    succeeded(&out);
    assert_eq!(String::from_utf8_lossy(&out.stderr), "");
    repo.only_run();
}

#[cfg(target_os = "linux")]
#[test]
fn a_summary_that_cannot_be_written_is_only_a_warning() {
    let repo = Repo::new(&["a.js"]);
    let full = fs::OpenOptions::new()
        .write(true)
        .open("/dev/full")
        .unwrap();

    let out = repo
        .command("", &bytes(&report(&["a.js"])), &[], &[])
        .stdout(full)
        .output()
        .unwrap();

    succeeded(&out);
    let warning = String::from_utf8_lossy(&out.stderr);
    assert!(warning.starts_with("warning:"), "{warning}");
    repo.only_run();
}

#[test]
fn line_endings_of_the_checkout_do_not_matter() {
    let repo = Repo::new(&["a.js"]);
    write(repo.path(), "a.js", &SOURCE.replace('\n', "\r\n"));
    commit_all(repo.path());

    succeeded(&repo.ingest(&bytes(&report(&["a.js"])), &[]));
}

#[test]
fn a_path_out_of_the_work_tree_is_refused() {
    let repo = Repo::new(&["a.js"]);

    for key in ["../a.js", "/a.js"] {
        let error = refused(&repo, &repo.ingest(&bytes(&report(&[key])), &[]));
        assert!(error.contains("leads out of the work tree"), "{error}");
    }
}

#[test]
fn an_invalid_report_is_refused() {
    let repo = Repo::new(&["a.js"]);

    let error = refused(&repo, &repo.ingest(b"{}", &[]));

    assert!(error.contains("invalid mutation testing report"), "{error}");
}

/// The reports StrykerJS wrote for the sample project, ingested for the sources they were
/// made from.
#[test]
fn ingests_the_stryker_fixtures() {
    let fixtures = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stryker-sample");
    for (name, mode) in [
        ("full.json", Mode::Incremental),
        ("full-after.json", Mode::Full),
        ("incremental.json", Mode::Incremental),
        ("incremental-scoped.json", Mode::Incremental),
    ] {
        let report = fs::read(fixtures.join("reports").join(name)).unwrap();
        let parsed: Value = serde_json::from_slice(&report).unwrap();
        let repo = Repo::new(&["README.md"]);
        for files in ["files", "testFiles"] {
            for (path, file) in parsed[files].as_object().unwrap() {
                write(repo.path(), path, file["source"].as_str().unwrap());
            }
        }
        commit_all(repo.path());

        let summary = succeeded(&repo.ingest(&report, &[]));

        assert!(summary.contains("62 mutants in 2 files"), "{summary}");
        let run = repo.only_run();
        assert_eq!(run.report, report, "{name}");
        assert_eq!(run.metadata.mode, mode, "{name}");
        assert!(!run.metadata.dirty, "{name}");
    }
}
