//! Archives of small reports built in the tests, and what a rebuild makes of them.
//!
//! The mutants of a source are its places of `v > 0`, at most one per line. Each is named after
//! its line.

// Each test binary uses its own part of this.
#![allow(dead_code)]

use std::cell::Cell;
use std::collections::BTreeMap;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use mutrends_archive::{Archive, Engine, Mode, Origin, RunMetadata};
use mutrends_ingest::git::Commits;
use mutrends_store::{RebuildError, Summary, rebuild};
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Value, json};
use tempfile::TempDir;

const TEXT: &str = "v > 0";

/// Runs `git` in `dir` with a fixed identity and no user or system config, gives it `input`, and
/// returns what it prints.
pub fn git(dir: &Path, arguments: &[&str], input: &str) -> String {
    let mut child = Command::new("git")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-c", "core.autocrlf=false"])
        .args(["-c", "init.defaultBranch=main"])
        .args(arguments)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("git is installed");
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    assert!(output.status.success(), "git {arguments:?}");
    String::from_utf8(output.stdout).unwrap().trim().to_string()
}

/// A file of a report: all mutants of the source, or those of the named lines.
#[derive(Clone)]
pub struct File {
    pub path: String,
    pub source: String,
    pub only: Option<Vec<String>>,
    /// The status of the mutant of a line, and whether the engine reused it. The others are fresh
    /// and `Survived`.
    pub outcomes: BTreeMap<String, (String, bool)>,
}

impl File {
    /// With this status for the mutant of the line.
    pub fn status(mut self, line: &str, status: &str) -> Self {
        let outcome = (status.to_string(), false);
        self.outcomes.insert(line.to_string(), outcome);
        self
    }

    /// With this status for the mutant of the line, which the engine took over from an earlier
    /// run. Only an incremental run has such results.
    pub fn reused(mut self, line: &str, status: &str) -> Self {
        let outcome = (status.to_string(), true);
        self.outcomes.insert(line.to_string(), outcome);
        self
    }
}

pub fn file(path: &str, source: &str) -> File {
    File {
        path: path.to_string(),
        source: source.to_string(),
        only: None,
        outcomes: BTreeMap::new(),
    }
}

/// Like [`file`], but only with the mutants of these lines.
pub fn some(path: &str, source: &str, only: &[&str]) -> File {
    File {
        only: Some(only.iter().map(|line| line.to_string()).collect()),
        ..file(path, source)
    }
}

/// A function `name` with these lines.
pub fn function(name: &str, lines: &[&str]) -> String {
    let body: String = lines.iter().map(|line| format!("  {line}\n")).collect();
    format!("function {name}(v) {{\n{body}}}\n")
}

/// Where each mutant of `source` is: its name, line and column.
fn places(source: &str) -> Vec<(String, usize, usize)> {
    let lines = source.split('\n').enumerate();
    lines
        .filter_map(|(i, line)| {
            let column = line.find(TEXT)? + 1;
            Some((line.trim().to_string(), i + 1, column))
        })
        .collect()
}

pub fn report(files: &[File]) -> Value {
    let files: serde_json::Map<String, Value> = files
        .iter()
        .map(|file| {
            let mutants: Vec<Value> = places(&file.source)
                .into_iter()
                .filter(|(name, ..)| file.only.as_ref().is_none_or(|only| only.contains(name)))
                .enumerate()
                .map(|(i, (name, line, column))| {
                    let (status, reused) = match file.outcomes.get(&name) {
                        Some((status, reused)) => (status.as_str(), *reused),
                        None => ("Survived", false),
                    };
                    let mut mutant = json!({
                        "id": i.to_string(),
                        "mutatorName": "ConditionalExpression",
                        "replacement": "true",
                        "location": {
                            "start": { "line": line, "column": column },
                            "end": { "line": line, "column": column + TEXT.len() }
                        },
                        "status": status
                    });
                    // How StrykerJS marks a result that it carried over.
                    if reused {
                        mutant["relativeFileName"] = file.path.clone().into();
                    }
                    mutant
                })
                .collect();
            let result = json!({
                "language": "javascript",
                "source": file.source,
                "mutants": mutants,
            });
            (file.path.clone(), result)
        })
        .collect();
    let framework = json!({ "name": "StrykerJS" });
    json!({ "schemaVersion": "2", "framework": framework, "files": files })
}

/// A run to archive.
pub struct Run {
    pub metadata: RunMetadata,
}

/// A clean full run of `commit` on `main`, whose parent is `parent`, if that isn't empty.
pub fn run(commit: &str, parent: &str) -> Run {
    Run {
        metadata: RunMetadata {
            recorded_at_ms: 0,
            commit: commit.to_string(),
            parents: parent.split_whitespace().map(str::to_string).collect(),
            branch: Some("main".to_string()),
            dirty: false,
            engine: Engine {
                name: "stryker".to_string(),
                version: None,
            },
            mode: Mode::Full,
            origin: Origin::Ci,
            started_at_ms: None,
            duration_ms: None,
            run_dir: String::new(),
            scope: None,
        },
    }
}

impl Run {
    pub fn branch(mut self, branch: &str) -> Self {
        self.metadata.branch = Some(branch.to_string());
        self
    }

    pub fn diff(mut self) -> Self {
        self.metadata.mode = Mode::Diff;
        self
    }

    pub fn incremental(mut self) -> Self {
        self.metadata.mode = Mode::Incremental;
        self
    }

    pub fn dirty(mut self) -> Self {
        self.metadata.dirty = true;
        self
    }

    pub fn engine(mut self, engine: &str) -> Self {
        self.metadata.engine.name = engine.to_string();
        self
    }

    pub fn dir(mut self, dir: &str) -> Self {
        self.metadata.run_dir = dir.to_string();
        self
    }
}

pub struct History {
    pub dir: TempDir,
    pub archive: Archive,
    recorded: Cell<u64>,
}

impl History {
    pub fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let archive = Archive::new(dir.path().join("archive"));
        Self {
            dir,
            archive,
            recorded: Cell::new(0),
        }
    }

    /// Archives a run after those before, and returns its number, from 0.
    pub fn add(&self, run: Run, files: &[File]) -> usize {
        self.add_report(run, report(files).to_string().as_bytes())
    }

    pub fn add_report(&self, mut run: Run, report: &[u8]) -> usize {
        let number = self.recorded.get();
        self.recorded.set(number + 1);
        run.metadata.recorded_at_ms = 1_000 + number;
        self.archive.append(&run.metadata, report).unwrap();
        number as usize
    }

    pub fn db_path(&self) -> PathBuf {
        self.dir.path().join("history.db")
    }

    pub fn try_rebuild(&self) -> Result<Summary, RebuildError> {
        rebuild(&self.archive, None, "main", &self.db_path())
    }

    pub fn rebuild(&self) -> Db {
        self.open(self.try_rebuild().unwrap())
    }

    /// Like [`History::rebuild`], with the repository that contains `dir`.
    pub fn rebuild_in(&self, dir: &Path) -> Db {
        let commits = Commits::open(dir).unwrap();
        let summary = rebuild(&self.archive, Some(&commits), "main", &self.db_path());
        self.open(summary.unwrap())
    }

    fn open(&self, summary: Summary) -> Db {
        Db {
            connection: Connection::open(self.db_path()).unwrap(),
            summary,
        }
    }
}

pub struct Db {
    pub connection: Connection,
    pub summary: Summary,
}

impl Db {
    /// The mutant of each result of the run, by the file and the line of the result.
    pub fn results(&self, run: usize) -> BTreeMap<(String, i64), i64> {
        let mut query = self
            .connection
            .prepare(
                "SELECT path, start_line, mutant_id FROM results
                 JOIN files ON files.id = file_id WHERE run_id = ?1",
            )
            .unwrap();
        query
            .query_map([run as i64 + 1], |row| {
                Ok(((row.get(0)?, row.get(1)?), row.get(2)?))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// The mutant of each line of the file at `path` in the run, by the line's text in `source`.
    pub fn mutants(&self, run: usize, path: &str, source: &str) -> BTreeMap<String, i64> {
        let lines: Vec<&str> = source.split('\n').collect();
        self.results(run)
            .into_iter()
            .filter(|((file, _), _)| file == path)
            .map(|((_, line), mutant)| (lines[line as usize - 1].trim().to_string(), mutant))
            .collect()
    }

    /// Whether no earlier run had the mutant.
    pub fn is_new(&self, run: usize, mutant: i64) -> bool {
        self.connection
            .query_row(
                "SELECT first_run_id = ?1 FROM mutants WHERE id = ?2",
                [run as i64 + 1, mutant],
                |row| row.get(0),
            )
            .unwrap()
    }

    /// Each result of the run as what refers to its mutant outside this database: the commit of
    /// its first run and its fingerprint.
    pub fn identities(&self, run: usize) -> Vec<(String, Vec<u8>)> {
        let mut query = self
            .connection
            .prepare(
                "SELECT sha, fingerprint FROM results
                 JOIN mutants ON mutants.id = mutant_id
                 JOIN runs ON runs.id = first_run_id
                 JOIN commits ON commits.id = commit_id
                 WHERE run_id = ?1 ORDER BY 1, 2",
            )
            .unwrap();
        query
            .query_map([run as i64 + 1], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .map(Result::unwrap)
            .collect()
    }

    /// The current state by the file and the line of each mutant: its status, and the run that
    /// tested it.
    pub fn current(&self) -> BTreeMap<(String, i64), (String, Option<usize>)> {
        let mut query = self
            .connection
            .prepare(
                "SELECT path, start_line, c.status, tested_run_id FROM current_state c
                 JOIN results r ON r.run_id = reported_run_id AND r.mutant_id = c.mutant_id
                 JOIN files ON files.id = file_id",
            )
            .unwrap();
        let rows: Vec<_> = query
            .query_map([], |row| {
                let tested: Option<i64> = row.get(3)?;
                let tested = tested.map(|run| run as usize - 1);
                Ok(((row.get(0)?, row.get(1)?), (row.get(2)?, tested)))
            })
            .unwrap()
            .map(Result::unwrap)
            .collect();
        let count = rows.len();
        let current = BTreeMap::from_iter(rows);
        assert_eq!(current.len(), count, "two mutants on one line");
        current
    }

    /// All rows of all tables.
    pub fn dump(&self) -> Vec<(String, Vec<Vec<Sql>>)> {
        let tables = [
            ("commits", "1"),
            ("commit_parents", "1, 2"),
            ("runs", "1"),
            ("files", "1"),
            ("mutants", "1"),
            ("results", "1, 2"),
            ("skipped_files", "1, 2, 4"),
            ("current_state", "1"),
        ];
        tables
            .iter()
            .map(|(table, order)| {
                let sql = format!("SELECT * FROM {table} ORDER BY {order}");
                let mut query = self.connection.prepare(&sql).unwrap();
                let columns = query.column_count();
                let rows = query
                    .query_map([], |row| (0..columns).map(|i| row.get(i)).collect())
                    .unwrap()
                    .map(Result::unwrap)
                    .collect();
                (table.to_string(), rows)
            })
            .collect()
    }
}

/// A repository, and the runs of its commits.
pub struct Repo {
    pub dir: TempDir,
    pub history: History,
}

impl Repo {
    pub fn new() -> Self {
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"], "");
        Self {
            dir,
            history: History::new(),
        }
    }

    /// Commits these changes: a file without content is deleted. Returns the commit.
    pub fn commit(&self, files: &[(&str, Option<&str>)]) -> String {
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

    pub fn commit_all(&self) -> String {
        git(self.dir.path(), &["add", "-A"], "");
        let arguments = ["commit", "-q", "--allow-empty", "-m", "change"];
        git(self.dir.path(), &arguments, "");
        git(self.dir.path(), &["rev-parse", "HEAD"], "")
    }

    pub fn rebuild(&self) -> Db {
        self.history.rebuild_in(self.dir.path())
    }
}

/// A clone of the repository in `dir` with all its branches, but without the contents of its files.
pub fn partial_clone(dir: &Path) -> TempDir {
    let clone = TempDir::new().unwrap();
    git(dir, &["config", "uploadpack.allowFilter", "true"], "");
    let url = format!("file://{}", dir.display());
    let arguments = ["clone", "-q", "--bare", "--filter=blob:none", &url, "."];
    git(clone.path(), &arguments, "");
    clone
}

/// The file and line of each mutant of the current state.
pub fn rows(db: &Db) -> Vec<(String, i64)> {
    db.current().into_keys().collect()
}

pub fn at(path: &str, lines: &[i64]) -> Vec<(String, i64)> {
    lines.iter().map(|&line| (path.to_string(), line)).collect()
}

/// The paths that could not be checked.
pub fn unchecked(db: &Db) -> Vec<&str> {
    let unchecked = db.summary.unchecked.iter();
    unchecked.map(|file| file.path.as_str()).collect()
}
