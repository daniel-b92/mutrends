//! Compares two versions of the matching on random histories of pull requests, where it is known
//! which mutants are the same.
//!
//! It shows what a change to the matching makes better and worse. Run it before and after the
//! change:
//!
//! ```sh
//! cargo run --release -p mutrends-store --example simulation -- save target/before.txt
//! cargo run --release -p mutrends-store --example simulation -- compare target/before.txt
//! ```
//!
//! Both see the same histories, since these only depend on their case and seed. `save` takes the
//! number of histories per case as another argument, 300 if left out, and `compare` uses the same
//! number. It refuses a file that was saved with other [`RULES`]. Then save it again with the
//! matching before the change, but this version of the simulation. The comparison names some
//! histories that got worse. To look at one, with the number each mutant got:
//!
//! ```sh
//! cargo run --release -p mutrends-store --example simulation -- \
//!     show Rebase-SincePush-similar 71
//! ```
//!
//! # The histories
//!
//! `main` has two files. A pull request changes them in a few pushes, is squashed, and `main` may
//! get a commit in between. Then a second pull request does the same. The cases are all
//! combinations of:
//!
//! - how the commits of the pull request are connected ([`Topology`]),
//! - what its runs report ([`Reports`]),
//! - whether every line is `unique`, or many are `similar`,
//! - whether code also changes its file ([`FileChange`]): not at all, functions `moved` to the other
//!   file, functions moved and `shifted` by an indentation, or files `renamed`.
//!
//! The cases with such a change have a repository, since only git can say that a file was renamed
//! or which files changed. The others have none.
//!
//! # What a result can be
//!
//! A mutant on a changed line is another mutant, as in the matching.
//!
//! - *lost*: a mutant that an earlier run on `main` had counts as new. One that only runs of the pull
//!   request had may count as new: they are not part of the history,
//! - *wrong*: it has the number that another mutant had first. This counts again in every later
//!   run.
//!
//! # Limits
//!
//! - Only the comparison means something. The edits are much harsher than real ones, so the totals
//!   say nothing about how often mutants are lost in practice.
//! - Rare bugs may not come up at all. So this doesn't replace a test of the example.
//! - Some of the "wrong" results can't be avoided: nothing in the reports tells which of two lines
//!   that read the same is the one that stayed. So there are none if every line is `unique`.
//! - Even if every line is `unique`, some results of `Linear` are lost. A later push of a pull
//!   request is compared with the last run on `main`, also if that is newer than what the pull request
//!   is based on.
//! - Git decides which files are renamed. One that changed too much on the way is none, so its
//!   mutants count as lost.
//! - If a line changes back to what it was, it has its old mutant again. The matching only finds that
//!   one if the whole file is the same again, so it can count as lost.
//! - There are no reverts, merge commits on `main`, runs of several engines, reruns of a commit or
//!   lines with more than one mutant.

#[path = "../tests/common/mod.rs"]
mod common;

use std::collections::{BTreeMap, HashMap, HashSet};
use std::fmt::{self, Display};
use std::ops::AddAssign;
use std::process::ExitCode;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::{env, fs, thread};

use common::{File, History, Run, file, git, report, run};
use tempfile::TempDir;

const PATHS: [&str; 2] = ["a/x.js", "b/x.js"];

/// How many histories that got worse are named per case.
const EXAMPLES: usize = 4;

/// The first line of a saved file. Raise the number when the histories or what counts as lost or wrong
/// change: results from before that can't be compared.
const RULES: &str = "simulation rules 2";

const USAGE: &str = "usage: simulation save FILE [HISTORIES]
       simulation compare FILE
       simulation show CASE SEED";

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    let done = match args.as_slice() {
        ["save", path] => save(path, "300"),
        ["save", path, histories] => save(path, histories),
        ["compare", path] => compare(path),
        ["show", case, seed] => show(case, seed),
        _ => Err(USAGE.to_string()),
    };
    match done {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("{message}");
            ExitCode::FAILURE
        }
    }
}

fn save(path: &str, histories: &str) -> Result<(), String> {
    let histories = match histories.parse() {
        Ok(histories) if histories > 0 => histories,
        _ => return Err(format!("not a number of histories: {histories}")),
    };
    let outcomes = simulate(histories);
    let lines: Vec<String> = outcomes
        .iter()
        .map(|((case, seed), outcome)| format!("{case} {seed} {outcome}\n"))
        .collect();
    let text = format!("{RULES}\n{}", lines.concat());
    fs::write(path, text).map_err(|error| format!("{path}: {error}"))?;
    print_table(&outcomes, None);
    Ok(())
}

fn compare(path: &str) -> Result<(), String> {
    let text = fs::read_to_string(path).map_err(|error| format!("{path}: {error}"))?;
    let other_version = || {
        format!(
            "{path}: not saved by this version of the simulation. Save it again with the matching \
             before the change, but this version of the simulation"
        )
    };
    let mut lines = text.lines();
    if lines.next() != Some(RULES) {
        return Err(other_version());
    }
    let before: Outcomes = lines
        .map(|line| {
            // A history without results has an empty outcome.
            let mut parts = line.split(' ');
            let case = parts.next()?.to_string();
            let seed = parts.next()?.parse().ok()?;
            Some(((case, seed), parts.next()?.to_string()))
        })
        .collect::<Option<_>>()
        .ok_or_else(|| format!("{path}: not saved by this tool"))?;
    let histories = before.keys().map(|(_, seed)| *seed).max().unwrap_or(0);
    let outcomes = simulate(histories);
    // The same runs have the same number of results.
    let same_histories = outcomes.len() == before.len()
        && outcomes
            .iter()
            .all(|(key, outcome)| before.get(key).is_some_and(|b| b.len() == outcome.len()));
    if !same_histories {
        return Err(other_version());
    }
    print_table(&outcomes, Some(&before));
    Ok(())
}

/// For each history, by case and seed, one character per result: [`RIGHT`], [`LOST`] or [`WRONG`].
type Outcomes = BTreeMap<(String, u64), String>;

const RIGHT: char = '.';
const LOST: char = 'L';
const WRONG: char = 'W';

fn simulate(histories: u64) -> Outcomes {
    let cases = Case::all();
    let next = AtomicUsize::new(0);
    let work = || {
        let mut outcomes = Vec::new();
        while let Some(case) = cases.get(next.fetch_add(1, Ordering::Relaxed)) {
            let mut plans: Vec<Vec<Planned>> =
                (1..=histories).map(|seed| planned(*case, seed)).collect();
            // One repository for all histories of the case.
            let repository = case.change.map(|_| Repository::new(&mut plans));
            for (seed, plan) in (1..).zip(plans) {
                let results = Simulated::new(plan).judge(repository.as_ref());
                let outcome = results.iter().map(|result| result.outcome).collect();
                outcomes.push(((case.to_string(), seed), outcome));
            }
        }
        outcomes
    };
    let threads = thread::available_parallelism().map_or(1, |n| n.get());
    thread::scope(|scope| {
        let workers: Vec<_> = (0..threads).map(|_| scope.spawn(work)).collect();
        workers
            .into_iter()
            .flat_map(|worker| worker.join().unwrap())
            .collect()
    })
}

/// A row of the table.
#[derive(Default, Clone)]
struct Row {
    results: usize,
    lost: usize,
    wrong: usize,
    lost_before: usize,
    wrong_before: usize,
    /// Histories with results that are right now but weren't, or the other way round, or both.
    better: usize,
    worse: usize,
    mixed: usize,
    /// Seeds of those that are worse or mixed.
    examples: Vec<u64>,
}

impl AddAssign<&Row> for Row {
    fn add_assign(&mut self, row: &Row) {
        self.results += row.results;
        self.lost += row.lost;
        self.wrong += row.wrong;
        self.lost_before += row.lost_before;
        self.wrong_before += row.wrong_before;
        self.better += row.better;
        self.worse += row.worse;
        self.mixed += row.mixed;
    }
}

fn print_table(outcomes: &Outcomes, before: Option<&Outcomes>) {
    let count = |outcome: &str, which: char| outcome.chars().filter(|&o| o == which).count();
    let mut rows: BTreeMap<&str, Row> = BTreeMap::new();
    for (key, outcome) in outcomes {
        let row = rows.entry(&key.0).or_default();
        row.results += outcome.len();
        row.lost += count(outcome, LOST);
        row.wrong += count(outcome, WRONG);
        let Some(old) = before.map(|before| &before[key]) else {
            continue;
        };
        row.lost_before += count(old, LOST);
        row.wrong_before += count(old, WRONG);
        let changed = |from_right: bool| {
            old.chars()
                .zip(outcome.chars())
                .any(|(old, new)| (old == RIGHT) != (new == RIGHT) && (old == RIGHT) == from_right)
        };
        match (changed(false), changed(true)) {
            (true, false) => row.better += 1,
            (false, true) => row.worse += 1,
            (true, true) => row.mixed += 1,
            (false, false) => {}
        }
        if changed(true) && row.examples.len() < EXAMPLES {
            row.examples.push(key.1);
        }
    }

    let mut total = Row::default();
    for row in rows.values() {
        total += row;
    }
    rows.insert("total", total);
    print!(
        "{:<40} {:>8} {:>7} {:>7}",
        "case", "results", "lost", "wrong"
    );
    match before {
        Some(_) => println!("  better  worse  mixed  seeds that got worse"),
        None => println!(),
    }
    for (case, row) in rows {
        print!("{case:<40} {:>8} ", row.results);
        if before.is_none() {
            println!("{:>7} {:>7}", row.lost, row.wrong);
            continue;
        }
        let change = |now: usize, before: usize| now as i64 - before as i64;
        println!(
            "{:>+7} {:>+7}  {:>6} {:>6} {:>6}  {:?}",
            change(row.lost, row.lost_before),
            change(row.wrong, row.wrong_before),
            row.better,
            row.worse,
            row.mixed,
            row.examples,
        );
    }
}

/// Prints the runs of one history, with the number and the outcome of each mutant.
fn show(case: &str, seed: &str) -> Result<(), String> {
    let found = Case::all().into_iter().find(|c| c.to_string() == case);
    let found = found.ok_or_else(|| format!("no such case: {case}"))?;
    let seed = seed.parse().map_err(|_| format!("not a seed: {seed}"))?;
    let mut plans = [planned(found, seed)];
    let repository = found.change.map(|_| Repository::new(&mut plans));
    let [plan] = plans;
    let simulated = Simulated::new(plan);
    let results = simulated.judge(repository.as_ref());
    for (i, run) in simulated.runs.iter().enumerate() {
        println!("\n# {}", run.title);
        for module in &run.tree {
            let results: HashMap<i64, &Judged> = results
                .iter()
                .filter(|r| r.run == i && r.path == module.path)
                .map(|r| (r.line, r))
                .collect();
            if results.is_empty() {
                continue;
            }
            println!("{}", module.path);
            for (line, text) in (1..).zip(text_of(&module.source).lines()) {
                match results.get(&line) {
                    Some(r) => println!("{:>5} {}  {text}", r.number, r.outcome),
                    None => println!("{:>5}    {text}", ""),
                }
            }
        }
    }
    Ok(())
}

/// How the commits of a pull request are connected.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Topology {
    /// Each push continues the one before.
    Linear,
    /// Each commit is a merge of `main` and the pull request, as GitHub tests them. The pushes
    /// share only `main`.
    MergeCommits,
    /// Like `Linear`, but rebased onto a new commit of `main` once.
    Rebase,
}

/// What the runs of a pull request report. Those of `main` report everything.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Reports {
    Full,
    /// The files that the push changed.
    Files,
    /// The mutants on lines that differ from `main`.
    SinceMain,
    /// The mutants on lines that differ from the previous push.
    SincePush,
}

/// How code changes its file.
#[derive(Debug, Clone, Copy, PartialEq)]
enum FileChange {
    /// Functions move to the other file, as they are.
    Moved,
    /// Functions move to the other file, and get another indentation on the way.
    Shifted,
    /// Files are renamed.
    Renamed,
}

#[derive(Clone, Copy)]
struct Case {
    topology: Topology,
    reports: Reports,
    /// Many lines read the same.
    similar: bool,
    change: Option<FileChange>,
}

impl Case {
    fn all() -> Vec<Self> {
        let changes = [
            None,
            Some(FileChange::Moved),
            Some(FileChange::Shifted),
            Some(FileChange::Renamed),
        ];
        let mut cases = Vec::new();
        for change in changes {
            for topology in [Topology::Linear, Topology::MergeCommits, Topology::Rebase] {
                for reports in [
                    Reports::Full,
                    Reports::Files,
                    Reports::SinceMain,
                    Reports::SincePush,
                ] {
                    for similar in [false, true] {
                        cases.push(Self {
                            topology,
                            reports,
                            similar,
                            change,
                        });
                    }
                }
            }
        }
        cases
    }
}

impl Display for Case {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let lines = if self.similar { "similar" } else { "unique" };
        write!(f, "{:?}-{:?}-{lines}", self.topology, self.reports)?;
        match self.change {
            Some(change) => write!(f, "-{}", format!("{change:?}").to_lowercase()),
            None => Ok(()),
        }
    }
}

/// A line of a function. Its `id` stays the same however it is edited, so that edits find it again.
#[derive(Clone, PartialEq)]
struct Line {
    id: u32,
    is_mutant: bool,
    text: String,
}

impl Line {
    /// Which mutant the line has. That is the truth the matching is judged by: the same line has the
    /// same mutant, a changed one has another.
    fn mutant(&self) -> LineMutant<'_> {
        (self.id, &self.text)
    }
}

type LineMutant<'a> = (u32, &'a str);

#[derive(Clone, PartialEq)]
struct Function {
    id: u32,
    name: String,
    /// The spaces before each of its lines.
    indent: usize,
    lines: Vec<Line>,
}

type Source = Vec<Function>;

/// A file, which a rename gives another path.
#[derive(Clone, PartialEq)]
struct Module {
    path: String,
    source: Source,
}

/// The files that start at [`PATHS`].
type Tree = [Module; 2];

fn text_of(source: &Source) -> String {
    let functions = source.iter().map(|function| {
        let lines: Vec<&str> = function.lines.iter().map(|l| l.text.as_str()).collect();
        let text = common::function(&function.name, &lines);
        let pad = " ".repeat(function.indent);
        let indented = text.lines().map(|line| format!("{pad}{line}\n"));
        indented.collect::<String>()
    });
    functions.collect()
}

/// The lines with a mutant, by their number in [`text_of`].
fn mutants(source: &Source) -> BTreeMap<i64, &Line> {
    let mut mutants = BTreeMap::new();
    let mut number = 0;
    for function in source {
        number += 1;
        for line in &function.lines {
            number += 1;
            if line.is_mutant {
                mutants.insert(number, line);
            }
        }
        number += 1;
    }
    mutants
}

/// The mutants of `source` that `old` doesn't have or that read differently there.
fn changed(source: &Source, old: &Source) -> HashSet<i64> {
    let old: HashSet<LineMutant> = mutants(old).values().map(|line| line.mutant()).collect();
    mutants(source)
        .into_iter()
        .filter(|(_, line)| !old.contains(&line.mutant()))
        .map(|(number, _)| number)
        .collect()
}

/// A change that can be applied again after `main` moved on.
#[derive(Clone)]
enum Edit {
    /// Into a function, after a line of it or at the start.
    Insert(u32, Option<u32>, Line),
    Delete(u32),
    Change(u32, String),
    Rename(u32, String),
    AddFunction(Function),
    /// A function, to the other file, after a function of that one or at the start, with this
    /// indentation.
    Move(u32, Option<u32>, usize),
    /// To another path.
    RenameFile(String),
}

impl Edit {
    /// Applies it to the file at position `file`. Does nothing if what it changes is gone.
    fn apply(&self, tree: &mut Tree, file: usize) {
        if let Self::RenameFile(path) = self {
            tree[file].path.clone_from(path);
            return;
        }
        if let Self::Move(id, after, indent) = self {
            let from = &mut tree[file].source;
            // A file keeps a function, which edits need.
            if from.len() > 1
                && let Some(position) = from.iter().position(|f| f.id == *id)
            {
                let mut function = from.remove(position);
                function.indent = *indent;
                let to = &mut tree[1 - file].source;
                let after = after.and_then(|id| to.iter().position(|f| f.id == id));
                to.insert(after.map_or(0, |position| position + 1), function);
            }
            return;
        }
        let source = &mut tree[file].source;
        match self {
            Self::Insert(function, after, line) => {
                if let Some(function) = source.iter_mut().find(|f| f.id == *function) {
                    let after = after.and_then(|id| function.lines.iter().position(|l| l.id == id));
                    let at = after.map_or(0, |position| position + 1);
                    function.lines.insert(at, line.clone());
                }
            }
            Self::Delete(id) => {
                for function in source {
                    function.lines.retain(|line| line.id != *id);
                }
            }
            Self::Change(id, text) => {
                let mut lines = source.iter_mut().flat_map(|f| &mut f.lines);
                if let Some(line) = lines.find(|line| line.id == *id) {
                    line.text.clone_from(text);
                }
            }
            Self::Rename(id, name) => {
                if let Some(function) = source.iter_mut().find(|f| f.id == *id) {
                    function.name.clone_from(name);
                }
            }
            Self::AddFunction(function) => source.push(function.clone()),
            Self::Move(..) | Self::RenameFile(_) => unreachable!("handled above"),
        }
    }
}

/// Makes up code. The same seed always gives the same.
struct Random {
    state: u64,
    similar: bool,
    change: Option<FileChange>,
    last_id: u32,
}

impl Random {
    fn new(seed: u64, similar: bool, change: Option<FileChange>) -> Self {
        Self {
            // Never 0, which xorshift would stay at.
            state: seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1,
            similar,
            change,
            last_id: 0,
        }
    }

    /// Less than `n`.
    fn below(&mut self, n: usize) -> usize {
        self.state ^= self.state << 13;
        self.state ^= self.state >> 7;
        self.state ^= self.state << 17;
        ((self.state >> 11) % n as u64) as usize
    }

    fn pick<'a, T>(&mut self, from: &'a [T]) -> &'a T {
        &from[self.below(from.len())]
    }

    fn id(&mut self) -> u32 {
        self.last_id += 1;
        self.last_id
    }

    fn text(&mut self, is_mutant: bool) -> String {
        if !self.similar {
            let id = self.id();
            return if is_mutant {
                format!("u{id}(v > 0);")
            } else {
                format!("n{id}();")
            };
        }
        let texts: &[&str] = if is_mutant {
            &[
                "a(v > 0);",
                "b(v > 0);",
                "d(v > 0, 1);",
                "if (v > 0) c();",
                "return v > 0;",
            ]
        } else {
            &["n();", "m();", "k = 1;"]
        };
        self.pick(texts).to_string()
    }

    fn line(&mut self) -> Line {
        let is_mutant = self.below(4) != 0;
        Line {
            id: self.id(),
            is_mutant,
            text: self.text(is_mutant),
        }
    }

    fn function(&mut self) -> Function {
        let id = self.id();
        Function {
            id,
            name: format!("f{id}"),
            indent: 0,
            lines: (0..1 + self.below(3)).map(|_| self.line()).collect(),
        }
    }

    /// Applies a random edit to one of the files, and returns it with the position of the file.
    fn edit(&mut self, tree: &mut Tree) -> (usize, Edit) {
        let file = self.below(tree.len());
        // Without a change of files, nothing is drawn here, so that those histories stay the same.
        if let Some(change) = self.change
            && self.below(4) == 0
            && let Some(edit) = self.file_change(change, tree, file)
        {
            edit.apply(tree, file);
            return (file, edit);
        }
        let function = self.pick(&tree[file].source).clone();
        let line = match function.lines.as_slice() {
            [] => None,
            lines => Some(self.pick(lines)),
        };
        let edit = match (self.below(12), line) {
            (0..=4, line) => {
                let after = line.filter(|_| self.below(3) != 0).map(|line| line.id);
                Edit::Insert(function.id, after, self.line())
            }
            (5..=6, Some(line)) => Edit::Delete(line.id),
            (7..=8, Some(line)) => Edit::Change(line.id, self.text(line.is_mutant)),
            (9, _) => Edit::Rename(function.id, format!("f{}", self.id())),
            _ => Edit::AddFunction(self.function()),
        };
        edit.apply(tree, file);
        (file, edit)
    }

    /// `None` if the file has no function that can move.
    fn file_change(&mut self, change: FileChange, tree: &Tree, file: usize) -> Option<Edit> {
        if change == FileChange::Renamed {
            let (directory, _) = tree[file].path.split_once('/').expect("a path with one");
            return Some(Edit::RenameFile(format!("{directory}/x{}.js", self.id())));
        }
        if tree[file].source.len() < 2 {
            return None;
        }
        let function = self.pick(&tree[file].source);
        let (id, mut indent) = (function.id, function.indent);
        if change == FileChange::Shifted {
            indent = 2 - indent;
        }
        let after = (self.below(3) != 0).then(|| self.pick(&tree[1 - file].source).id);
        Some(Edit::Move(id, after, indent))
    }
}

/// A run as it is made up, before it is archived.
struct Planned {
    run: Run,
    /// The name of its commit, for `show`.
    title: String,
    tree: Tree,
    /// The files of its report, each with all mutants or those of some lines.
    files: Vec<(usize, Option<HashSet<i64>>)>,
}

impl Planned {
    fn new(run: Run, tree: &Tree, files: &[(usize, Option<HashSet<i64>>)]) -> Self {
        let metadata = &run.metadata;
        let title = format!(
            "{} on {}, parents: {:?}, {:?}",
            metadata.commit,
            metadata.branch.as_deref().unwrap_or_default(),
            metadata.parents,
            metadata.mode
        );
        Self {
            run,
            title,
            tree: tree.clone(),
            files: files.to_vec(),
        }
    }
}

/// A repository with the commits of some histories.
struct Repository {
    dir: TempDir,
}

impl Repository {
    /// Makes a commit for each run, and gives the runs the ids of those. A parent without a run,
    /// as the head of a pull request of [`Topology::MergeCommits`] is one, gets no commit.
    fn new(histories: &mut [Vec<Planned>]) -> Self {
        let mut import = String::new();
        // For each history, the mark of each commit by its name.
        let mut marks: Vec<HashMap<String, usize>> = Vec::new();
        let mut mark = 0;
        for (history, runs) in histories.iter().enumerate() {
            let mut names = HashMap::new();
            for planned in runs {
                let metadata = &planned.run.metadata;
                mark += 1;
                // Each history has a branch of its own, so that its first commit has no parent.
                import += &format!(
                    "commit refs/heads/h{history}\nmark :{mark}\n\
                     committer Test <test@example.com> {mark} +0000\ndata 0\n\n"
                );
                let parents = metadata.parents.iter().filter_map(|name| names.get(name));
                for (parent, command) in parents.zip(["from", "merge"]) {
                    import += &format!("{command} :{parent}\n");
                }
                import += "deleteall\n";
                for module in &planned.tree {
                    let source = text_of(&module.source);
                    let path = &module.path;
                    import += &format!("M 100644 inline {path}\ndata {}\n{source}\n", source.len());
                }
                names.insert(metadata.commit.clone(), mark);
            }
            marks.push(names);
        }
        let dir = TempDir::new().unwrap();
        git(dir.path(), &["init", "-q"], "");
        let arguments = ["fast-import", "--quiet", "--export-marks=marks"];
        git(dir.path(), &arguments, &import);

        let exported = fs::read_to_string(dir.path().join("marks")).unwrap();
        let ids: HashMap<usize, &str> = exported
            .lines()
            .map(|line| {
                let (mark, id) = line[1..].split_once(' ').unwrap();
                (mark.parse().unwrap(), id)
            })
            .collect();
        for (runs, names) in histories.iter_mut().zip(marks) {
            let id = |name: &String| names.get(name).map(|mark| ids[mark].to_string());
            for planned in runs {
                let metadata = &mut planned.run.metadata;
                metadata.commit = id(&metadata.commit).expect("the commit of a run");
                metadata.parents = metadata.parents.iter().filter_map(id).collect();
            }
        }
        Self { dir }
    }
}

struct SimulatedRun {
    title: String,
    on_main: bool,
    tree: Tree,
    /// How many results its report has.
    results: usize,
}

struct Simulated {
    history: History,
    runs: Vec<SimulatedRun>,
}

/// A result of a run, compared with the truth.
struct Judged {
    run: usize,
    path: String,
    line: i64,
    number: i64,
    outcome: char,
}

impl Simulated {
    /// Archives the runs.
    fn new(plan: Vec<Planned>) -> Self {
        let mut simulated = Self {
            history: History::new(),
            runs: Vec::new(),
        };
        for planned in plan {
            simulated.add(planned);
        }
        simulated
    }

    fn add(&mut self, planned: Planned) {
        let Planned {
            run,
            title,
            tree,
            files,
        } = planned;
        let all: Vec<File> = files
            .iter()
            .map(|(i, _)| file(&tree[*i].path, &text_of(&tree[*i].source)))
            .collect();
        let mut report = report(&all);
        let mut results = 0;
        for (i, only) in &files {
            let mutants = report["files"][&tree[*i].path]["mutants"]
                .as_array_mut()
                .unwrap();
            if let Some(only) = only {
                mutants.retain(|mutant| {
                    let line = mutant["location"]["start"]["line"].as_i64().unwrap();
                    only.contains(&line)
                });
            }
            results += mutants.len();
        }
        self.runs.push(SimulatedRun {
            on_main: run.metadata.branch.as_deref() == Some("main"),
            title,
            tree,
            results,
        });
        self.history.add_report(run, report.to_string().as_bytes());
    }

    /// All results, in a fixed order.
    fn judge(&self, repository: Option<&Repository>) -> Vec<Judged> {
        let db = match repository {
            Some(repository) => self.history.rebuild_in(repository.dir.path()),
            None => self.history.rebuild(),
        };
        // The mutant that had each number first.
        let mut owners: HashMap<i64, LineMutant> = HashMap::new();
        // Those `main` had.
        let mut seen: HashSet<LineMutant> = HashSet::new();
        let mut judged = Vec::new();
        for (i, run) in self.runs.iter().enumerate() {
            let truth = [0, 1].map(|i| mutants(&run.tree[i].source));
            let results = db.results(i);
            assert_eq!(results.len(), run.results, "every mutant is in the results");
            let numbers: HashSet<i64> = results.values().copied().collect();
            assert_eq!(numbers.len(), results.len(), "no run has a mutant twice");

            let mut new = Vec::new();
            for ((path, line), number) in results {
                let file = run.tree.iter().position(|m| m.path == path).unwrap();
                let mutant = truth[file][&line].mutant();
                let outcome = match owners.get(&number) {
                    Some(owner) if *owner == mutant => RIGHT,
                    Some(_) => WRONG,
                    None if seen.contains(&mutant) => LOST,
                    None => RIGHT,
                };
                new.push((number, mutant));
                judged.push(Judged {
                    run: i,
                    path,
                    line,
                    number,
                    outcome,
                });
            }
            for (number, mutant) in new {
                owners.entry(number).or_insert(mutant);
                if run.on_main {
                    seen.insert(mutant);
                }
            }
        }
        judged
    }
}

/// The runs of the history of a case with this seed.
fn planned(case: Case, seed: u64) -> Vec<Planned> {
    let random = &mut Random::new(seed, case.similar, case.change);
    let everything = [(0, None), (1, None)];
    let mut plan = Vec::new();
    let mut main: Tree = [0, 1].map(|i| Module {
        path: PATHS[i].to_string(),
        source: (0..2).map(|_| random.function()).collect(),
    });
    let mut tip = "m0".to_string();
    plan.push(Planned::new(run(&tip, ""), &main, &everything));

    for pull_request in 0..2 {
        let mut edits: Vec<(usize, Edit)> = Vec::new();
        // What the pull request is based on, and the parent of its next commit.
        let mut base = main.clone();
        let mut parent = tip.clone();
        let mut previous = main.clone();
        let pushes = 2 + random.below(3);
        let main_moves_at = 1 + random.below(pushes - 1);
        for push in 0..pushes {
            if push == main_moves_at && (case.topology == Topology::Rebase || random.below(2) == 0)
            {
                random.edit(&mut main);
                let commit = format!("m{}", pull_request + 1);
                plan.push(Planned::new(run(&commit, &tip), &main, &everything));
                tip = commit;
                if case.topology != Topology::Linear {
                    base = main.clone();
                    parent = tip.clone();
                }
            }

            let mut tree = base.clone();
            for (file, edit) in &edits {
                edit.apply(&mut tree, *file);
            }
            for _ in 0..1 + random.below(2) {
                edits.push(random.edit(&mut tree));
            }

            let since = |old: &Tree, i: usize| {
                let lines = changed(&tree[i].source, &old[i].source);
                (!lines.is_empty()).then_some((i, Some(lines)))
            };
            let files: Vec<_> = (0..tree.len())
                .filter_map(|i| match case.reports {
                    Reports::Full => Some((i, None)),
                    Reports::Files => (tree[i] != previous[i]).then_some((i, None)),
                    Reports::SinceMain => since(&base, i),
                    Reports::SincePush => since(&previous, i),
                })
                .collect();
            // Nothing to test, no run.
            if !files.is_empty() {
                let commit = format!("p{pull_request}-{push}");
                let parents = match case.topology {
                    Topology::MergeCommits => format!("{parent} head-of-{commit}"),
                    Topology::Linear | Topology::Rebase => parent.clone(),
                };
                let mut pushed = run(&commit, &parents).branch(&format!("side{pull_request}"));
                if matches!(case.reports, Reports::SinceMain | Reports::SincePush) {
                    pushed = pushed.diff();
                }
                plan.push(Planned::new(pushed, &tree, &files));
                if case.topology != Topology::MergeCommits {
                    parent = commit;
                }
            }
            previous = tree;
        }

        for (file, edit) in &edits {
            edit.apply(&mut main, *file);
        }
        let commit = format!("squash{pull_request}");
        plan.push(Planned::new(run(&commit, &tip), &main, &everything));
        tip = commit;
    }
    plan
}
