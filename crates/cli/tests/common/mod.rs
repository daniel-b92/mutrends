//! Real repositories made with the `git` command line, and `mutrends` run as a process in them.

// Each test binary uses its own part of this.
#![allow(dead_code)]

use std::fs;
use std::path::Path;
use std::process::{Command, Output};

use mutrends_archive::{Archive, Run};
use serde_json::{Value, json};
use tempfile::TempDir;

/// The variables `mutrends` reads. The tests may run in CI themselves.
pub const CI_VARIABLES: [&str; 13] = [
    "CI",
    "GITHUB_EVENT_PATH",
    "GITHUB_HEAD_REF",
    "GITHUB_REF",
    "GITHUB_REF_NAME",
    "GITHUB_REF_TYPE",
    "GITHUB_SHA",
    "CI_MERGE_REQUEST_PROJECT_PATH",
    "CI_MERGE_REQUEST_SOURCE_BRANCH_NAME",
    "CI_MERGE_REQUEST_SOURCE_BRANCH_SHA",
    "CI_MERGE_REQUEST_SOURCE_PROJECT_PATH",
    "CI_COMMIT_BRANCH",
    "CI_COMMIT_SHA",
];

pub const SOURCE: &str = "export const add = (a, b) => a + b;\n";

/// Runs `git` in `dir` with a fixed identity and no user or system config.
pub fn git(dir: &Path, args: &[&str]) -> String {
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

pub fn write(dir: &Path, path: &str, content: &str) {
    let path = dir.join(path);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, content).unwrap();
}

pub fn commit_all(dir: &Path) -> String {
    git(dir, &["add", "."]);
    git(dir, &["commit", "-q", "-m", "change"]);
    git(dir, &["rev-parse", "HEAD"])
}

/// A repository with one commit that has `files`, with [`SOURCE`] in each. Reports are written
/// outside of it, in `reports`.
pub struct Repo {
    pub dir: TempDir,
    pub reports: TempDir,
}

impl Repo {
    pub fn new(files: &[&str]) -> Self {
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

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    /// `mutrends ingest` in `dir`, a directory of the repository, on `report`.
    pub fn command(
        &self,
        dir: &str,
        report: &[u8],
        args: &[&str],
        vars: &[(&str, &str)],
    ) -> Command {
        let path = self.reports.path().join("mutation.json");
        fs::write(&path, report).unwrap();
        let mut command = Command::new(env!("CARGO_BIN_EXE_mutrends"));
        command
            .arg("ingest")
            .arg(&path)
            .args(args)
            .current_dir(self.path().join(dir));
        if !args.contains(&"--engine") {
            command.args(["--engine", "stryker"]);
        }
        for name in CI_VARIABLES {
            command.env_remove(name);
        }
        command.envs(vars.iter().copied());
        command
    }

    /// `mutrends` in `dir`, a directory of the repository, with these arguments.
    pub fn mutrends(&self, dir: &str, args: &[&str]) -> Output {
        let mut command = Command::new(env!("CARGO_BIN_EXE_mutrends"));
        command.args(args).current_dir(self.path().join(dir));
        for name in CI_VARIABLES {
            command.env_remove(name);
        }
        command.output().unwrap()
    }

    pub fn ingest_in(
        &self,
        dir: &str,
        report: &[u8],
        args: &[&str],
        vars: &[(&str, &str)],
    ) -> Output {
        self.command(dir, report, args, vars).output().unwrap()
    }

    pub fn ingest(&self, report: &[u8], args: &[&str]) -> Output {
        self.ingest_in("", report, args, &[])
    }

    /// All archived runs, oldest first.
    pub fn runs(&self) -> Vec<Run> {
        let archive = Archive::in_work_tree(self.path());
        let ids = archive.runs().unwrap();
        ids.iter().map(|id| archive.read(id).unwrap()).collect()
    }

    pub fn only_run(&self) -> Run {
        let mut runs = self.runs();
        assert_eq!(runs.len(), 1);
        runs.remove(0)
    }
}

/// A report with one mutant in each of `files`, which all have [`SOURCE`].
pub fn report(files: &[&str]) -> Value {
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
pub fn add_test_file(report: &mut Value, path: &str, source: &str) {
    report["testFiles"][path] = json!({ "source": source, "tests": [] });
}

pub fn bytes(report: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(report).unwrap()
}

#[track_caller]
pub fn succeeded(out: &Output) -> String {
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8(out.stdout.clone()).unwrap()
}

/// The error message of an ingest that failed.
#[track_caller]
pub fn failed(out: &Output) -> String {
    assert_eq!(out.status.code(), Some(1), "{out:?}");
    String::from_utf8(out.stderr.clone()).unwrap()
}

/// The error message of an ingest that failed and stored nothing, in a repository without runs.
#[track_caller]
pub fn refused(repo: &Repo, out: &Output) -> String {
    assert!(!repo.path().join(".mutrends").exists());
    failed(out)
}
