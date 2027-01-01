//! Property tests for the guarantees in the docs of `mutrends_ingest::fingerprint` and
//! `mutrends_ingest::matching`.
//!
//! They run on generated files, full of code that is the same or nearly the same in several
//! places, in JavaScript and TypeScript and in C#, and on the files of the real StrykerJS
//! reports in `fixtures/stryker-sample`. Each guarantee is one `check_*` function, and the
//! generated and the real files run through them.

use std::collections::{BTreeMap, HashSet};
use std::num::NonZeroU32;
use std::ops::Range;
use std::path::Path;
use std::sync::OnceLock;

use proptest::prelude::*;
use proptest::sample::{Index, select};
use serde_json::json;

use mutrends_ingest::fingerprint::{Fingerprint, MutantId, fingerprint_file};
use mutrends_ingest::git::{Changes, Rename};
use mutrends_ingest::locate::{LocateError, MutatedNode, SourceFile};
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

/// [`STATEMENTS`] in C#, with braces on their own lines, as is usual there.
const CSHARP_STATEMENTS: &[&str] = &[
    "if (v > 0) a();",
    "if (max > 0) b();",
    "g(c + a + b);",
    "h(a + b);",
    "x = a + b;",
    "if (v > 0)\n{\n  a();\n}",
    "if (v > 0)\n{\n  a();\n}",
    "return v > 0 ? a : b;",
    "// v > 0 and a + b",
    "s = \"a + b\";",
    "t = $\"v > 0 {a + b}\";",
    "items.Where(x => x > 0);",
];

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

/// [`TEXTS`] in C#.
const CSHARP_TEXTS: &[&str] = &[
    "v > 0",
    "x > 0",
    "a + b",
    "c + a + b",
    "a()",
    "{\n    a();\n  }",
    "\"a + b\"",
    "v",
    "0",
];

/// What generated code looks like in one language.
struct Syntax {
    /// The paths a generated file can have. Their extensions select the grammar.
    generated: &'static [&'static str],
    /// The paths of the files that code moves between.
    paths: [&'static str; 4],
    /// The paths that the first two are renamed to.
    renamed: [&'static str; 2],
    statements: &'static [&'static str],
    texts: &'static [&'static str],
    source: fn() -> BoxedStrategy<String>,
    /// A function with this name and these lines, which have an indentation of one level.
    function: fn(&str, &str) -> String,
    /// What the first line of a statement outside of everything else does not start with.
    closers: &'static str,
}

static ECMASCRIPT: Syntax = Syntax {
    generated: &["a.js", "a.ts"],
    paths: ["a.js", "b.js", "c.js", "d.js"],
    renamed: ["renamed-a.js", "renamed-b.js"],
    statements: STATEMENTS,
    texts: TEXTS,
    source: || source().boxed(),
    function: |name, body| format!("function {name}(v) {{\n{body}}}\n"),
    closers: "}])",
};

static CSHARP: Syntax = Syntax {
    generated: &["A.cs"],
    paths: ["A.cs", "B.cs", "C.cs", "D.cs"],
    renamed: ["RenamedA.cs", "RenamedB.cs"],
    statements: CSHARP_STATEMENTS,
    texts: CSHARP_TEXTS,
    source: || csharp_source().boxed(),
    function: |name, body| format!("void {name}(int v)\n{{\n{body}}}\n"),
    closers: "{}])",
};

fn syntax_of(path: &str) -> &'static Syntax {
    if path.ends_with(".cs") {
        &CSHARP
    } else {
        &ECMASCRIPT
    }
}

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

/// Like [`source`], in C#.
fn csharp_source() -> impl Strategy<Value = String> {
    let body = || prop::collection::vec(select(CSHARP_STATEMENTS), 0..5);
    let item = prop_oneof![
        (select(NAMES), body())
            .prop_map(|(name, b)| format!("void {name}(int v)\n{{\n{}}}\n", indented(&b, 1))),
        (select(NAMES), select(NAMES), body()).prop_map(|(class, method, b)| format!(
            "class {}\n{{\n  void {method}(int v)\n  {{\n{}  }}\n}}\n",
            class.to_uppercase(),
            indented(&b, 2)
        )),
        (select(NAMES), body()).prop_map(|(name, b)| format!(
            "class {}\n{{\n  static F field = {}((v) => {{\n{}  }});\n}}\n",
            name.to_uppercase(),
            // Not a choice of its own, which would change what the stored regressions generate.
            if name == "f" { "o?.Memo" } else { "Memo" },
            indented(&b, 2)
        )),
        (select(NAMES), select(NAMES), body()).prop_map(|(class, method, b)| format!(
            "class {}\n{{\n  void I.{method}(int v) {{\n{}  }}\n}}\n",
            class.to_uppercase(),
            indented(&b, 2)
        )),
        select(TOP_LEVEL).prop_map(|s| format!("{s}\n")),
    ];
    prop::collection::vec(item, 1..6).prop_map(|items| items.concat())
}

/// Lines about `#line`, and whether they give the lines after them other numbers.
const LINE_DIRECTIVES: &[(&str, bool)] = &[
    ("#line 200", true),
    ("  # line 200 \"b.cs\"", true),
    ("#line (1, 1) - (2, 3) \"b.razor\"", true),
    ("#line hidden", false),
    ("#line default", false),
    ("// #line 200", false),
];

/// What is before and after the code in each kind of branch, or without one.
const BRANCHES: &[(&str, &str)] = &[
    ("", ""),
    ("#if A\n", "#endif\n"),
    ("#if A\n", "#else\nb();\n#endif\n"),
    ("#if A\nb();\n#else\n", "#endif\n"),
    ("#if A\nb();\n#elif B\n", "#else\nb();\n#endif\n"),
];

/// The ranges of every place in `source` where one of the texts of its language occurs.
fn places(path: &str, source: &str) -> Vec<Range<usize>> {
    let file = SourceFile::parse(path, source).unwrap();
    let mut places: Vec<_> = syntax_of(path)
        .texts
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
    let language = if path.ends_with(".cs") {
        "cs"
    } else if path.ends_with(".ts") {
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

/// A file with mutants at the places of the texts of its language: some with the same code, some
/// at the same place, some without text.
fn generated(syntax: &'static Syntax) -> impl Strategy<Value = (String, FileResult)> {
    (select(syntax.generated), (syntax.source)())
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

/// Must hold: a C# file fails if a `#line` directive renumbers its lines, whichever branches of
/// `#if`s it is in, and only then.
fn check_line_directive(
    source: &str,
    at: Index,
    (directive, renumbers): (&str, bool),
    branches: &[(&str, &str)],
) -> Result<(), TestCaseError> {
    let mut lines: Vec<&str> = source.lines().collect();
    lines.insert(at.index(lines.len() + 1), directive);
    let code = branches
        .iter()
        .fold(lines.join("\n") + "\n", |code, (before, after)| {
            format!("{before}{code}{after}")
        });

    match SourceFile::parse("A.cs", &code) {
        Ok(_) => prop_assert!(!renumbers, "not noticed:\n{code}"),
        Err(LocateError::RenumberedLines) => prop_assert!(renumbers, "wrongly failed:\n{code}"),
        Err(error) => prop_assert!(false, "{error}:\n{code}"),
    }
    Ok(())
}

/// The IDs of a mutant at each of the `places` in a C# file, in source order.
fn csharp_ids(source: &str) -> Vec<MutantId> {
    let mutants: Vec<_> = places("A.cs", source).into_iter().map(|p| (p, 0)).collect();
    let file = file_result("A.cs", source, &mutants);
    fingerprints("A.cs", &file).iter().map(|f| f.id).collect()
}

/// C# types that can have methods, split where their name goes.
const CSHARP_TYPES: &[(&str, &str)] = &[
    ("class ", ""),
    ("struct ", ""),
    ("record ", "(int A)"),
    ("record struct ", ""),
    ("interface ", ""),
    ("union ", "(A, B)"),
];

/// Must hold: the name of a C# type is part of its methods' names, so adding a type with another
/// name and the same methods above it changes none of their IDs.
fn check_inserted_type(
    statements: &[&str],
    old_type: (&str, &str),
    new_type: (&str, &str),
) -> Result<(), TestCaseError> {
    let declare = |(head, tail): (&str, &str), name| {
        let body = indented(statements, 2);
        format!("{head}{name}{tail}\n{{\n    void M()\n    {{\n{body}    }}\n}}\n")
    };
    let old_source = declare(old_type, "Old");
    let old = csharp_ids(&old_source);
    let new = csharp_ids(&(declare(new_type, "New") + &old_source));

    // The mutants are in source order, so those of the old type come last.
    prop_assert_eq!(&old[..], &new[new.len() - old.len()..]);
    Ok(())
}

/// C# operators that have a `checked` form, split where `checked` goes.
const CHECKED_OPERATORS: &[(&str, &str)] = &[
    ("public static C operator ", "-(C a)"),
    ("public static C operator ", "++(C a)"),
    ("public static C operator ", "+(C a, C b)"),
    ("public static C operator ", "/(C a, C b)"),
    ("public static explicit operator ", "int(C a)"),
    ("static C I.operator ", "*(C a, C b)"),
];

/// Must hold: the `checked` form of a C# operator has a name of its own, so adding it above the
/// unchecked one with the same code changes none of that one's IDs.
fn check_checked_operator(
    statements: &[&str],
    (head, tail): (&str, &str),
) -> Result<(), TestCaseError> {
    let operator = |checked| format!("{head}{checked}{tail}\n{{\n{}}}\n", indented(statements, 1));
    let old = csharp_ids(&format!("class C\n{{\n{}}}\n", operator("")));
    let new = csharp_ids(&format!(
        "class C\n{{\n{}{}}}\n",
        operator("checked "),
        operator("")
    ));

    // The mutants are in source order, so those of the unchecked operator come last.
    prop_assert_eq!(&old[..], &new[new.len() - old.len()..]);
    Ok(())
}

/// Elements of a C# tuple type, as a type and maybe a name. Some only differ in where a word ends.
const TUPLE_ELEMENTS: &[&[&str]] = &[
    &["A"],
    &["AB"],
    &["A", "B"],
    &["A", "BC"],
    &["AB", "C"],
    &["ABC"],
    &["A[]", "B"],
];

/// What can be between two words in C#.
const WORD_GAPS: &[&str] = &[" ", "  ", "\n", " /* c */ ", "/* c */"];

/// Must hold: conversions to different C# types have different names, so adding one above another
/// with the same code changes none of that one's IDs. Nor does formatting its type.
fn check_inserted_conversion(
    statements: &[&str],
    old_type: &[&[&str]],
    new_type: &[&[&str]],
    gap: &str,
) -> Result<(), TestCaseError> {
    let declare = |elements: &[&[&str]], gap: &str| {
        let elements: Vec<_> = elements.iter().map(|words| words.join(gap)).collect();
        let to = elements.join(", ");
        let body = indented(statements, 1);
        format!("public static implicit operator ({to})(C c)\n{{\n{body}}}\n")
    };
    let class = |members: &str| format!("class C\n{{\n{members}}}\n");
    let old = csharp_ids(&class(&declare(old_type, " ")));
    let new = csharp_ids(&class(&(declare(new_type, " ") + &declare(old_type, gap))));

    // The mutants are in source order, so those of the old conversion come last.
    prop_assert_eq!(&old[..], &new[new.len() - old.len()..]);
    Ok(())
}

/// C# code around a value that keeps the name of the field it is assigned to. It has none of the
/// `CSHARP_TEXTS`, since a mutant outside of the lambda belongs to the class.
const FIELD_VALUES: &[(&str, &str)] = &[
    ("Memo(", ")"),
    ("new F(o, ", ")"),
    ("o?.Memo(", ")"),
    ("o?.p?[i]?.q.Memo(", ")"),
    ("checked(", ")"),
    ("unchecked(", ")"),
    ("unsafe(", ")"),
    ("(F)(", ")"),
    ("(", ")!"),
];

/// Must hold: a lambda in the value of a C# field is named after the field, so adding a field with
/// another name and the same lambda above it changes none of its IDs.
fn check_inserted_field(
    statements: &[&str],
    old_value: &[(&str, &str)],
    new_value: &[(&str, &str)],
) -> Result<(), TestCaseError> {
    let declare = |name, around: &[(&str, &str)]| {
        let lambda = format!("(v) => {{\n{}  }}", indented(statements, 2));
        let value = around
            .iter()
            .fold(lambda, |value, (head, tail)| format!("{head}{value}{tail}"));
        format!("  static F {name} = {value};\n")
    };
    let old_field = declare("old", old_value);
    let old = csharp_ids(&format!("class C\n{{\n{old_field}}}\n"));
    let new_field = declare("inserted", new_value);
    let new = csharp_ids(&format!("class C\n{{\n{new_field}{old_field}}}\n"));

    // The mutants are in source order, so those of the old field come last.
    prop_assert_eq!(&old[..], &new[new.len() - old.len()..]);
    Ok(())
}

/// C# expressions that set members of an object, up to their list of members.
const INITIALIZERS: &[&str] = &["new R", "new()", "new", "b with"];

/// Must hold: a lambda in the value of a member that a C# initializer sets is named after the
/// member, so setting another member to the same lambda above it changes none of its IDs.
fn check_inserted_member(
    statements: &[&str],
    initializer: &str,
    old_value: &[(&str, &str)],
    new_value: &[(&str, &str)],
) -> Result<(), TestCaseError> {
    let set = |name, around: &[(&str, &str)]| {
        let lambda = format!("(v) => {{\n{}  }}", indented(statements, 2));
        let value = around
            .iter()
            .fold(lambda, |value, (head, tail)| format!("{head}{value}{tail}"));
        format!("    {name} = {value},\n")
    };
    let class = |members: &str| {
        format!("class C\n{{\n  static R r = {initializer} {{\n{members}  }};\n}}\n")
    };
    let old_member = set("Old", old_value);
    let old = csharp_ids(&class(&old_member));
    let new = csharp_ids(&class(&(set("Inserted", new_value) + &old_member)));

    // The mutants are in source order, so those of the old member come last.
    prop_assert_eq!(&old[..], &new[new.len() - old.len()..]);
    Ok(())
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
    let keys = |file: &FileResult| -> Vec<_> {
        let fingerprints = fingerprints(path, file).into_iter();
        fingerprints.map(|f| (f.id, f.fuzzy_key)).collect()
    };
    prop_assert_eq!(keys(file), keys(&crlf));
    let identity: Vec<_> = (0..file.mutants.len()).map(Some).collect();
    prop_assert_eq!(matches(path, file, &crlf), identity);
    Ok(())
}

/// Must hold: the same file matches itself, also in another order.
fn check_matches_itself(path: &str, file: &FileResult, seed: u64) -> Result<(), TestCaseError> {
    let identity: Vec<_> = (0..file.mutants.len()).map(Some).collect();
    prop_assert_eq!(matches(path, file, file), identity);

    let order = permutation(file.mutants.len(), seed);
    let shuffled = reordered(file, &order);
    let matches = matches(path, file, &shuffled);
    let mut taken = vec![false; file.mutants.len()];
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

/// For each mutant of each file of `after`, the path and the position of its partner in `before`, as
/// the history has it.
fn matches_between(
    before: &[(&str, &FileResult)],
    after: &[(&str, &FileResult)],
    changes: Option<&Changes>,
) -> BTreeMap<String, Vec<Option<(String, usize)>>> {
    let fingerprinted = |files: &[(&str, &FileResult)]| -> Vec<(Source, Vec<Fingerprint>)> {
        let files = files.iter();
        files
            .map(|&(path, file)| (Source::new(&file.source), fingerprints(path, file)))
            .collect()
    };
    let sides = [fingerprinted(before), fingerprinted(after)];
    let [old, new] = [(before, &sides[0]), (after, &sides[1])].map(|(files, fingerprinted)| {
        let files = files.iter().zip(fingerprinted);
        files
            .map(|(&(path, _), (source, fingerprints))| {
                let mutants = Mutants {
                    source,
                    fingerprints,
                };
                (path, mutants)
            })
            .collect::<BTreeMap<_, _>>()
    });
    match_files(&old, &new, changes)
        .into_iter()
        .map(|(path, partners)| {
            let partners = partners
                .into_iter()
                .map(|partner| partner.map(|p| (p.path.to_string(), p.position)));
            (path.to_string(), partners.collect())
        })
        .collect()
}

/// What git says about files that are at these paths before and after, without renames: a file that
/// only one side has is deleted or added, and one that differs is modified.
fn changes_between(before: &[(&str, &FileResult)], after: &[(&str, &FileResult)]) -> Changes {
    let [old, new] = [before, after].map(|files| {
        let files = files.iter().map(|&(path, file)| (path, &file.source));
        files.collect::<BTreeMap<_, _>>()
    });
    let missing = |from: &BTreeMap<&str, &String>, to: &BTreeMap<&str, &String>| {
        let paths = from.keys().filter(|path| !to.contains_key(*path));
        paths.map(|path| path.to_string()).collect()
    };
    let modified = old
        .iter()
        .filter(|(path, source)| new.get(*path).is_some_and(|new| new != *source));
    Changes {
        added: missing(&new, &old),
        deleted: missing(&old, &new),
        modified: modified.map(|(path, _)| path.to_string()).collect(),
        renamed: Vec::new(),
        maybe_renamed: Vec::new(),
    }
}

/// Like [`changes_between`], with the file at `from` renamed to `to`.
fn renaming(from: &str, to: &str) -> Changes {
    Changes {
        added: vec![to.to_string()],
        deleted: vec![from.to_string()],
        modified: Vec::new(),
        renamed: vec![Rename {
            from: from.to_string(),
            to: to.to_string(),
        }],
        maybe_renamed: Vec::new(),
    }
}

/// For each mutant of `after`, the position of its partner in `before`. The two are at `path`, or
/// `after` is at `new_path` and git took the file for renamed.
fn matches_at(
    (path, before): (&str, &FileResult),
    (new_path, after): (&str, &FileResult),
) -> Vec<Option<usize>> {
    let changes = (path != new_path).then(|| renaming(path, new_path));
    let mut matches = matches_between(&[(path, before)], &[(new_path, after)], changes.as_ref());
    let partners = matches.remove(new_path).unwrap().into_iter();
    partners
        .map(|partner| {
            partner.map(|(found, position)| {
                assert_eq!(found, path, "a partner from nowhere");
                position
            })
        })
        .collect()
}

/// For each mutant of `after`, the position of its partner in `before`, another version of the file.
fn matches(path: &str, before: &FileResult, after: &FileResult) -> Vec<Option<usize>> {
    matches_at((path, before), (path, after))
}

/// Must hold: a mutant on a changed line is new. So the lines of two partners read the same, and both
/// are the same mutant at the same place in them. Partners also follow each other in the same order,
/// and the mutants of one line stay together on one line.
fn check_changed_lines(
    path: &str,
    file: &FileResult,
    new_source: &str,
) -> Result<(), TestCaseError> {
    let mut after = file_result(path, new_source, &[]);
    with_mutants_in(path, file, &mut after, 0..new_source.len());

    // The lines of a mutant, where it is in them, and what it does.
    let in_its_lines = |file: &FileResult, mutant: &Mutant| {
        let (first, start, last, end, mutator, replacement, description) = key(mutant);
        let lines = file.source.lines().skip(first as usize - 1);
        let lines: Vec<String> = lines
            .take((last - first) as usize + 1)
            .map(str::to_string)
            .collect();
        (lines, start, end, mutator, replacement, description)
    };
    let line = |mutant: &Mutant| mutant.location.start.line;
    let mut pairs: Vec<_> = matches(path, file, &after)
        .into_iter()
        .zip(&after.mutants)
        .filter_map(|(partner, mutant)| Some((&file.mutants[partner?], mutant)))
        .collect();
    for (b, a) in &pairs {
        prop_assert_eq!(in_its_lines(file, b), in_its_lines(&after, a));
    }
    pairs.sort_by_key(|(b, a)| (line(b), line(a)));
    prop_assert!(pairs.is_sorted_by_key(|(_, a)| line(a)), "partners cross");
    for pair in pairs.windows(2) {
        let [(b1, a1), (b2, a2)] = [pair[0], pair[1]];
        prop_assert_eq!(
            line(b1) == line(b2),
            line(a1) == line(a2),
            "a line was split, or two were joined"
        );
    }
    Ok(())
}

/// Must hold: if some lines next to each other are replaced by new ones, or new ones are inserted,
/// each mutant on the other lines pairs with itself, and no mutant of the new lines takes its
/// history. Also the other way round, if a report has only some of the mutants, and with other line
/// endings.
///
/// At least one of the new lines is one that the file doesn't have. The others can be copies of its
/// lines, but then neither the new lines nor the replaced ones may read like the line right above or
/// below them.
///
/// The new lines have mutants like those of `file`. Mutants whose node type changed, since the new
/// code is parsed in another way, are left out: their `fuzzy_key` is another one. Each report is
/// checked for that itself. The new lines can break the syntax, and then the line endings can change
/// how the code is parsed, too.
///
/// All of it also holds if git takes the file at `new_path` for the renamed one at `path`.
fn check_unchanged_lines(
    (path, new_path): (&str, &str),
    file: &FileResult,
    (from, to): (Index, Index),
    new_lines: &[Option<Index>],
    keep: &[bool],
) -> Result<(), TestCaseError> {
    let lines: Vec<&str> = file.source.split_inclusive('\n').collect();
    let (from, to) = (from.index(lines.len() + 1), to.index(lines.len() + 1));
    let (from, to) = (from.min(to), from.max(to));
    if from > 0 && !lines[from - 1].ends_with('\n') {
        return Ok(());
    }
    let text = |line: usize| lines[line].trim_end_matches(['\r', '\n']);
    // No other line reads like one that isn't a copy, but the code in it is that of other lines.
    let inserted: String = (0..)
        .zip(new_lines)
        .map(|(i, copy)| match copy {
            Some(copy) if !lines.is_empty() => format!("{}\n", text(copy.index(lines.len()))),
            _ => format!("  if (v > 0) a(); else h{i}(a + b);\n"),
        })
        .collect();
    // Known limitation: if one of the changed lines reads like the line right above or below them, the
    // diff can take either for the unchanged one. That is no problem if no new line is a copy.
    if new_lines.iter().any(Option::is_some) {
        // After the last `\n`, there is an empty line.
        let above = from.checked_sub(1).map(text);
        let below = (to < lines.len()).then(|| text(to)).or(Some(""));
        let mut changed = inserted.lines().chain((from..to).map(text));
        if changed.any(|line| [above, below].contains(&Some(line))) {
            return Ok(());
        }
    }
    let new_lines = new_lines.len();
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
        let new = fingerprints(new_path, report);
        let expected = |position: usize| {
            let b = kept.get(order[position]).copied();
            b.filter(|&b| new[position].fuzzy_key == old[b].fuzzy_key)
        };
        // Mutants that match in every field can trade their partners.
        let partner = |b: usize| key(&file.mutants[b]);
        let found = matches_at((path, file), (new_path, report));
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
        let back = matches_at((new_path, report), (path, file));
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

/// Must hold: a new function between two others, or at the start or the end of the file, changes no
/// other mutant's `id`. This also holds if the new function has mutants like theirs.
///
/// Leaves out two known limitations of `fingerprint`: the new function's name is not one the file
/// has already, and it is in no C# branch after an `#else` or `#elif`.
///
/// Best effort: each of the other mutants pairs with itself, and those of the new function are new.
/// The docs of `matching` don't guarantee that, since the new function often ends with a copy of the
/// line above it, `}`. The line diff only gets it right because it prefers blocks that start and end
/// at a low indentation.
fn check_new_function(
    path: &str,
    file: &FileResult,
    at: Index,
    new_mutants: bool,
) -> Result<(), TestCaseError> {
    let syntax = syntax_of(path);
    let body = [
        syntax.statements[0],
        syntax.statements[3],
        syntax.statements[5],
    ];
    let new = (syntax.function)("inserted", &indented(&body, 1));
    let mut source = file.source.clone();
    if !source.ends_with('\n') {
        source.push('\n');
    }
    // The lines that start a statement outside of everything else, and the end of the file.
    let lines: Vec<&str> = source.split_inclusive('\n').collect();
    let mut starts: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            let first = lines[i].chars().next().unwrap_or(' ');
            !first.is_whitespace() && !syntax.closers.contains(first)
        })
        .collect();
    starts.push(lines.len());
    let line = starts[at.index(starts.len())];

    let mut after = file.clone();
    let start = lines[..line].concat().len();
    after.source = format!("{}{new}{}", lines[..line].concat(), lines[line..].concat());
    let shift = new.matches('\n').count() as u32;
    for mutant in &mut after.mutants {
        for position in [&mut mutant.location.start, &mut mutant.location.end] {
            if position.line.get() as usize > line {
                position.line = NonZeroU32::new(position.line.get() + shift).unwrap();
            }
        }
    }
    if new_mutants {
        with_mutants_in(path, file, &mut after, start..start + new.len());
    }
    let ids = |file: &FileResult| -> Vec<_> {
        let fingerprints = fingerprints(path, file).into_iter();
        fingerprints.map(|f| f.id).collect()
    };
    let old = file.mutants.len();
    prop_assert_eq!(
        &ids(file)[..],
        &ids(&after)[..old],
        "function inserted before line {}",
        line + 1
    );
    let expected: Vec<_> = (0..after.mutants.len())
        .map(|a| (a < old).then_some(a))
        .collect();
    prop_assert_eq!(matches(path, file, &after), expected);
    Ok(())
}

/// Inserting `statement` after line `line` (from 0) of `file`, indented one more than that line.
/// The mutants keep their places. Mutants that span the new statement, whose code changed, are
/// left out of the result, which has the positions of the others.
fn with_inserted(file: &FileResult, line: usize, statement: &str) -> (FileResult, Vec<usize>) {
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
    (after, kept)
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

/// Best effort with a precise rule: a statement inserted into a function body changes the `id` of a
/// mutant only if it changes the number of places before the mutant that count for it, by adding one
/// or by changing one. Code that only contains the mutant's text, such as `max > 0` for `x > 0`,
/// changes nothing.
///
/// [`check_unchanged_lines`] checks which mutants pair after an insertion.
fn check_inserted_statement(
    path: &str,
    file: &FileResult,
    at: Index,
    statement: &str,
) -> Result<(), TestCaseError> {
    // Lines that open a body, but not that of a class. A brace on its own line opens that of the
    // line above.
    let lines: Vec<&str> = file.source.split_inclusive('\n').collect();
    let opening: Vec<usize> = (0..lines.len())
        .filter(|&i| {
            let header = match lines[i].trim() {
                "{" if i > 0 => lines[i - 1],
                _ => lines[i],
            };
            lines[i].trim_end().ends_with('{') && !header.trim_start().starts_with("class ")
        })
        .collect();
    if opening.is_empty() {
        return Ok(());
    }
    let line = opening[at.index(opening.len())];
    let (after, kept) = with_inserted(file, line, statement);
    let (old_source, new_source) = (
        SourceFile::parse(path, &file.source).unwrap(),
        SourceFile::parse(path, &after.source).unwrap(),
    );
    let old = fingerprints(path, file);
    let new = fingerprints(path, &after);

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
    }
    Ok(())
}

/// The path that the file at `path` is renamed to. Its extension stays, since that selects the
/// grammar.
fn renamed_path(path: &str) -> String {
    format!("renamed/{path}")
}

/// Must hold: a file that git takes for renamed keeps its mutants, also with other line endings and
/// if the report has only some of them.
fn check_renamed(
    path: &str,
    file: &FileResult,
    seed: u64,
    keep: &[bool],
) -> Result<(), TestCaseError> {
    let mut order = permutation(file.mutants.len(), seed);
    order.retain(|&i| keep[i % keep.len()]);
    let mut renamed = reordered(file, &order);
    if keep[0] && !renamed.source.contains('\r') {
        renamed.source = renamed.source.replace('\n', "\r\n");
    }

    let found = matches_at((path, file), (&renamed_path(path), &renamed));

    let mut taken = vec![false; file.mutants.len()];
    for (mutant, found) in renamed.mutants.iter().zip(found) {
        let Some(b) = found else {
            return Err(TestCaseError::fail(format!(
                "{:?} has no match",
                key(mutant)
            )));
        };
        prop_assert!(!taken[b], "two mutants match {}", b);
        taken[b] = true;
        prop_assert_eq!(key(mutant), key(&file.mutants[b]));
    }
    Ok(())
}

/// A function that moves to another file. Its name, and so its first line, is in no other code.
fn moving_block(syntax: &'static Syntax) -> impl Strategy<Value = String> {
    prop::collection::vec(select(syntax.statements), 1..5)
        .prop_map(move |body| (syntax.function)("movedAway", &indented(&body, 1)))
}

/// The files before and after `block` moves from the first file, `a`, to the second, `b`: around it
/// in `a` is `left`, and `b` has `right` above it, which is a file of its own before if it isn't empty.
struct Move {
    before: Vec<(&'static str, FileResult)>,
    after: Vec<(&'static str, FileResult)>,
    /// For each mutant of `b` in the moved block, its position and that of the same one in `a`.
    moved: Vec<(usize, usize)>,
}

impl Move {
    fn new(
        syntax: &'static Syntax,
        left: (&str, &str),
        block: &str,
        right: &str,
        shift: usize,
    ) -> Self {
        let (above, below) = left;
        let [a, b, ..] = syntax.paths;
        let pad = " ".repeat(shift);
        let shifted: String = block.lines().map(|line| format!("{pad}{line}\n")).collect();
        let old = format!("{above}{block}{below}");
        let new = format!("{right}{shifted}");

        // Mutants of the block, then those of the rest of the file.
        let mutants =
            |path: &str, source: &str, range: Range<usize>| -> Vec<(Range<usize>, usize)> {
                let places = places(path, source).into_iter();
                let inside = places.filter(|p| range.start <= p.start && p.end <= range.end);
                inside
                    .enumerate()
                    .map(|(i, place)| (place, i % KINDS.len()))
                    .collect()
            };
        let in_block = mutants(a, block, 0..block.len());
        let at = |source_start: usize, pad: usize| -> Vec<(Range<usize>, usize)> {
            // Where an offset of the block is, in a source that has it at `source_start` with every
            // line indented by `pad`.
            let place = |offset: usize| {
                let lines_before = block[..offset].matches('\n').count();
                source_start + offset + (lines_before + 1) * pad
            };
            let places = in_block.iter();
            places
                .map(|(range, kind)| (place(range.start)..place(range.end), *kind))
                .collect()
        };
        let mut before_a = at(above.len(), 0);
        let count = before_a.len();
        before_a.extend(mutants(a, &old, 0..above.len()));
        let mut after_b = at(right.len(), shift);
        after_b.extend(mutants(b, &new, 0..right.len()));
        let without = format!("{above}{below}");

        let mut before = vec![(a, file_result(a, &old, &before_a))];
        let mut after = vec![(b, file_result(b, &new, &after_b))];
        let kept = mutants(a, &without, 0..above.len());
        after.push((a, file_result(a, &without, &kept)));
        if !right.is_empty() {
            let mutants = mutants(b, right, 0..right.len());
            before.push((b, file_result(b, right, &mutants)));
        }
        Self {
            before,
            after,
            moved: (0..count).map(|i| (i, i)).collect(),
        }
    }

    fn files<'a>(files: &'a [(&'static str, FileResult)]) -> Vec<(&'static str, &'a FileResult)> {
        files.iter().map(|(path, file)| (*path, file)).collect()
    }

    fn matches(&self) -> BTreeMap<String, Vec<Option<(String, usize)>>> {
        let (before, after) = (Self::files(&self.before), Self::files(&self.after));
        let changes = changes_between(&before, &after);
        matches_between(&before, &after, Some(&changes))
    }
}

/// The mutants at `path` that have a partner at `a`.
fn taken_from_a(
    matches: &BTreeMap<String, Vec<Option<(String, usize)>>>,
    a: &str,
    path: &str,
) -> Vec<(usize, usize)> {
    let partners = matches[path].iter().enumerate();
    partners
        .filter_map(|(i, partner)| {
            let (from, position) = partner.as_ref()?;
            (from == a && path != a).then_some((i, *position))
        })
        .collect()
}

/// Must hold: the mutants of a block that clearly moves to another file pair with themselves, also if
/// its indentation shifts, and no other mutant takes their history.
fn check_moved(
    syntax: &'static Syntax,
    left: (&str, &str),
    block: &str,
    right: &str,
    shift: usize,
) -> Result<(), TestCaseError> {
    let moved = Move::new(syntax, left, block, right, shift);
    let matches = moved.matches();
    let [a, b, ..] = syntax.paths;

    prop_assert_eq!(taken_from_a(&matches, a, b), moved.moved.clone());
    let block_mutants = moved.moved.len();
    let in_a = matches[a].iter().flatten();
    for (path, position) in in_a {
        prop_assert!(path != a || *position >= block_mutants);
    }
    Ok(())
}

/// Must hold: a block has no partner if it stays in the old file, is in two places before or after,
/// git doesn't list one of its files as changed, or the report leaves out the modified or renamed file
/// it was in.
fn check_unclear_moves(
    syntax: &'static Syntax,
    left: (&str, &str),
    block: &str,
    right: &str,
    shift: usize,
) -> Result<(), TestCaseError> {
    let Move { before, after, .. } = Move::new(syntax, left, block, right, shift);
    let [a, b, c, _] = syntax.paths;
    let (before, after) = (Move::files(&before), Move::files(&after));
    let changes = changes_between(&before, &after);
    let found = |before: &[(&str, &FileResult)],
                 after: &[(&str, &FileResult)],
                 changes: Option<&Changes>| {
        let matches = matches_between(before, after, changes);
        let other_paths = matches.iter().flat_map(|(path, partners)| {
            let partners = partners.iter().flatten();
            partners.filter(move |(from, _)| from != path)
        });
        other_paths.count()
    };
    let file = |files: &[(&str, &FileResult)], path: &str| -> FileResult {
        let mut files = files.iter();
        files.find(|(p, _)| *p == path).unwrap().1.clone()
    };
    let (old_a, new_b) = (file(&before, a), file(&after, b));

    // It stays in `a`, which changes elsewhere.
    let mut stays = old_a.clone();
    stays.source.push_str("added();\n");
    let mut copied = without(&after, a);
    copied.push((a, &stays));
    let changed = changes_between(&before, &copied);
    prop_assert_eq!(found(&before, &copied, Some(&changed)), 0, "it stays");

    // It is in two files after.
    let mut twice = after.clone();
    twice.push((c, &new_b));
    let changed = changes_between(&before, &twice);
    prop_assert_eq!(found(&before, &twice, Some(&changed)), 0, "twice after");

    // It was in two files before.
    let mut twice = before.clone();
    twice.push((c, &old_a));
    let changed = changes_between(&twice, &after);
    prop_assert_eq!(found(&twice, &after, Some(&changed)), 0, "twice before");

    // Git doesn't list one of the two.
    for unlisted in [a, b] {
        let mut changes = changes.clone();
        for list in [&mut changes.added, &mut changes.modified] {
            list.retain(|path| path != unlisted);
        }
        prop_assert_eq!(found(&before, &after, Some(&changes)), 0, "{}", unlisted);
    }
    prop_assert_eq!(found(&before, &after, None), 0, "no repository");

    // The report leaves out `a`.
    let left_out = without(&after, a);
    prop_assert_eq!(found(&before, &left_out, Some(&changes)), 0, "left out");
    // Also if it was renamed: the block can still be in it.
    let mut renamed = changes.clone();
    renamed.modified.retain(|path| path != a);
    renamed.deleted.push(a.to_string());
    renamed.added.push(c.to_string());
    renamed.renamed = renaming(a, c).renamed;
    let pairs = found(&before, &left_out, Some(&renamed));
    prop_assert_eq!(pairs, 0, "renamed and left out");
    Ok(())
}

/// What happens to a file that functions move out of.
#[derive(Debug, Clone, Copy)]
enum Fate {
    Stays,
    Renamed,
    Deleted,
}

/// A file that functions move out of: they follow each other between the code `above` and `below`.
#[derive(Debug, Clone)]
struct Origin {
    above: String,
    below: String,
    fate: Fate,
}

/// A file that functions move to, below the code `above`. That is new too, or was there before.
#[derive(Debug, Clone)]
struct Destination {
    above: String,
    is_new: bool,
    /// How far the functions are indented there. It is the same for all of them: else the line diff can
    /// take the last line of one for the last line of `above`.
    shift: usize,
}

/// A function that moves from one of the first two files to one of the other two, by their
/// positions among them.
#[derive(Debug, Clone)]
struct MovedFunction {
    body: String,
    from: usize,
    to: usize,
    /// Whether a blank line is above it, before and after.
    blank_above: (bool, bool),
}

fn moved_functions(
    syntax: &'static Syntax,
) -> impl Strategy<Value = ([Origin; 2], [Destination; 2], Vec<MovedFunction>)> {
    let source = syntax.source;
    let origin = || {
        let fate = select(&[Fate::Stays, Fate::Renamed, Fate::Deleted][..]);
        (source(), source(), fate).prop_map(|(above, below, fate)| Origin { above, below, fate })
    };
    let destination = || {
        let above = prop_oneof![1 => Just(String::new()), 3 => source()];
        // Mostly none: functions that shift by another width don't share their ends.
        let shift = prop_oneof![3 => Just(0), 1 => Just(2), 1 => Just(4)];
        (above, any::<bool>(), shift).prop_map(|(above, is_new, shift)| Destination {
            is_new: is_new || above.is_empty(),
            above,
            shift,
        })
    };
    let body = prop::collection::vec(select(syntax.statements), 1..4);
    let function = (body, 0..2usize, 0..2usize, any::<(bool, bool)>());
    let functions = prop::collection::vec(function, 2..5).prop_map(|functions| {
        let functions = functions.into_iter();
        functions
            .map(|(body, from, to, blank_above)| MovedFunction {
                body: indented(&body, 1),
                from,
                to,
                blank_above,
            })
            .collect()
    });
    (
        [origin(), origin()],
        [destination(), destination()],
        functions,
    )
}

/// A file with functions that move, while it is put together.
#[derive(Default)]
struct Draft {
    source: String,
    mutants: Vec<(Range<usize>, usize)>,
    /// The mutants of the functions: the function, which one of its mutants, and the position of that
    /// in `mutants`.
    moving: Vec<(usize, usize, usize)>,
}

impl Draft {
    /// Adds code that doesn't move, with mutants.
    fn push(&mut self, path: &str, code: &str) {
        let start = self.source.len();
        self.source.push_str(code);
        let places = places(path, code).into_iter().enumerate();
        self.mutants.extend(
            places.map(|(i, place)| (start + place.start..start + place.end, i % KINDS.len())),
        );
    }

    fn push_function(&mut self, path: &str, number: usize, body: &str, shift: usize) {
        let function = (syntax_of(path).function)(&format!("movedAway{number}"), body);
        let pad = " ".repeat(shift);
        // The whole body is one of the mutants, as in the reports of StrykerJS.
        let mut places = places(path, &function);
        places.push(function.find('{').unwrap()..function.len() - 1);
        let start = self.source.len();
        let place = |offset: usize| {
            let lines_before = function[..offset].matches('\n').count();
            start + offset + (lines_before + 1) * shift
        };
        for (i, range) in places.iter().enumerate() {
            self.moving.push((number, i, self.mutants.len()));
            let range = place(range.start)..place(range.end);
            self.mutants.push((range, i % KINDS.len()));
        }
        let lines = function.lines().map(|line| format!("{pad}{line}\n"));
        self.source.extend(lines);
    }

    fn file(&self, path: &str) -> FileResult {
        file_result(path, &self.source, &self.mutants)
    }
}

/// Whether `function`, with its brace on a line of its own, has a body that the code of `files` has
/// more than once, apart from indentation and blank lines. That is a known limitation of
/// `matching`: a block can then grow over the end of the function.
fn has_a_braced_body_twice(files: &[(&str, &FileResult)], function: &str) -> bool {
    fn code(text: &str) -> impl Iterator<Item = &str> {
        text.lines()
            .map(str::trim_start)
            .filter(|line| !line.is_empty())
    }
    let body: Vec<&str> = code(function).skip_while(|line| *line != "{").collect();
    if body.is_empty() {
        return false;
    }
    let found = files.iter().flat_map(|(_, file)| {
        let lines: Vec<&str> = code(&file.source).collect();
        let windows = lines.windows(body.len());
        let found: Vec<()> = windows.filter(|w| *w == body).map(|_| ()).collect();
        found
    });
    found.count() > 1
}

/// Must hold: if several functions that follow each other move, each to one of several files, the
/// mutants of each pair with themselves, and no other mutant takes their history. That includes
/// functions of two files that move to the same one, and those whose old file is renamed or deleted.
///
/// One known limitation is left out: a function for which [`has_a_braced_body_twice`] holds, before
/// or after, can lose its history. It still must not go to another mutant.
fn check_moved_functions(
    syntax: &'static Syntax,
    origins: &[Origin; 2],
    destinations: &[Destination; 2],
    functions: &[MovedFunction],
) -> Result<(), TestCaseError> {
    let (mut before, mut after) = (Vec::new(), Vec::new());
    let mut renamed = Vec::new();
    // Where each mutant of each function is before, and after.
    let mut old_places = BTreeMap::new();
    let mut new_places = BTreeMap::new();
    let [a, b, c, d] = syntax.paths;
    let [renamed_a, renamed_b] = syntax.renamed;
    let files = [(a, renamed_a), (b, renamed_b)];
    for (i, (origin, (path, new_path))) in origins.iter().zip(files).enumerate() {
        let mut old = Draft::default();
        old.push(path, &origin.above);
        for (number, function) in functions.iter().enumerate().filter(|(_, f)| f.from == i) {
            if function.blank_above.0 {
                old.source.push('\n');
            }
            old.push_function(path, number, &function.body, 0);
        }
        old.push(path, &origin.below);
        for &(number, mutant, position) in &old.moving {
            old_places.insert((number, mutant), (path.to_string(), position));
        }
        before.push((path, old.file(path)));

        let mut new = Draft::default();
        new.push(path, &origin.above);
        new.push(path, &origin.below);
        match origin.fate {
            Fate::Stays => after.push((path, new.file(path))),
            Fate::Renamed => {
                after.push((new_path, new.file(new_path)));
                renamed.extend(renaming(path, new_path).renamed);
            }
            Fate::Deleted => {}
        }
    }
    for (i, (destination, path)) in destinations.iter().zip([c, d]).enumerate() {
        let mut new = Draft::default();
        new.push(path, &destination.above);
        if !destination.is_new {
            before.push((path, new.file(path)));
        }
        for (number, function) in functions.iter().enumerate().filter(|(_, f)| f.to == i) {
            if function.blank_above.1 {
                new.source.push('\n');
            }
            new.push_function(path, number, &function.body, destination.shift);
        }
        for &(number, mutant, position) in &new.moving {
            new_places.insert((path.to_string(), position), (number, mutant));
        }
        after.push((path, new.file(path)));
    }

    let (before, after) = (Move::files(&before), Move::files(&after));
    let changes = Changes {
        renamed,
        ..changes_between(&before, &after)
    };
    let matches = matches_between(&before, &after, Some(&changes));

    let may_be_lost: HashSet<usize> = functions
        .iter()
        .enumerate()
        .filter(|(number, function)| {
            let code = (syntax.function)(&format!("movedAway{number}"), &function.body);
            [&before, &after]
                .iter()
                .any(|files| has_a_braced_body_twice(files, &code))
        })
        .map(|(number, _)| number)
        .collect();

    let of_functions: HashSet<_> = old_places.values().collect();
    for (path, partners) in &matches {
        for (position, partner) in partners.iter().enumerate() {
            match new_places.get(&(path.clone(), position)) {
                Some((number, _)) if partner.is_none() && may_be_lost.contains(number) => {}
                Some(mutant) => prop_assert_eq!(
                    partner.as_ref(),
                    Some(&old_places[mutant]),
                    "function and mutant {:?} in {}",
                    mutant,
                    path
                ),
                None => prop_assert!(
                    partner.as_ref().is_none_or(|p| !of_functions.contains(p)),
                    "mutant {} of {} takes the history of {:?}",
                    position,
                    path,
                    partner
                ),
            }
        }
    }
    Ok(())
}

/// The files but the one at `path`.
fn without<'a>(
    files: &[(&'static str, &'a FileResult)],
    path: &str,
) -> Vec<(&'static str, &'a FileResult)> {
    let others = files.iter().filter(|(p, _)| *p != path);
    others.copied().collect()
}

/// Files made of pieces of the others, some of them indented, and new lines.
fn spliced(
    syntax: &'static Syntax,
    pool: Vec<String>,
) -> impl Strategy<Value = Vec<(&'static str, String)>> {
    let piece = (any::<Index>(), any::<(Index, Index)>(), 0..3usize);
    let file = prop::collection::vec(piece, 1..4);
    prop::collection::btree_map(select(syntax.paths.to_vec()), file, 1..4).prop_map(move |files| {
        let files = files.into_iter().map(|(path, pieces)| {
            let pieces = pieces.iter().map(|(of, (from, to), shift)| {
                let lines: Vec<&str> = pool[of.index(pool.len())].lines().collect();
                let (from, to) = (from.index(lines.len() + 1), to.index(lines.len() + 1));
                let pad = " ".repeat(*shift * 2);
                let lines = lines[from.min(to)..from.max(to)].iter();
                lines
                    .map(|line| format!("{pad}{line}\n"))
                    .collect::<String>()
            });
            (path, pieces.collect())
        });
        files.collect()
    })
}

/// Two sets of files with common code, with mutants, and which deleted file git takes for renamed to
/// which added one.
type TwoSides = [Vec<(&'static str, FileResult)>; 2];

fn two_sides(syntax: &'static Syntax) -> impl Strategy<Value = (TwoSides, Vec<Index>)> {
    let pool = prop::collection::vec((syntax.source)(), 2..4);
    let sides =
        pool.prop_flat_map(move |pool| (spliced(syntax, pool.clone()), spliced(syntax, pool)));
    let picks = prop::collection::vec((any::<Index>(), any::<Index>()), 0..30);
    let renames = prop::collection::vec(any::<Index>(), 0..3);
    (sides, picks, renames).prop_map(|((before, after), picks, renames)| {
        let with_mutants = |files: Vec<(&'static str, String)>| {
            let files = files.into_iter().map(|(path, source)| {
                // Pieces of code needn't parse, so only places that there are get mutants.
                let places = places(path, &source);
                let mutants: Vec<_> = picks
                    .iter()
                    .filter(|_| !places.is_empty())
                    .map(|(place, kind)| {
                        (
                            places[place.index(places.len())].clone(),
                            kind.index(KINDS.len()),
                        )
                    })
                    .collect();
                (path, file_result(path, &source, &mutants))
            });
            files.collect()
        };
        ([with_mutants(before), with_mutants(after)], renames)
    })
}

/// Must hold for any two sets of files: the lines of two partners read the same apart from an
/// indentation that all of them shift by, no mutant has two partners, and the matches at the same
/// path don't depend on what git says.
fn check_any_files(sides: &TwoSides, renames: &[Index]) -> Result<(), TestCaseError> {
    let [before, after] = [0, 1].map(|side| Move::files(&sides[side]));
    let mut changes = changes_between(&before, &after);
    let mut added = changes.added.clone();
    for (from, to) in changes.deleted.iter().zip(renames) {
        if added.is_empty() {
            break;
        }
        changes.renamed.push(Rename {
            from: from.clone(),
            to: added.remove(to.index(added.len())),
        });
    }
    let matches = matches_between(&before, &after, Some(&changes));
    let without = matches_between(&before, &after, None);

    let mut taken = HashSet::new();
    for (path, partners) in &matches {
        let new = &after.iter().find(|(p, _)| p == path).unwrap().1;
        for (i, partner) in partners.iter().enumerate() {
            match &without[path][i] {
                Some(same_path) => prop_assert_eq!(partner.as_ref(), Some(same_path)),
                None => prop_assert!(partner.as_ref().is_none_or(|(from, _)| from != path)),
            }
            let Some((from, position)) = partner else {
                continue;
            };
            prop_assert!(taken.insert((from, position)), "two partners");
            let old = &before.iter().find(|(p, _)| p == from).unwrap().1;
            let (old_mutant, new_mutant) = (&old.mutants[*position], &new.mutants[i]);
            prop_assert_eq!(&old_mutant.mutator_name, &new_mutant.mutator_name);
            prop_assert!(
                same_apart_from_a_shift((old, old_mutant), (new, new_mutant)),
                "{:?} of {} and {:?} of {}",
                key(new_mutant),
                path,
                key(old_mutant),
                from
            );
        }
    }
    Ok(())
}

/// Whether the lines of the two mutants read the same, apart from an indentation that all lines
/// that aren't blank shift by, and the mutants are at the same place in them.
fn same_apart_from_a_shift(old: (&FileResult, &Mutant), new: (&FileResult, &Mutant)) -> bool {
    let lines = |(file, mutant): (&FileResult, &Mutant)| -> Vec<String> {
        let (first, _, last, ..) = key(mutant);
        let lines = file.source.lines().skip(first as usize - 1);
        lines
            .take((last - first) as usize + 1)
            .map(str::to_string)
            .collect()
    };
    let indentation = |line: &str| (line.len() - line.trim_start().len()) as isize;
    let (a, b) = (lines(old), lines(new));
    let shift = indentation(&b[0]) - indentation(&a[0]);
    let column = |mutant: &Mutant| mutant.location.start.column.get() as isize;
    a.len() == b.len()
        && column(new.1) - column(old.1) == shift
        && a.iter().zip(&b).all(|(a, b)| {
            a.trim_start() == b.trim_start()
                && (a.trim().is_empty() || indentation(b) - indentation(a) == shift)
        })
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
    check_new_function(&path, &file, at, false)?;
    check_new_function(&path, &file, at, true)?;
    check_subset(&path, &file, &keep)?;
    check_same_source(&path, &file, seed, &keep)?;
    check_renamed(&path, &file, seed, &keep)?;
    Ok(())
}

fn flags() -> impl Strategy<Value = Vec<bool>> {
    prop::collection::vec(any::<bool>(), 1..8)
}

/// Lines for [`check_unchanged_lines`]: copies of the file's lines, and at least one that it doesn't
/// have.
fn new_lines() -> impl Strategy<Value = Vec<Option<Index>>> {
    prop::collection::vec(prop::option::of(any::<Index>()), 1..5)
        .prop_filter("one line is new", |lines| lines.iter().any(Option::is_none))
}

proptest! {
    #[test]
    fn generated_files_keep_the_guarantees(
        file in generated(&ECMASCRIPT), seed in any::<u64>(), lines in flags(), keep in flags(), at in any::<Index>(),
    ) {
        check_all(file, seed | 1, lines, keep, at)?;
    }

    /// Few files of `generated` have two mutants without text that match in every other field.
    #[test]
    fn mutants_without_text_match_in_the_same_source(
        (path, mut file) in generated(&ECMASCRIPT), seed in any::<u64>(), keep in flags(),
    ) {
        for mutant in &mut file.mutants {
            mutant.location.end = mutant.location.start;
        }
        check_same_source(&path, &file, seed | 1, &keep)?;
    }

    #[test]
    fn mutants_on_changed_lines_are_new(
        (path, file) in generated(&ECMASCRIPT), new_source in source(),
    ) {
        check_changed_lines(&path, &file, &new_source)?;
    }

    #[test]
    fn mutants_on_unchanged_lines_keep_their_history(
        (path, file) in generated(&ECMASCRIPT), lines in any::<(Index, Index)>(), new_lines in new_lines(),
        keep in flags(),
    ) {
        check_unchanged_lines((&path, &path), &file, lines, &new_lines, &keep)?;
    }

    #[test]
    fn mutants_on_unchanged_lines_of_renamed_files_keep_their_history(
        (path, file) in generated(&ECMASCRIPT), lines in any::<(Index, Index)>(), new_lines in new_lines(),
        keep in flags(),
    ) {
        check_unchanged_lines((&path, &renamed_path(&path)), &file, lines, &new_lines, &keep)?;
    }

    #[test]
    fn mutants_of_a_moved_block_keep_their_history(
        above in source(), below in source(), block in moving_block(&ECMASCRIPT), right in source(),
        into_a_new_file in any::<bool>(), shift in 0..3usize,
    ) {
        let right = if into_a_new_file { "" } else { &right };
        check_moved(&ECMASCRIPT, (&above, &below), &block, right, shift * 2)?;
    }

    #[test]
    fn mutants_of_several_moved_functions_keep_their_history(
        (origins, destinations, functions) in moved_functions(&ECMASCRIPT),
    ) {
        check_moved_functions(&ECMASCRIPT, &origins, &destinations, &functions)?;
    }

    #[test]
    fn a_block_that_did_not_clearly_move_is_new(
        above in source(), below in source(), block in moving_block(&ECMASCRIPT), right in source(),
        into_a_new_file in any::<bool>(), shift in 0..3usize,
    ) {
        let right = if into_a_new_file { "" } else { &right };
        check_unclear_moves(&ECMASCRIPT, (&above, &below), &block, right, shift * 2)?;
    }

    #[test]
    fn any_two_sets_of_files_keep_the_guarantees((sides, renames) in two_sides(&ECMASCRIPT)) {
        check_any_files(&sides, &renames)?;
    }

    #[test]
    fn mutants_on_unchanged_lines_of_real_files_keep_their_history(
        (path, file) in fixture(), lines in any::<(Index, Index)>(), new_lines in new_lines(),
        keep in flags(),
    ) {
        check_unchanged_lines((&path, &path), &file, lines, &new_lines, &keep)?;
    }

    #[test]
    fn inserted_statements_keep_the_guarantees(
        (path, file) in generated(&ECMASCRIPT), at in any::<Index>(), statement in select(STATEMENTS),
    ) {
        check_inserted_statement(&path, &file, at, statement)?;
    }

    #[test]
    fn real_files_keep_the_guarantees(
        file in fixture(), seed in any::<u64>(), lines in flags(), keep in flags(), at in any::<Index>(),
    ) {
        check_all(file, seed | 1, lines, keep, at)?;
    }
}

// The same for C#. There are no real reports of it in `fixtures/` yet.
proptest! {
    #[test]
    fn csharp_files_keep_the_guarantees(
        file in generated(&CSHARP), seed in any::<u64>(), lines in flags(), keep in flags(),
        at in any::<Index>(),
    ) {
        check_all(file, seed | 1, lines, keep, at)?;
    }

    #[test]
    fn csharp_mutants_without_text_match_in_the_same_source(
        (path, mut file) in generated(&CSHARP), seed in any::<u64>(), keep in flags(),
    ) {
        for mutant in &mut file.mutants {
            mutant.location.end = mutant.location.start;
        }
        check_same_source(&path, &file, seed | 1, &keep)?;
    }

    #[test]
    fn csharp_mutants_on_changed_lines_are_new(
        (path, file) in generated(&CSHARP), new_source in csharp_source(),
    ) {
        check_changed_lines(&path, &file, &new_source)?;
    }

    #[test]
    fn csharp_mutants_on_unchanged_lines_keep_their_history(
        (path, file) in generated(&CSHARP), lines in any::<(Index, Index)>(),
        new_lines in new_lines(), keep in flags(),
    ) {
        check_unchanged_lines((&path, &path), &file, lines, &new_lines, &keep)?;
    }

    #[test]
    fn csharp_mutants_on_unchanged_lines_of_renamed_files_keep_their_history(
        (path, file) in generated(&CSHARP), lines in any::<(Index, Index)>(),
        new_lines in new_lines(), keep in flags(),
    ) {
        check_unchanged_lines((&path, &renamed_path(&path)), &file, lines, &new_lines, &keep)?;
    }

    #[test]
    fn csharp_mutants_of_a_moved_block_keep_their_history(
        above in csharp_source(), below in csharp_source(), block in moving_block(&CSHARP),
        right in csharp_source(), into_a_new_file in any::<bool>(), shift in 0..3usize,
    ) {
        let right = if into_a_new_file { "" } else { &right };
        check_moved(&CSHARP, (&above, &below), &block, right, shift * 2)?;
    }

    #[test]
    fn csharp_mutants_of_several_moved_functions_keep_their_history(
        (origins, destinations, functions) in moved_functions(&CSHARP),
    ) {
        check_moved_functions(&CSHARP, &origins, &destinations, &functions)?;
    }

    #[test]
    fn csharp_a_block_that_did_not_clearly_move_is_new(
        above in csharp_source(), below in csharp_source(), block in moving_block(&CSHARP),
        right in csharp_source(), into_a_new_file in any::<bool>(), shift in 0..3usize,
    ) {
        let right = if into_a_new_file { "" } else { &right };
        check_unclear_moves(&CSHARP, (&above, &below), &block, right, shift * 2)?;
    }

    #[test]
    fn csharp_any_two_sets_of_files_keep_the_guarantees((sides, renames) in two_sides(&CSHARP)) {
        check_any_files(&sides, &renames)?;
    }

    #[test]
    fn csharp_inserted_statements_keep_the_guarantees(
        (path, file) in generated(&CSHARP), at in any::<Index>(),
        statement in select(CSHARP_STATEMENTS),
    ) {
        check_inserted_statement(&path, &file, at, statement)?;
    }

    #[test]
    fn csharp_files_with_renumbered_lines_fail(
        source in csharp_source(), at in any::<Index>(), directive in select(LINE_DIRECTIVES),
        branches in prop::collection::vec(select(BRANCHES), 0..3),
    ) {
        check_line_directive(&source, at, directive, &branches)?;
    }

    #[test]
    fn csharp_checked_operators_change_no_id(
        statements in prop::collection::vec(select(CSHARP_STATEMENTS), 1..4),
        operator in select(CHECKED_OPERATORS),
    ) {
        check_checked_operator(&statements, operator)?;
    }

    #[test]
    fn csharp_conversions_to_other_types_change_no_id(
        statements in prop::collection::vec(select(CSHARP_STATEMENTS), 1..4),
        (old_type, new_type) in {
            let to = || prop::collection::vec(select(TUPLE_ELEMENTS), 2..4);
            (to(), to()).prop_filter("the same type", |(old, new)| old != new)
        },
        gap in select(WORD_GAPS),
    ) {
        check_inserted_conversion(&statements, &old_type, &new_type, gap)?;
    }

    #[test]
    fn csharp_types_with_the_same_methods_change_no_id(
        statements in prop::collection::vec(select(CSHARP_STATEMENTS), 1..4),
        old_type in select(CSHARP_TYPES), new_type in select(CSHARP_TYPES),
    ) {
        check_inserted_type(&statements, old_type, new_type)?;
    }

    #[test]
    fn csharp_fields_with_the_same_lambda_change_no_id(
        statements in prop::collection::vec(select(CSHARP_STATEMENTS), 1..4),
        old_value in prop::collection::vec(select(FIELD_VALUES), 0..4),
        new_value in prop::collection::vec(select(FIELD_VALUES), 0..4),
    ) {
        check_inserted_field(&statements, &old_value, &new_value)?;
    }

    #[test]
    fn csharp_members_with_the_same_lambda_change_no_id(
        statements in prop::collection::vec(select(CSHARP_STATEMENTS), 1..4),
        initializer in select(INITIALIZERS),
        old_value in prop::collection::vec(select(FIELD_VALUES), 0..4),
        new_value in prop::collection::vec(select(FIELD_VALUES), 0..4),
    ) {
        check_inserted_member(&statements, initializer, &old_value, &new_value)?;
    }
}
