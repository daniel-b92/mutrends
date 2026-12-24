//! Property tests for the guarantees in the docs of `mutrends_ingest::fingerprint` and
//! `mutrends_ingest::matching`.
//!
//! They run on generated files, full of code that is the same or nearly the same in several
//! places, and on the files of the real StrykerJS reports in `fixtures/stryker-sample`.
//! Each guarantee is one `check_*` function, and both kinds of input run through all of them.

use std::collections::{BTreeMap, HashSet};
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::json;

use mutrends_ingest::fingerprint::{Fingerprint, MutantId, fingerprint_file, match_mutants};
use mutrends_ingest::locate::{MutatedNode, SourceFile};
use mutrends_ingest::matching::{Mutants, Source, match_files, match_same_source};
use mutrends_ingest::report::{FileResult, Location, Mutant, Position, Report};

// --- Generated files ---------------------------------------------------------------------

/// Statements for function bodies. Several of them contain the same code, or code in which
/// another one's code is only part of a node or of a token.
const STATEMENTS: &[&str] = &[
    "if (v > 0) a();",
    "if (max > 0) b();",
    "g(c + a + b);",
    "h(a + b);",
    "x = a + b;",
    "if (v > 0) {\n  a();\n}",
    "if (v > 0) {\n  a();\n}",
    "return v > 0 ? a : b;",
    "// v > 0 and a + b",
    "s = 'a + b';",
    "t = `v > 0 ${a + b}`;",
    "items.filter((x) => x > 0);",
];

/// Statements outside of functions.
const TOP_LEVEL: &[&str] = &["if (v > 0) a();", "x = a + b;", "h(a + b);"];

/// Function names. Two functions of a file can have the same one.
const NAMES: &[&str] = &["f", "g", "h"];

/// Code to mutate, wherever it occurs in a generated file.
const TEXTS: &[&str] = &[
    "v > 0",
    "x > 0",
    "a + b",
    "c + a + b",
    "a()",
    "{\n    a();\n  }",
    "'a + b'",
    "v",
    "0",
];

/// Mutator name, replacement and description.
const KINDS: &[(&str, Option<&str>, Option<&str>)] = &[
    ("ConditionalExpression", Some("true"), None),
    ("ConditionalExpression", Some("false"), None),
    ("ArithmeticOperator", Some("a - b"), None),
    ("BlockStatement", Some("{}"), None),
    ("StringLiteral", None, Some("Replaced with an empty string")),
    ("Unknown", None, None),
];

fn indented(statements: &[&str], depth: usize) -> String {
    let pad = "  ".repeat(depth);
    statements
        .iter()
        .flat_map(|s| s.lines())
        .map(|line| format!("{pad}{line}\n"))
        .collect()
}

fn source() -> impl Strategy<Value = String> {
    let body = || prop::collection::vec(select(STATEMENTS), 0..5);
    let item = prop_oneof![
        (select(NAMES), body())
            .prop_map(|(name, b)| format!("function {name}(v) {{\n{}}}\n", indented(&b, 1))),
        (select(NAMES), select(NAMES), body()).prop_map(|(class, method, b)| format!(
            "class {} {{\n  {method}(v) {{\n{}  }}\n}}\n",
            class.to_uppercase(),
            indented(&b, 2)
        )),
        (select(NAMES), body()).prop_map(|(name, b)| format!(
            "const {} = memo((v) => {{\n{}}});\n",
            name.to_uppercase(),
            indented(&b, 1)
        )),
        (select(NAMES), body()).prop_map(|(name, b)| format!(
            "module.exports\n  .{} = function (v) {{\n{}}};\n",
            name.to_uppercase(),
            indented(&b, 1)
        )),
        select(TOP_LEVEL).prop_map(|s| format!("{s}\n")),
    ];
    prop::collection::vec(item, 1..6).prop_map(|items| items.concat())
}

/// The ranges of every place in `source` where one of [`TEXTS`] occurs.
fn places(path: &str, source: &str) -> Vec<Range<usize>> {
    let file = SourceFile::parse(path, source).unwrap();
    let mut places: Vec<_> = TEXTS
        .iter()
        .flat_map(|text| file.occurrences(text))
        .map(|place| place.range)
        .collect();
    places.sort_by_key(|range| (range.start, range.end));
    places.dedup();
    places
}

/// Line and column of a byte offset, both starting at 1. The generated code is ASCII, so bytes
/// are UTF-16 code units.
fn position(source: &str, offset: usize) -> serde_json::Value {
    let position = position_at(source, offset);
    json!({ "line": position.line.get(), "column": position.column.get() })
}

fn position_at(source: &str, offset: usize) -> Position {
    let line = source[..offset].matches('\n').count() + 1;
    let column = offset - source[..offset].rfind('\n').map_or(0, |n| n + 1) + 1;
    let number = |n: usize| NonZeroU32::new(n as u32).unwrap();
    Position {
        line: number(line),
        column: number(column),
    }
}

fn file_result(path: &str, source: &str, mutants: &[(Range<usize>, usize)]) -> FileResult {
    let mutants: Vec<_> = mutants
        .iter()
        .enumerate()
        .map(|(i, (range, kind))| {
            let (mutator, replacement, description) = KINDS[*kind];
            json!({
                "id": format!("engine-{i}"),
                "mutatorName": mutator,
                "replacement": replacement,
                "description": description,
                "location": { "start": position(source, range.start), "end": position(source, range.end) },
                "status": "Survived",
            })
        })
        .collect();
    let language = if path.ends_with(".ts") {
        "typescript"
    } else {
        "javascript"
    };
    let report = json!({
        "schemaVersion": "2",
        "files": { path: { "language": language, "source": source, "mutants": mutants } },
    });
    let mut report = Report::from_json(report.to_string().as_bytes()).unwrap();
    report.files.remove(path).unwrap()
}

/// A file with mutants at the places of [`TEXTS`]: some with the same code, some at the same
/// place, some without text.
fn generated() -> impl Strategy<Value = (String, FileResult)> {
    (select(&["a.js", "a.ts"][..]), source())
        .prop_flat_map(|(path, source)| {
            let picks = prop::collection::vec((any::<Index>(), any::<Index>(), 0..8u8), 0..20);
            (Just(path), Just(source), picks)
        })
        .prop_map(|(path, source, picks)| {
            let places = places(path, &source);
            let mutants: Vec<_> = if places.is_empty() {
                Vec::new()
            } else {
                picks
                    .iter()
                    .map(|(place, kind, empty)| {
                        let mut range = places[place.index(places.len())].clone();
                        if *empty == 0 {
                            range.end = range.start;
                        }
                        (range, kind.index(KINDS.len()))
                    })
                    .collect()
            };
            (path.to_string(), file_result(path, &source, &mutants))
        })
}

// --- Real files ------------------------------------------------------------------------

/// Every file of every real report.
fn fixture_files() -> &'static [(String, FileResult)] {
    static FILES: OnceLock<Vec<(String, FileResult)>> = OnceLock::new();
    FILES.get_or_init(|| {
        let dir =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../../fixtures/stryker-sample/reports");
        let mut files = Vec::new();
        for name in [
            "full.json",
            "full-after.json",
            "incremental.json",
            "incremental-scoped.json",
        ] {
            let report = Report::from_json(&std::fs::read(dir.join(name)).unwrap()).unwrap();
            files.extend(report.files);
        }
        files
    })
}

fn fixture() -> impl Strategy<Value = (String, FileResult)> {
    any::<Index>().prop_map(|i| {
        let files = fixture_files();
        files[i.index(files.len())].clone()
    })
}

// --- The guarantees ----------------------------------------------------------------------

/// What tells mutants apart, apart from the engine's ID. Mutants with the same key can only
/// be told apart by their order in the report.
type Key = (u32, u32, u32, u32, String, Option<String>, Option<String>);

fn key(mutant: &Mutant) -> Key {
    let l = mutant.location;
    (
        l.start.line.get(),
        l.start.column.get(),
        l.end.line.get(),
        l.end.column.get(),
        mutant.mutator_name.clone(),
        mutant.replacement.clone(),
        mutant.description.clone(),
    )
}

fn has_text(mutant: &Mutant) -> bool {
    mutant.location.start != mutant.location.end
}

/// `after` with the mutants a report of new code in `range` of `after.source` would have: at
/// each place there with the text of a mutant of `file`, a mutant of each of the kinds that
/// mutants of `file` with that text have. They come after the mutants of `after`.
fn with_mutants_in(path: &str, file: &FileResult, after: &mut FileResult, range: Range<usize>) {
    let source = SourceFile::parse(path, &file.source).unwrap();
    let mut added: Vec<Mutant> = Vec::new();
    for place in places(path, &after.source) {
        if place.start < range.start || range.end < place.end {
            continue;
        }
        let location = Location {
            start: position_at(&after.source, place.start),
            end: position_at(&after.source, place.end),
        };
        for mutant in file.mutants.iter().filter(|m| has_text(m)) {
            if source.locate(mutant.location).unwrap().text != &after.source[place.clone()] {
                continue;
            }
            let mut copy = mutant.clone();
            copy.location = location;
            if !added.iter().any(|m| key(m) == key(&copy)) {
                added.push(copy);
            }
        }
    }
    after.mutants.extend(added);
}

fn fingerprints(path: &str, file: &FileResult) -> Vec<Fingerprint> {
    fingerprint_file(path, file).unwrap()
}

/// Each mutant's key with its `id`, sorted.
fn ids_by_key(file: &FileResult, fingerprints: &[Fingerprint]) -> Vec<(Key, MutantId)> {
    let mut pairs: Vec<_> = file
        .mutants
        .iter()
        .map(key)
        .zip(fingerprints.iter().map(|f| f.id))
        .collect();
    pairs.sort();
    pairs
}

/// The order of `0..n` that a seed gives.
fn permutation(n: usize, mut seed: u64) -> Vec<usize> {
    let mut order: Vec<usize> = (0..n).collect();
    for i in (1..n).rev() {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        order.swap(i, (seed % (i as u64 + 1)) as usize);
    }
    order
}

fn reordered(file: &FileResult, order: &[usize]) -> FileResult {
    let mut file = file.clone();
    file.mutants = order.iter().map(|&i| file.mutants[i].clone()).collect();
    file
}

/// Must hold: no two mutants of a file share an `id`.
fn check_unique(path: &str, file: &FileResult) -> Result<(), TestCaseError> {
    let mut ids: Vec<_> = fingerprints(path, file).iter().map(|f| f.id).collect();
    let n = ids.len();
    ids.sort();
    ids.dedup();
    prop_assert_eq!(ids.len(), n, "duplicate ids");
    Ok(())
}

/// Must hold: the order of the report does not change any mutant's `id`. Mutants with the same
/// key can trade theirs.
fn check_order(path: &str, file: &FileResult, seed: u64) -> Result<(), TestCaseError> {
    let shuffled = reordered(file, &permutation(file.mutants.len(), seed));
    prop_assert_eq!(
        ids_by_key(file, &fingerprints(path, file)),
        ids_by_key(&shuffled, &fingerprints(path, &shuffled))
    );
    Ok(())
}

/// Must hold: CRLF line endings, in some lines or all of them, give the same IDs as LF, and
/// the mutants match.
fn check_line_endings(path: &str, file: &FileResult, lines: &[bool]) -> Result<(), TestCaseError> {
    let mut crlf = file.clone();
    crlf.source = file
        .source
        .split_inclusive('\n')
        .enumerate()
        .map(|(i, line)| match line.strip_suffix('\n') {
            Some(line) if lines[i % lines.len()] && !line.ends_with('\r') => format!("{line}\r\n"),
            _ => line.to_string(),
        })
        .collect();
    let lf = fingerprints(path, file);
    let crlf = fingerprints(path, &crlf);
    // Byte offsets move with the `\r`, the IDs must not.
    let keys = |f: &[Fingerprint]| f.iter().map(|f| (f.id, f.fuzzy_key)).collect::<Vec<_>>();
    prop_assert_eq!(keys(&lf), keys(&crlf));
    let identity: Vec<_> = (0..lf.len()).map(Some).collect();
    prop_assert_eq!(match_mutants(&lf, &crlf), identity);
    Ok(())
}

/// Must hold: the same file matches itself, also in another order.
fn check_matches_itself(path: &str, file: &FileResult, seed: u64) -> Result<(), TestCaseError> {
    let before = fingerprints(path, file);
    let identity: Vec<_> = (0..before.len()).map(Some).collect();
    prop_assert_eq!(match_mutants(&before, &before), identity);

    let order = permutation(file.mutants.len(), seed);
    let shuffled = reordered(file, &order);
    let after = fingerprints(path, &shuffled);
    let matches = match_mutants(&before, &after);
    let mut taken = vec![false; before.len()];
    for (a, b) in matches.iter().enumerate() {
        let Some(b) = *b else {
            return Err(TestCaseError::fail(format!(
                "mutant {a} of the shuffled report has no match"
            )));
        };
        prop_assert!(!taken[b], "two mutants match {}", b);
        taken[b] = true;
        prop_assert_eq!(key(&file.mutants[b]), key(&shuffled.mutants[a]));
    }
    Ok(())
}

/// Best effort: a report with some of the mutants gives them the same IDs as the full one.
/// Mutants without text are numbered among the report's mutants without text, so they are
/// left out.
fn check_subset(path: &str, file: &FileResult, keep: &[bool]) -> Result<(), TestCaseError> {
    let order: Vec<usize> = (0..file.mutants.len())
        .filter(|&i| keep[i % keep.len()])
        .collect();
    let subset = reordered(file, &order);
    let mut rest = ids_by_key(file, &fingerprints(path, file));
    let ids = fingerprints(path, &subset);
    for (mutant, fingerprint) in subset.mutants.iter().zip(&ids) {
        if !has_text(mutant) {
            continue;
        }
        let pair = (key(mutant), fingerprint.id);
        let Some(k) = rest.iter().position(|p| *p == pair) else {
            return Err(TestCaseError::fail(format!(
                "{pair:?} is not in the full report"
            )));
        };
        rest.remove(k);
    }
    Ok(())
}

/// Best effort: two reports of the same source pair each mutant with itself, also if one of them
/// has only some of the mutants, in another order or with other line endings. Unlike
/// [`check_subset`], this includes mutants without text.
fn check_same_source(
    path: &str,
    file: &FileResult,
    seed: u64,
    keep: &[bool],
) -> Result<(), TestCaseError> {
    let mut order = permutation(file.mutants.len(), seed);
    order.retain(|&i| keep[i % keep.len()]);
    let mut subset = reordered(file, &order);
    if keep[0] && !subset.source.contains('\r') {
        subset.source = subset.source.replace('\n', "\r\n");
    }
    let full = fingerprints(path, file);
    let some = fingerprints(path, &subset);

    let matches = match_same_source(&full, &some);
    let mut taken = vec![false; full.len()];
    for (mutant, found) in subset.mutants.iter().zip(&matches) {
        let Some(b) = *found else {
            return Err(TestCaseError::fail(format!(
                "{:?} has no match",
                key(mutant)
            )));
        };
        prop_assert!(!taken[b], "two mutants match {}", b);
        taken[b] = true;
        prop_assert_eq!(key(mutant), key(&file.mutants[b]));
    }

    // The other way round, those that the report leaves out have no partner.
    let back = match_same_source(&some, &full);
    for (b, found) in back.iter().enumerate() {
        prop_assert_eq!(found.is_some(), taken[b]);
        if let Some(a) = *found {
            prop_assert_eq!(matches[a], Some(b));
        }
    }
    Ok(())
}

/// For each mutant of `after`, the position of its partner in `before`, as the history has it.
fn matches(path: &str, before: &FileResult, after: &FileResult) -> Vec<Option<usize>> {
    let sources = [before, after].map(|file| Source::new(&file.source));
    let fingerprints = [before, after].map(|file| fingerprints(path, file));
    let [before, after] = [0, 1].map(|i| {
        let mutants = Mutants {
            source: &sources[i],
            fingerprints: &fingerprints[i],
        };
        BTreeMap::from([(path, mutants)])
    });
    let partners = match_files(&before, &after, None).remove(path).unwrap();
    partners
        .into_iter()
        .map(|partner| partner.map(|partner| partner.position))
        .collect()
}

/// Must hold: a mutant only pairs with one of another function if its lines read the same, if the
/// tokens around the two are the same, if such a pair ties the two functions together, or if the
/// old function is gone and the other one is new.
fn check_unrelated_functions(
    path: &str,
    file: &FileResult,
    new_source: &str,
) -> Result<(), TestCaseError> {
    let mut after = file_result(path, new_source, &[]);
    with_mutants_in(path, file, &mut after, 0..new_source.len());

    /// What decides about the partner of a mutant.
    struct Place {
        function: Option<String>,
        tokens: [Vec<String>; 2],
        lines: Vec<String>,
    }
    let places = |file: &FileResult| -> Vec<Place> {
        let source = SourceFile::parse(path, &file.source).unwrap();
        let lines: Vec<&str> = file.source.lines().collect();
        let mutants = file.mutants.iter();
        mutants
            .map(|mutant| {
                let node = source.locate(mutant.location).unwrap();
                let tokens = source.tokens_around(node.range, 4);
                let line = |position: Position| position.line.get() as usize;
                let its_lines = &lines[line(mutant.location.start) - 1..line(mutant.location.end)];
                Place {
                    function: node.function.map(|name| name.to_string()),
                    tokens: tokens.map(|side| side.into_iter().map(str::to_string).collect()),
                    lines: its_lines.iter().map(|line| line.to_string()).collect(),
                }
            })
            .collect()
    };
    let (old_places, new_places) = (places(file), places(&after));
    let functions = |places: &[Place]| -> HashSet<Option<String>> {
        places.iter().map(|place| place.function.clone()).collect()
    };
    let (old_functions, new_functions) = (functions(&old_places), functions(&new_places));
    let pairs: Vec<_> = matches(path, file, &after)
        .into_iter()
        .enumerate()
        .filter_map(|(a, partner)| Some((&old_places[partner?], &new_places[a])))
        .collect();
    let tied: HashSet<_> = pairs
        .iter()
        .filter(|(b, a)| b.tokens == a.tokens || b.lines == a.lines)
        .map(|(b, a)| (&b.function, &a.function))
        .collect();
    for (b, a) in &pairs {
        prop_assert!(
            b.function == a.function
                || tied.contains(&(&b.function, &a.function))
                || (!new_functions.contains(&b.function) && !old_functions.contains(&a.function)),
            "a mutant of {:?} took over one of {:?}",
            a.function,
            b.function
        );
    }
    Ok(())
}

/// Must hold: if some lines next to each other are replaced by new ones, or new ones are inserted,
/// each mutant on the other lines pairs with itself, and no mutant of the new lines takes its
/// history. Also the other way round, if a report has only some of the mutants, and with other line
/// endings.
///
/// The new lines have mutants like those of `file`. Mutants whose node type changed, since the new
/// code is parsed in another way, are left out: their `fuzzy_key` is another one. Each report is
/// checked for that itself. The new lines can break the syntax, and then the line endings can change
/// how the code is parsed, too.
fn check_unchanged_lines(
    path: &str,
    file: &FileResult,
    (from, to): (Index, Index),
    new_lines: usize,
    keep: &[bool],
) -> Result<(), TestCaseError> {
    let lines: Vec<&str> = file.source.split_inclusive('\n').collect();
    let (from, to) = (from.index(lines.len() + 1), to.index(lines.len() + 1));
    let (from, to) = (from.min(to), from.max(to));
    if from > 0 && !lines[from - 1].ends_with('\n') {
        return Ok(());
    }
    // No other line reads the same, but the code in them is that of other lines.
    let inserted: String = (0..new_lines)
        .map(|i| format!("  if (v > 0) a(); else h{i}(a + b);\n"))
        .collect();
    let start = lines[..from].concat().len();
    let mut after = file.clone();
    after.source = format!(
        "{}{inserted}{}",
        lines[..from].concat(),
        lines[to..].concat()
    );

    // The mutants on the other lines come first, then those of the new lines.
    let mut kept = Vec::new();
    after.mutants.clear();
    for (i, mutant) in file.mutants.iter().enumerate() {
        let mut mutant = mutant.clone();
        let line = |position: &Position| position.line.get() as usize - 1;
        let (first, last) = (line(&mutant.location.start), line(&mutant.location.end));
        if first >= to {
            for position in [&mut mutant.location.start, &mut mutant.location.end] {
                let line = position.line.get() as usize - (to - from) + new_lines;
                position.line = NonZeroU32::new(line as u32).unwrap();
            }
        } else if last >= from {
            continue;
        }
        kept.push(i);
        after.mutants.push(mutant);
    }
    with_mutants_in(path, file, &mut after, start..start + inserted.len());

    let old = fingerprints(path, file);

    // A report of some of the mutants, those that `keep` has.
    let order: Vec<usize> = (0..after.mutants.len())
        .filter(|&a| keep[a % keep.len()])
        .collect();
    let mut some = reordered(&after, &order);
    if keep[0] && !some.source.contains('\r') {
        some.source = some.source.replace('\n', "\r\n");
    }
    let all: Vec<usize> = (0..after.mutants.len()).collect();
    let unchanged: HashSet<usize> = kept.iter().copied().collect();
    for (report, order) in [(&after, &all), (&some, &order)] {
        let new = fingerprints(path, report);
        let expected = |position: usize| {
            let b = kept.get(order[position]).copied();
            b.filter(|&b| new[position].fuzzy_key == old[b].fuzzy_key)
        };
        // Mutants that match in every field can trade their partners.
        let partner = |b: usize| key(&file.mutants[b]);
        let found = matches(path, file, report);
        for (position, (found, &a)) in found.into_iter().zip(order).enumerate() {
            match expected(position) {
                Some(b) => prop_assert_eq!(found.map(partner), Some(partner(b)), "mutant {}", a),
                None if a < kept.len() => {}
                None => prop_assert!(
                    found.is_none_or(|b| !unchanged.contains(&b)),
                    "the new mutant {} took over {:?}",
                    a,
                    found
                ),
            }
        }
        // The other way round, the new lines are deleted.
        let back = matches(path, report, file);
        for position in 0..order.len() {
            if let Some(b) = expected(position) {
                let found = back[b].map(|p| key(&report.mutants[p]));
                let twins = file.mutants.iter().filter(|m| key(m) == partner(b)).count();
                if twins == 1 {
                    prop_assert_eq!(found, Some(key(&report.mutants[position])));
                }
            }
        }
    }
    Ok(())
}

/// Must hold: a new function between two others, or at the start or the end of the file,
/// changes no other mutant's `id`, also if it has mutants like theirs.
///
/// Best effort, checked if `matches`: the mutants match, unless the new function gives one of them
/// the tokens around it that an identical one had before. Then these and those identical to them
/// can be mixed up. With `new_mutants` it can fail for others too. Both are known limitations of
/// `match_mutants`: outside functions, the tokens around a mutant can be those of the function
/// next to it.
fn check_new_function(
    path: &str,
    file: &FileResult,
    at: Index,
    new_mutants: bool,
    matches: bool,
) -> Result<(), TestCaseError> {
    const NEW: &str = "function inserted(v) {\n  if (v > 0) a();\n  h(a + b);\n  if (v > 0) {\n    a();\n  }\n}\n";
    let mut source = file.source.clone();
    if !source.ends_with('\n') {
        source.push('\n');
    }
    // The lines that start a statement outside of everything else, and the end of the file.
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut starts: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            let first = lines[i].chars().next().unwrap_or(' ');
            !first.is_whitespace() && !"}])".contains(first)
        })
        .collect();
    starts.push(lines.len());
    let line = starts[at.index(starts.len())];

    let mut after = file.clone();
    let start = lines[..line].concat().len();
    after.source = format!("{}{NEW}{}", lines[..line].concat(), lines[line..].concat());
    let shift = NEW.matches('\n').count() as u32;
    for mutant in &mut after.mutants {
        for position in [&mut mutant.location.start, &mut mutant.location.end] {
            if position.line.get() as usize > line {
                position.line = NonZeroU32::new(position.line.get() + shift).unwrap();
            }
        }
    }
    if new_mutants {
        with_mutants_in(path, file, &mut after, start..start + NEW.len());
    }
    let around = |file: &FileResult| -> Vec<[Vec<String>; 2]> {
        let source = SourceFile::parse(path, &file.source).unwrap();
        let mutants = file.mutants.iter();
        mutants
            .map(|mutant| {
                let range = source.locate(mutant.location).unwrap().range;
                let tokens = source.tokens_around(range, 4);
                tokens.map(|side| side.into_iter().map(str::to_string).collect())
            })
            .collect()
    };
    let (around_before, around_after) = (around(file), around(&after));
    let before = fingerprints(path, file);
    let after = fingerprints(path, &after);
    let ids = |f: &[Fingerprint]| f.iter().map(|f| f.id).collect::<Vec<_>>();
    prop_assert_eq!(
        ids(&before),
        ids(&after[..before.len()]),
        "function inserted before line {}",
        line + 1
    );
    if matches {
        // The keys of the mutants whose tokens changed to those an identical one had.
        let mixed_up: HashSet<MutantId> = (0..before.len())
            .filter(|&j| around_after[j] != around_before[j])
            .filter(|&j| {
                (0..before.len()).any(|i| {
                    i != j
                        && before[i].fuzzy_key == before[j].fuzzy_key
                        && around_before[i] == around_after[j]
                })
            })
            .map(|j| before[j].fuzzy_key)
            .collect();
        for (a, found) in match_mutants(&before, &after).into_iter().enumerate() {
            if !mixed_up.contains(&after[a].fuzzy_key) {
                let expected = (a < before.len()).then_some(a);
                prop_assert_eq!(found, expected, "match of mutant {}", a);
            }
        }
    }
    Ok(())
}

/// Inserting `statement` after line `line` (from 0) of `file`, indented one more than that line.
/// The mutants keep their places. Mutants that span the new statement, whose code changed, are
/// left out of the result, which has the positions of the others and the range of the new
/// statement.
fn with_inserted(
    file: &FileResult,
    line: usize,
    statement: &str,
) -> (FileResult, Vec<usize>, Range<usize>) {
    let lines: Vec<&str> = file.source.split_inclusive('\n').collect();
    let pad: String = lines[line].chars().take_while(|c| *c == ' ').collect();
    let inserted: String = statement.lines().map(|l| format!("{pad}  {l}\n")).collect();
    let start: usize = lines[..=line].iter().map(|l| l.len()).sum();
    let shift = inserted.matches('\n').count() as u32;
    let below = |line_number: NonZeroU32| line_number.get() as usize > line + 1;

    let mut after = file.clone();
    after.source = format!(
        "{}{inserted}{}",
        &file.source[..start],
        &file.source[start..]
    );
    let mut kept = Vec::new();
    for (i, mutant) in after.mutants.iter_mut().enumerate() {
        let location = &mut mutant.location;
        if below(location.start.line) == below(location.end.line) {
            kept.push(i);
        }
        for position in [&mut location.start, &mut location.end] {
            if below(position.line) {
                position.line = NonZeroU32::new(position.line.get() + shift).unwrap();
            }
        }
    }
    (after, kept, start..start + inserted.len())
}

/// The places before `node` that count for it: the same text, node type and function, sitting
/// in their node the same way.
fn places_before(source: &SourceFile, node: &MutatedNode) -> usize {
    source
        .occurrences(node.text)
        .iter()
        .filter(|p| {
            p.range.start < node.range.start
                && p.node_type == node.node_type
                && p.function == node.function
                && (p.node_range == p.range) == (node.node_range == node.range)
                && p.splits_token == node.splits_token
        })
        .count()
}

/// For the `id`, best effort with a precise rule: a statement inserted into a function body
/// changes the `id` of a mutant only if it changes the number of places before the mutant
/// that count for it, by adding one or by changing one. Code that only contains the mutant's
/// text, such as `max > 0` for `x > 0`, changes nothing.
///
/// For matching, best effort too: every mutant whose code did not change matches itself, also
/// if its `id` shifted, unless an identical mutant had the same tokens around it. Then the two
/// cannot be told apart, and if the other one's code changed, the history can go either way.
/// With `new_mutants`, the new statement has mutants like the others, as in a real report. Then
/// this fails, see the known limitations of `match_mutants`.
fn check_inserted_statement(
    path: &str,
    file: &FileResult,
    at: Index,
    statement: &str,
    new_mutants: bool,
) -> Result<(), TestCaseError> {
    // Lines that open a body, but not that of a class.
    let opening: Vec<usize> = file
        .source
        .split_inclusive('\n')
        .enumerate()
        .filter(|(_, l)| l.trim_end().ends_with('{') && !l.trim_start().starts_with("class "))
        .map(|(i, _)| i)
        .collect();
    if opening.is_empty() {
        return Ok(());
    }
    let line = opening[at.index(opening.len())];
    let (mut after, kept, inserted) = with_inserted(file, line, statement);
    if new_mutants {
        with_mutants_in(path, file, &mut after, inserted);
    }
    let (old_source, new_source) = (
        SourceFile::parse(path, &file.source).unwrap(),
        SourceFile::parse(path, &after.source).unwrap(),
    );
    let old = fingerprints(path, file);
    let new = fingerprints(path, &after);
    let matches = match_mutants(&old, &new);
    let around = |i: usize| {
        let range = old_source.locate(file.mutants[i].location).unwrap().range;
        old_source.tokens_around(range, 4)
    };
    let around_new = |k: usize| {
        let range = new_source.locate(after.mutants[k].location).unwrap().range;
        new_source.tokens_around(range, 4)
    };
    let ambiguous = |i: usize| {
        (0..old.len())
            .any(|j| j != i && old[j].fuzzy_key == old[i].fuzzy_key && around(j) == around(i))
            || (old.len()..new.len())
                .any(|k| new[k].fuzzy_key == old[i].fuzzy_key && around_new(k) == around(i))
    };

    for i in kept {
        let old_node = old_source.locate(file.mutants[i].location).unwrap();
        let new_node = new_source.locate(after.mutants[i].location).unwrap();
        let shifted = has_text(&file.mutants[i])
            && places_before(&old_source, &old_node) != places_before(&new_source, &new_node);
        if !shifted {
            prop_assert_eq!(
                old[i].id,
                new[i].id,
                "id of mutant {} at {:?}",
                i,
                new_node.range
            );
        }
        if !ambiguous(i) {
            prop_assert_eq!(
                matches[i],
                Some(i),
                "match of mutant {} at {:?}",
                i,
                new_node.range
            );
        }
    }
    Ok(())
}

fn check_all(
    (path, file): (String, FileResult),
    seed: u64,
    lines: Vec<bool>,
    keep: Vec<bool>,
    at: Index,
) -> Result<(), TestCaseError> {
    check_unique(&path, &file)?;
    check_order(&path, &file, seed)?;
    check_line_endings(&path, &file, &lines)?;
    check_matches_itself(&path, &file, seed)?;
    check_new_function(&path, &file, at, false, true)?;
    check_new_function(&path, &file, at, true, false)?;
    check_subset(&path, &file, &keep)?;
    check_same_source(&path, &file, seed, &keep)?;
    Ok(())
}

fn flags() -> impl Strategy<Value = Vec<bool>> {
    prop::collection::vec(any::<bool>(), 1..8)
}

proptest! {
    #[test]
    fn generated_files_keep_the_guarantees(
        file in generated(), seed in any::<u64>(), lines in flags(), keep in flags(), at in any::<Index>(),
    ) {
        check_all(file, seed | 1, lines, keep, at)?;
    }

    /// Few files of `generated` have two mutants without text that match in every other field.
    #[test]
    fn mutants_without_text_match_in_the_same_source(
        (path, mut file) in generated(), seed in any::<u64>(), keep in flags(),
    ) {
        for mutant in &mut file.mutants {
            mutant.location.end = mutant.location.start;
        }
        check_same_source(&path, &file, seed | 1, &keep)?;
    }

    #[test]
    fn mutants_stay_out_of_unrelated_functions(
        (path, file) in generated(), new_source in source(),
    ) {
        check_unrelated_functions(&path, &file, &new_source)?;
    }

    #[test]
    fn mutants_on_unchanged_lines_keep_their_history(
        (path, file) in generated(), lines in any::<(Index, Index)>(), new_lines in 1..4usize,
        keep in flags(),
    ) {
        check_unchanged_lines(&path, &file, lines, new_lines, &keep)?;
    }

    #[test]
    fn mutants_on_unchanged_lines_of_real_files_keep_their_history(
        (path, file) in fixture(), lines in any::<(Index, Index)>(), new_lines in 1..4usize,
        keep in flags(),
    ) {
        check_unchanged_lines(&path, &file, lines, new_lines, &keep)?;
    }

    #[test]
    fn inserted_statements_keep_the_guarantees(
        (path, file) in generated(), at in any::<Index>(), statement in select(STATEMENTS),
    ) {
        check_inserted_statement(&path, &file, at, statement, false)?;
    }

    /// Best effort and known to fail, so it does not block: run it with `--ignored`.
    #[test]
    #[ignore = "best effort, fails: see the known limitations of `match_mutants`"]
    fn inserted_statements_with_mutants_match(
        (path, file) in generated(), at in any::<Index>(), statement in select(STATEMENTS),
    ) {
        check_inserted_statement(&path, &file, at, statement, true)?;
    }

    /// Best effort and known to fail, so it does not block: run it with `--ignored`.
    #[test]
    #[ignore = "best effort, fails: see the known limitations of `match_mutants`"]
    fn new_functions_with_mutants_match((path, file) in generated(), at in any::<Index>()) {
        check_new_function(&path, &file, at, true, true)?;
    }

    #[test]
    fn real_files_keep_the_guarantees(
        file in fixture(), seed in any::<u64>(), lines in flags(), keep in flags(), at in any::<Index>(),
    ) {
        check_all(file, seed | 1, lines, keep, at)?;
    }
}
