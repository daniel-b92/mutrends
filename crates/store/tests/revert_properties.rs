//! Property tests for reverts: if a file has exactly the source of an earlier run again, a full or
//! incremental run gives its mutants their old history back.
//!
//! Each history has a commit with a few files, one that moves functions between them, and maybe
//! one that edits functions, together with the move or after it. The last commit reverts all of
//! that. Every line is unique, since identical mutants can trade their history. As with StrykerJS,
//! no report has a file without mutants.
//!
//! No commit deletes a mutant without a new one at its place. If it did, the history could still
//! have it in a file that later commits don't change, which is a known limitation.
//!
//! The property leaves out one more: a mutant that counted as new after the move can keep the number
//! it got then, since matches with the base come first.

mod common;

use std::collections::BTreeMap;

use proptest::prelude::*;
use proptest::test_runner::Config;

use common::{File, Repo, file, function, run};

const PATHS: [&str; 3] = ["a.js", "b.js", "c.js"];

#[derive(Debug, Clone, Copy)]
enum Edit {
    None,
    /// A line without a mutant is added in the middle.
    Insert,
    /// The first line is another one.
    Change,
}

#[derive(Debug, Clone)]
struct Function {
    /// Whether each line has a mutant.
    lines: Vec<bool>,
    /// The file it is in at first, and the one it moves to.
    from: usize,
    to: usize,
    edit: Edit,
}

#[derive(Debug, Clone)]
struct Case {
    functions: Vec<Function>,
    /// Whether the edits have a commit of their own, after the move.
    apart: bool,
    /// Whether the runs after the first one are incremental.
    incremental: bool,
}

fn case() -> impl Strategy<Value = Case> {
    let edit = prop_oneof![
        3 => Just(Edit::None),
        1 => Just(Edit::Insert),
        1 => Just(Edit::Change),
    ];
    let lines = prop::collection::vec(prop::bool::weighted(0.6), 1..5);
    let function = (lines, 0..PATHS.len(), 0..PATHS.len(), edit);
    let function = function.prop_map(|(lines, from, to, edit)| Function {
        lines,
        from,
        to,
        edit,
    });
    let functions = prop::collection::vec(function, 1..6);
    (functions, any::<bool>(), any::<bool>()).prop_map(|(functions, apart, incremental)| Case {
        functions,
        apart,
        incremental,
    })
}

/// The files that have functions, by path.
fn sources(functions: &[Function], moved: bool, edited: bool) -> BTreeMap<&'static str, String> {
    let mut sources = BTreeMap::new();
    for (i, f) in functions.iter().enumerate() {
        let line = |j: usize, name: &str| match f.lines[j] {
            true => format!("{name}{i}_{j}(v > 0);"),
            false => format!("{name}{i}_{j}();"),
        };
        let mut lines: Vec<String> = (0..f.lines.len()).map(|j| line(j, "line")).collect();
        match f.edit {
            Edit::Insert if edited => lines.insert(lines.len() / 2, format!("inserted{i}();")),
            Edit::Change if edited => lines[0] = line(0, "changed"),
            _ => {}
        }
        let lines: Vec<&str> = lines.iter().map(String::as_str).collect();
        let path = PATHS[if moved { f.to } else { f.from }];
        let source: &mut String = sources.entry(path).or_default();
        source.push_str(&function(&format!("function{i}"), &lines));
    }
    sources
}

fn check(case: &Case) -> Result<(), TestCaseError> {
    let functions = &case.functions;
    let mut versions = vec![
        sources(functions, false, false),
        sources(functions, true, !case.apart),
    ];
    if case.apart {
        versions.push(sources(functions, true, true));
    }
    versions.push(versions[0].clone());

    let repo = Repo::new();
    let mut parent = String::new();
    let mut before = BTreeMap::new();
    for version in &versions {
        let deleted = before.keys().filter(|&path| !version.contains_key(path));
        let mut files: Vec<(&str, Option<&str>)> = deleted.map(|&path| (path, None)).collect();
        files.extend(
            version
                .iter()
                .map(|(&path, source)| (path, Some(&**source))),
        );
        let commit = repo.commit(&files);
        let report: Vec<File> = version
            .iter()
            .filter(|(_, source)| source.contains("v > 0"))
            .map(|(path, source)| file(path, source))
            .collect();
        let mut run = run(&commit, &parent);
        if case.incremental && !parent.is_empty() {
            run = run.incremental();
        }
        repo.history.add(run, &report);
        parent = commit;
        before = version.clone();
    }

    let db = repo.rebuild();

    // The number of each mutant by its line, which is in one file only.
    let numbers = |run: usize| -> BTreeMap<String, i64> {
        let files = versions[run].iter();
        files
            .flat_map(|(path, source)| db.mutants(run, path, source))
            .collect()
    };
    let last = versions.len() - 1;
    let (first, base, reverted) = (numbers(0), numbers(last - 1), numbers(last));
    prop_assert!(first.keys().eq(reverted.keys()));
    for (line, number) in &reverted {
        let lost_before = base.get(line).is_some_and(|before| *before != first[line]);
        let expected = if lost_before && *number != first[line] {
            base[line]
        } else {
            first[line]
        };
        prop_assert_eq!(*number, expected, "{}", line);
    }
    let current: Vec<_> = db.current().into_keys().collect();
    prop_assert_eq!(current, db.results(0).into_keys().collect::<Vec<_>>());
    Ok(())
}

#[test]
fn a_revert_gives_the_mutants_their_history_back() {
    let config = Config {
        // Where to save the cases that fail.
        source_file: Some(file!()),
        ..Config::default()
    };
    proptest!(config, |(case in case())| {
        check(&case)?;
    });
}
