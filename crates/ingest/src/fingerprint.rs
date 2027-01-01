//! Stable mutant IDs, computed here and never taken from the engine.
//!
//! A [`Fingerprint`] has two parts:
//!
//! - [`Fingerprint::id`] hashes the file path, the enclosing function, the node type, the
//!   mutation kind (mutator name and replacement), the original text and an occurrence index.
//! - [`Fingerprint::fuzzy_key`] hashes the same, except the path, the enclosing function and the
//!   index, and without the indentation of the lines after the first in the text, the replacement
//!   and the description. It stays the same if the function is renamed or the code moves to another
//!   file, also with another indentation, but identical mutants share it.
//!
//! [`Fingerprint::same_source_key`] is only for two reports of the same source, see
//! [`match_same_source`](crate::matching::match_same_source).
//!
//! To follow mutants across commits, use [`match_files`](crate::matching::match_files), not the
//! `id`. It pairs mutants with the same `fuzzy_key` at the same place of an unchanged line, so it
//! finds a mutant again after its `id` shifted.
//!
//! # Guarantees
//!
//! These hold for every file. `tests/fingerprint_properties.rs` checks each of them on
//! generated files, in JavaScript, TypeScript and C#, and on the real StrykerJS reports in
//! `fixtures/`, and a change that breaks one is a bug:
//!
//! - No two mutants of a file share an `id`.
//! - The order of the report changes no `id`. Only mutants at the same place that match in
//!   every field can trade theirs.
//! - LF and CRLF line endings, in all lines or in some, give the same IDs, if the grammar parses
//!   the file without syntax errors.
//! - The same file gives the same IDs.
//! - A new function between two others, or at the start or the end of the file, changes no
//!   other mutant's `id`, if no other code in the file has its qualified name. Not in C# code
//!   after an `#else` or `#elif`, or if the first branch of an `#if` doesn't parse on its own. See
//!   the known limitations for all of these.
//!
//! # Best effort
//!
//! These hold in the cases the property tests try. How well they hold in real code is for the
//! stability test (task 5 of the roadmap) to measure:
//!
//! - A report with only some of a file's mutants gives them the same IDs as a full report.
//!   Mutants without text are the exception, see below.
//! - Two reports of the same source give each mutant the same
//!   [`same_source_key`](Fingerprint::same_source_key), also if one of them has only some of the
//!   mutants. This includes mutants without text.
//! - Code inserted into a function changes the `id` of a mutant only if it adds or changes a
//!   place before the mutant that counts for its occurrence index, see below.
//!
//! # The occurrence index
//!
//! The occurrence index of `id` tells identical mutants apart. It counts the places in the
//! source before the mutant that have the same text and node type, are in the same function,
//! sit in their node the same way and start and end inside a token the same way, so `x > 0` in
//! `max > 0` and `a + b` in `c + a + b` do not count for a mutant of the expression `x > 0` or
//! `a + b`. How a place sits is hashed too, if it is unusual, so places that do not count for
//! each other cannot share an ID. It counts places in the source, not mutants in the report, so
//! a report that leaves out some mutants, such as one for a few lines of a file, gives the
//! others the same IDs as a full report.
//!
//! Text and function names are hashed with `\r\n` turned into `\n`, and places are compared
//! that way too, so in a file with mixed line endings a block with `\r\n` counts for the same
//! block with `\n`. A mutant without a `replacement` is told apart by its `description`
//! instead.
//!
//! # Known limitations
//!
//! - Inserting a place that counts for a mutant above it shifts its index, and the inserted
//!   one gets the old one's `id`. So history has to follow
//!   [`match_files`](crate::matching::match_files), not the `id`.
//! - Functions with the same qualified name count for each other's occurrence index, such as C#
//!   overloads, a JavaScript getter and its setter, or classes of the same name in two C#
//!   namespaces of a file. So a new one above another can take over its `id`. The same goes for
//!   a new function without a name, which has that of the code around it.
//! - Mutants without text have no places to count. They are numbered by their offset among the
//!   report's mutants without text that match them in every other field, so a partial report
//!   can change their IDs. Their `same_source_key` has the offset instead.
//! - Mutants at the same place that match in every field, which only happens if the engine
//!   gives neither a `replacement` nor a `description`, are told apart by their order in the
//!   report. A partial report that leaves out one of them can give its IDs to another.
//! - The path is part of the IDs, so it must be relative to the repository root (see
//!   [`fingerprint_file`]), and renaming a file changes them. So history has to follow
//!   [`match_files`](crate::matching::match_files) there, too.
//! - The `fuzzy_key` takes mutants for the same whose code only differs in the indentation of the
//!   lines after the first, such as in a template literal, where that changes the value. The same
//!   goes for their `replacement` or `description`. If an engine has two mutants at the same place
//!   that only differ like that, and the file changes, they pair in the order of the reports. So
//!   they trade their histories if a report has them in another order, and if a partial report leaves
//!   out one of them, the other can get its history.
//! - Tree-sitter can recover from a syntax error in another way if the line endings differ. Then
//!   mutants after the error can get another node type or function, and with it other IDs. Engines
//!   rarely have mutants in such a file, since they parse it too.
//! - A C# file with a `#line` directive that renumbers lines has no fingerprints: the report's
//!   locations can't be found in it.
//! - The C# grammar parses the first branch of an `#if` as code, even one that isn't compiled. If
//!   that branch has an unclosed brace or text that isn't C#, mutants after it can get another
//!   function, and with it other IDs. See the docs of `language::csharp`.
//! - The C# grammar doesn't parse the code after an `#else` or `#elif`. A mutant there has the
//!   node type `preproc_else` and no name from a function declared in that code, and all places
//!   with its text in such code of the same function or class count for its occurrence index. So
//!   a new function there can change its `id`. See the docs of `language::csharp`.
//! - Very deeply nested functions or objects take long. Naming each of them searches for its parents
//!   from the root of the file again, so the time grows with the cube of the depth: in JavaScript,
//!   about 3 seconds for the same text in 200 nested callbacks, and about 26 seconds in 400. Only
//!   generated code should be nested that deeply. Long chains of operators are not affected.
//! - The grammars decide the node types and function names, so they are pinned in
//!   `Cargo.toml`.
//!
//! Changing how the IDs are computed changes stored IDs, so it needs a new [`VERSION`].

use std::borrow::Cow;
use std::collections::HashMap;
use std::fmt;

use sha2::{Digest, Sha256};

use crate::locate::{LocateError, MutatedNode, SourceFile};
use crate::report::{FileResult, Mutant};

/// The version of the fingerprint algorithm. It is part of every hash.
pub const VERSION: u32 = 1;

/// The identity of a mutant in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint {
    /// Unique within the file. It identifies the mutant within its function, but code inserted
    /// above the mutant can shift it: see the module docs.
    pub id: MutantId,
    /// Identifies the mutant independently of the path, the name of its function and the
    /// indentation. Not unique: identical mutants share it, in the same function or in different
    /// ones, also of other files.
    pub fuzzy_key: MutantId,
    /// Identifies the mutant among those of the same source, whichever of them a report has.
    /// Unique within the file. It is the `id`, except for a mutant without text, whose `id`
    /// depends on the other mutants of the report. It says nothing about another source.
    pub same_source_key: MutantId,
    /// Where the mutated code is.
    pub(crate) place: Place,
}

/// The lines of some code, counted from 0 and ending at `\n`, and the byte it starts at in the first
/// one. Unlike an offset, it is the same for LF and CRLF.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub(crate) struct Place {
    pub first_line: usize,
    pub last_line: usize,
    pub column: usize,
}

/// A SHA-256 hash, shown as 64 hexadecimal digits.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct MutantId([u8; 32]);

impl MutantId {
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }
}

impl fmt::Display for MutantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.iter().try_for_each(|byte| write!(f, "{byte:02x}"))
    }
}

impl fmt::Debug for MutantId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "MutantId({self})")
    }
}

/// Computes the fingerprint of every mutant of a file.
///
/// `path` is part of every hash, and nothing else tells packages apart, so it must be relative
/// to the root of the repository, with `/` as separator. A report's keys are relative to the
/// directory the engine ran in, so the caller has to convert them first. Otherwise
/// `packages/a/src/index.ts` and `packages/b/src/index.ts` would both be `src/index.ts` and
/// share their mutants' IDs, and running one package from two directories would give every
/// mutant two IDs. The extension of `path` also selects the grammar.
///
/// The result has one entry per mutant, in the order of `file.mutants`.
pub fn fingerprint_file(path: &str, file: &FileResult) -> Result<Vec<Fingerprint>, LocateError> {
    let source = SourceFile::parse(path, &file.source)?;
    let located = file
        .mutants
        .iter()
        .map(|mutant| source.locate(mutant.location))
        .collect::<Result<Vec<_>, _>>()?;

    let keys: Vec<_> = file
        .mutants
        .iter()
        .zip(&located)
        .map(|(mutant, node)| {
            let fuzzy_key = fuzzy_key(mutant, node);
            let strict_key = strict_key(path, mutant, node);
            (fuzzy_key, strict_key)
        })
        .collect();

    // Empty text has no places to count, so mutants without text are numbered by their
    // offset among the report's other mutants without text that share their key.
    let mut empty_offsets: HashMap<&[u8], Vec<usize>> = HashMap::new();
    for (node, (_, strict_key)) in located.iter().zip(&keys) {
        if node.text.is_empty() {
            empty_offsets
                .entry(strict_key)
                .or_default()
                .push(node.range.start);
        }
    }
    for offsets in empty_offsets.values_mut() {
        offsets.sort_unstable();
        offsets.dedup();
    }

    // The index counts places in the source, not mutants in the report, because a report may
    // leave out some mutants. Places are found once per text, with the line endings of the key,
    // so that texts that only differ in them count for each other.
    let mut places: HashMap<Cow<str>, Vec<MutatedNode>> = HashMap::new();
    let mut indices = Vec::with_capacity(located.len());
    for (node, (_, strict_key)) in located.iter().zip(&keys) {
        let index = if node.text.is_empty() {
            empty_offsets[strict_key.as_slice()]
                .partition_point(|&offset| offset < node.range.start)
        } else {
            let same_text = places
                .entry(unix_newlines(node.text))
                .or_insert_with(|| source.occurrences(node.text));
            same_text
                .iter()
                .take_while(|p| p.range.start < node.range.start)
                .filter(|p| {
                    p.node_type == node.node_type
                        && p.function == node.function
                        && placement(p) == placement(node)
                })
                .count()
        };
        indices.push(index);
    }

    // Places of the same key and placement have different indices, so only mutants at the same
    // place that match in every field get the same key, placement and index. They are numbered
    // in the order of the report.
    let mut twins = vec![0; located.len()];
    let mut seen: HashMap<(&[u8], u32, usize), usize> = HashMap::new();
    for (i, node) in located.iter().enumerate() {
        let count = seen
            .entry((&keys[i].1, placement(node), indices[i]))
            .or_insert(0);
        twins[i] = *count;
        *count += 1;
    }

    let line_starts: Vec<usize> = std::iter::once(0)
        .chain(file.source.match_indices('\n').map(|(at, _)| at + 1))
        .collect();
    let line_of = |offset: usize| line_starts.partition_point(|&start| start <= offset) - 1;

    let fingerprints: Vec<Fingerprint> = located
        .iter()
        .zip(&keys)
        .zip(indices.into_iter().zip(twins))
        .map(|((node, (fuzzy_key, strict_key)), (index, twin))| {
            // The placement and the twin are only hashed if one of them is unusual, so they
            // do not change the IDs of the usual mutants. Then both are hashed, so that the
            // counts cannot be read in two ways.
            let placement = placement(node);
            let mut counts = vec![index as u32];
            if placement != 0 || twin != 0 {
                counts.extend([placement, twin as u32]);
            }
            let id = hash("strict", strict_key, &counts);
            let same_source_key = if node.text.is_empty() {
                // Without the `\r` of line endings, so that LF and CRLF give the same key.
                let offset = unix_newlines(&file.source[..node.range.start]).len();
                hash("place", strict_key, &[offset as u32, twin as u32])
            } else {
                id
            };
            let first_line = line_of(node.range.start);
            Fingerprint {
                id,
                fuzzy_key: hash("fuzzy", fuzzy_key, &[]),
                same_source_key,
                place: Place {
                    first_line,
                    last_line: line_of(node.range.end),
                    column: node.range.start - line_starts[first_line],
                },
            }
        })
        .collect();
    debug_assert!(
        all_different(&fingerprints),
        "two mutants of {path} share an id"
    );
    Ok(fingerprints)
}

/// Whether no two of `fingerprints` share an `id`. That holds by construction: two mutants with
/// the same key, placement and index get different twin numbers, and the key's fields are
/// length-prefixed, so different fields never hash the same bytes.
fn all_different(fingerprints: &[Fingerprint]) -> bool {
    let mut ids: Vec<MutantId> = fingerprints.iter().map(|f| f.id).collect();
    ids.sort_unstable();
    ids.windows(2).all(|pair| pair[0] != pair[1])
}

/// How a place sits in the syntax tree, as bits: 1 if no node spans exactly the mutated code,
/// 2 if it starts or ends inside a token. Usual places are 0. A place only counts for a mutant
/// if it sits the same way: `a + b` in `c + a + b` is no node, and `x > 0` in `max > 0` splits
/// a token, so they do not count for a mutant of the expression `a + b` or `x > 0`.
fn placement(node: &MutatedNode) -> u32 {
    u32::from(node.node_range != node.range) | (u32::from(node.splits_token) << 1)
}

/// Everything that identifies a mutant wherever it is: not its path or function, and not the
/// indentation of the lines after the first one.
fn fuzzy_key(mutant: &Mutant, node: &MutatedNode) -> Vec<u8> {
    let mut key = Vec::new();
    push_text(&mut key, Some(&node.node_type));
    push_mutation(&mut key, mutant, node.text, without_indentation);
    key
}

/// Everything that identifies a mutant among those of its file and of other files.
fn strict_key(path: &str, mutant: &Mutant, node: &MutatedNode) -> Vec<u8> {
    let mut key = Vec::new();
    push_text(
        &mut key,
        node.function.as_deref().map(unix_newlines).as_deref(),
    );
    push_text(&mut key, Some(path));
    push_text(&mut key, Some(&node.node_type));
    push_mutation(&mut key, mutant, node.text, unix_newlines);
    key
}

/// Appends what the mutant does to `text`, each text as `normalized` turns it.
fn push_mutation(
    key: &mut Vec<u8>,
    mutant: &Mutant,
    text: &str,
    normalized: fn(&str) -> Cow<'_, str>,
) {
    push_text(key, Some(&mutant.mutator_name));
    push_text(
        key,
        mutant.replacement.as_deref().map(normalized).as_deref(),
    );
    if mutant.replacement.is_none() {
        // The description is the next best thing to tell mutants at the same place apart.
        push_text(
            key,
            mutant.description.as_deref().map(normalized).as_deref(),
        );
    }
    push_text(key, Some(&normalized(text)));
}

/// `text` with `\n` as its line endings, and without the spaces and tabs at the start of the lines
/// after the first one.
fn without_indentation(text: &str) -> Cow<'_, str> {
    let text = unix_newlines(text);
    if !text.contains('\n') {
        return text;
    }
    let lines: Vec<&str> = text
        .split('\n')
        .enumerate()
        .map(|(i, line)| match i {
            0 => line,
            _ => line.trim_start_matches([' ', '\t']),
        })
        .collect();
    Cow::Owned(lines.join("\n"))
}

/// `text` with `\r\n` turned into `\n`, as Git does when it checks out with other line endings.
fn unix_newlines(text: &str) -> Cow<'_, str> {
    if text.contains("\r\n") {
        Cow::Owned(text.replace("\r\n", "\n"))
    } else {
        Cow::Borrowed(text)
    }
}

/// Appends `text` so that no two sequences of fields give the same bytes. Text that is missing
/// differs from empty text.
fn push_text(key: &mut Vec<u8>, text: Option<&str>) {
    match text {
        None => key.push(0),
        Some(text) => {
            key.push(1);
            key.extend_from_slice(&(text.len() as u64).to_le_bytes());
            key.extend_from_slice(text.as_bytes());
        }
    }
}

/// `kind` keeps the kinds of hashes apart, even if their keys were the same.
fn hash(kind: &str, key: &[u8], counts: &[u32]) -> MutantId {
    let mut hasher = Sha256::new();
    hasher.update(format!("mutrends/fingerprint/v{VERSION}/{kind}\n"));
    hasher.update(key);
    for count in counts {
        hasher.update(count.to_le_bytes());
    }
    MutantId(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;
    use std::num::NonZeroU32;

    use serde_json::json;

    use super::*;
    use crate::report::Report;

    /// A file with one `ConditionalExpression` mutant per `(text, replacement)`, each at the
    /// first place its text is found after the previous mutant's.
    fn file(source: &str, mutants: &[(&str, &str)]) -> FileResult {
        let mut from = 0;
        let mutants: Vec<_> = mutants
            .iter()
            .enumerate()
            .map(|(i, (text, replacement))| {
                let start = from + source[from..].find(text).unwrap();
                from = start + text.len();
                let position = |offset: usize| {
                    let line = source[..offset].matches('\n').count() + 1;
                    let column = offset - source[..offset].rfind('\n').map_or(0, |n| n + 1) + 1;
                    json!({ "line": line, "column": column })
                };
                json!({
                    "id": format!("engine-{i}"),
                    "mutatorName": "ConditionalExpression",
                    "replacement": replacement,
                    "location": { "start": position(start), "end": position(start + text.len()) },
                    "status": "Survived",
                })
            })
            .collect();
        let report = json!({
            "schemaVersion": "2",
            "files": { "a.js": { "language": "javascript", "source": source, "mutants": mutants } },
        });
        let report = Report::from_json(report.to_string().as_bytes()).unwrap();
        report.files["a.js"].clone()
    }

    fn fingerprints(path: &str, source: &str, mutants: &[(&str, &str)]) -> Vec<Fingerprint> {
        fingerprint_file(path, &file(source, mutants)).unwrap()
    }

    const SOURCE: &str = "function f(v) {\n  if (v > 0) { a(); }\n  if (v > 0) { b(); }\n}\n\
                          function g(v) {\n  if (v > 0) { c(); }\n}\n";
    const MUTANTS: [(&str, &str); 3] = [("v > 0", "true"), ("v > 0", "true"), ("v > 0", "true")];

    #[test]
    fn is_deterministic() {
        let first = fingerprints("a.js", SOURCE, &MUTANTS);
        let second = fingerprints("a.js", SOURCE, &MUTANTS);

        assert_eq!(first, second);
    }

    #[test]
    fn ids_do_not_change_unnoticed() {
        let id = fingerprints("a.js", "x > 0;", &[("x > 0", "true")])[0].id;

        // Computed independently of this crate. If this fails, every stored ID is stale: raise `VERSION` on purpose.
        assert_eq!(
            id.to_string(),
            "eded21279c17998589779673ea67f4cdd7adcd5b9e071b48d404fdb8880e75ad"
        );
    }

    /// Code that each grammar parses in its own way: the node types, the function names and the
    /// tree around them all go into the IDs.
    const GRAMMAR_CASES: &[(&str, &str, &str, &str, Option<&str>)] = &[
        // (path, source, mutated text, node type, function)
        (
            "a.js",
            "function f(v) { if (v > 0) a(); }",
            "v > 0",
            "binary_expression",
            Some("f"),
        ),
        (
            "a.js",
            "const o = { m() { return !x; } };",
            "!x",
            "unary_expression",
            Some("o.m"),
        ),
        (
            "a.js",
            "module.exports\n  .f = function () { a?.b(); };",
            "a?.b",
            "member_expression",
            Some("module.exports.f"),
        ),
        (
            "a.js",
            "const B = memo(() => `x${y}`);",
            "`x${y}`",
            "template_string",
            Some("B"),
        ),
        ("a.js", "x > 0;", "x > 0", "binary_expression", None),
        (
            "a.mjs",
            "export default class { m() { a(); } }",
            "{ a(); }",
            "statement_block",
            Some("m"),
        ),
        (
            "a.ts",
            "class Cart { total = 0; add(i: Item): number { return this.total + i.price; } }",
            "this.total + i.price",
            "binary_expression",
            Some("Cart.add"),
        ),
        (
            "a.ts",
            "class Cart { total = 0 > 1; }",
            "0 > 1",
            "binary_expression",
            Some("Cart"),
        ),
        (
            "a.ts",
            "const f = (x: unknown) => (x as number) > 0;",
            "(x as number) > 0",
            "binary_expression",
            Some("f"),
        ),
        (
            "a.ts",
            "const y = <number>x > 0;",
            "<number>x > 0",
            "binary_expression",
            None,
        ),
        ("a.ts", "enum E { A = 'a' }", "'a'", "string", None),
        (
            "a.ts",
            "function f<T>(x: T[]): boolean { return x.length === 0; }",
            "x.length === 0",
            "binary_expression",
            Some("f"),
        ),
        (
            "a.tsx",
            "const C = () => <div>{a && b}</div>;",
            "a && b",
            "binary_expression",
            Some("C"),
        ),
        (
            "a.tsx",
            "function C() { return <a href=\"x\" />; }",
            "\"x\"",
            "string",
            Some("C"),
        ),
        (
            "A.cs",
            "namespace N;\npublic class Cart { public int Add(int i) => i > 0 ? i : 0; }",
            "i > 0",
            "binary_expression",
            Some("Cart.Add"),
        ),
        (
            "A.cs",
            "class C { void I.M() { if (!ok) { Run(\"a\"); } } }",
            "{ Run(\"a\"); }",
            "block",
            Some("C.I.M"),
        ),
        (
            "A.cs",
            "class C { static Lazy<bool> a = new(() => x > 0); }",
            "x > 0",
            "binary_expression",
            Some("C.a"),
        ),
        (
            "A.cs",
            "record R { bool this[int i] { get { return i == 0; } } }",
            "i == 0",
            "binary_expression",
            Some("R.this[]"),
        ),
        (
            "A.cs",
            "var s = $\"a{b}\";",
            "$\"a{b}\"",
            "interpolated_string_expression",
            None,
        ),
    ];

    #[test]
    fn the_grammars_give_the_same_ids() {
        let ids: Vec<String> = GRAMMAR_CASES
            .iter()
            .map(|&(path, source, text, node_type, function)| {
                let file = file(source, &[(text, "x")]);
                let node = SourceFile::parse(path, &file.source)
                    .unwrap()
                    .locate(file.mutants[0].location)
                    .unwrap();
                assert_eq!(node.node_type, node_type, "{path}: {source}");
                assert_eq!(node.function.as_deref(), function, "{path}: {source}");
                fingerprint_file(path, &file).unwrap()[0].id.to_string()[..16].to_owned()
            })
            .collect();

        // If this fails but the node types and functions above did not, the shape of a tree
        // changed. Either way every stored ID is stale: raise `VERSION` on purpose.
        assert_eq!(
            ids,
            [
                "a5795a72975c7bcf",
                "352b1aae56fe01f5",
                "6c59327d5b91bb10",
                "f3b68b5979682e29",
                "00949f2d44771d73",
                "f3c3f01b7fe808e1",
                "19cf11efd4bb045b",
                "13da2f27ed8078a6",
                "bfb4c48b4a7ac327",
                "7a4ec09604de33d5",
                "eda4cb91bb02f7cc",
                "bf220cbdb627b692",
                "77a3bea03ad0590a",
                "e04d52e251edc728",
                "05a7ec5560896322",
                "21040b2d9f5abc7c",
                "0f3ea6e26a74ba5d",
                "2fcc4d4ae9b18165",
                "4304ad6c3cba0d7f",
            ]
        );
    }

    #[test]
    fn identical_mutants_get_different_ids() {
        let fingerprints = fingerprints("a.js", SOURCE, &MUTANTS);

        let ids: HashSet<_> = fingerprints.iter().map(|f| f.id).collect();
        let fuzzy_keys: HashSet<_> = fingerprints.iter().map(|f| f.fuzzy_key).collect();

        assert_eq!(ids.len(), 3);
        // The fuzzy key has no index, so identical mutants share it.
        assert_eq!(fuzzy_keys.len(), 1);
    }

    #[test]
    fn the_order_of_the_report_does_not_matter() {
        let forward = fingerprints("a.js", SOURCE, &MUTANTS);
        let mut shuffled = file(SOURCE, &MUTANTS);
        shuffled.mutants.reverse();

        let mut backward = fingerprint_file("a.js", &shuffled).unwrap();
        backward.reverse();

        assert_eq!(forward, backward);
    }

    #[test]
    fn a_report_with_some_of_the_mutants_gives_the_same_ids() {
        let full = fingerprints("a.js", SOURCE, &MUTANTS);

        // Every subset, such as a run for the lines of one function only.
        for left_out in 0..3 {
            let mut partial = file(SOURCE, &MUTANTS);
            partial.mutants.remove(left_out);

            let ids = fingerprint_file("a.js", &partial).unwrap();

            let mut expected = full.clone();
            expected.remove(left_out);
            assert_eq!(ids, expected, "without mutant {left_out}");
        }
        let mut only_last = file(SOURCE, &MUTANTS);
        only_last.mutants.drain(..2);
        assert_eq!(fingerprint_file("a.js", &only_last).unwrap(), full[2..]);
    }

    #[test]
    fn places_without_a_mutant_still_count() {
        // The second `v > 0` has a mutant, but the first is only part of the source.
        let source = "function f(v) { a(v > 0); b(v > 0); }";
        let full = fingerprints("a.js", source, &[("v > 0", "true"), ("v > 0", "true")]);
        let mut second = file(source, &[("v > 0", "true"), ("v > 0", "true")]);
        second.mutants.remove(0);

        let alone = fingerprint_file("a.js", &second).unwrap();

        assert_eq!(alone[0], full[1]);
        assert_ne!(alone[0].id, full[0].id);
    }

    /// The fingerprint of a mutant at the last place of its text in a source on one line.
    fn at_last(source: &str, (text, replacement): (&str, &str)) -> Fingerprint {
        let mut file = file(source, &[(text, replacement)]);
        let column = |offset: usize| NonZeroU32::new(u32::try_from(offset + 1).unwrap()).unwrap();
        let start = source.rfind(text).unwrap();
        let location = &mut file.mutants[0].location;
        location.start.column = column(start);
        location.end.column = column(start + text.len());
        fingerprint_file("a.js", &file).unwrap()[0]
    }

    #[test]
    fn text_inside_a_larger_node_does_not_shift_the_id() {
        let mutant = ("x > 0", "true");
        let alone = at_last("function f() { if (x > 0) b(); }", mutant);

        for above in [
            // Part of an identifier.
            "if (max > 0) a();",
            // Spans whole tokens, but is no node: this is `(c + x) > 0`.
            "if (c + x > 0) a();",
            // A string and a comment.
            "a('x > 0', '(x > 0)'); /* x > 0 */",
        ] {
            let source = format!("function f() {{ {above} if (x > 0) b(); }}");

            assert_eq!(at_last(&source, mutant).id, alone.id, "{above}");
        }

        // `c + a + b` is `(c + a) + b`.
        let mutant = ("a + b", "a - b");
        let alone = at_last("function f() { g(a + b); }", mutant);
        let after = at_last("function f() { h(c + a + b); g(a + b); }", mutant);
        assert_eq!(after.id, alone.id);
        // An identical node above still counts.
        let shifted = at_last("function f() { h(a + b); g(a + b); }", mutant);
        assert_ne!(shifted.id, alone.id);
    }

    #[test]
    fn mutants_whose_places_do_not_count_for_each_other_get_different_ids() {
        for (source, mutant) in [
            // The first `a + b` is no node, the second is: both get index 0.
            (
                "function f() { g(c + a + b); h(a + b); }",
                ("a + b", "a - b"),
            ),
            // The first `x > 0` starts inside the token `max`.
            (
                "function f() { if (max > 0) a(); if (x > 0) b(); }",
                ("x > 0", "true"),
            ),
        ] {
            let both = file(source, &[mutant, mutant]);

            let ids = fingerprint_file("a.js", &both).unwrap();

            assert_ne!(ids[0].id, ids[1].id, "{source}");
            let mut reversed = both.clone();
            reversed.mutants.reverse();
            let mut backward = fingerprint_file("a.js", &reversed).unwrap();
            backward.reverse();
            assert_eq!(ids, backward, "{source}");
        }
    }

    #[test]
    fn mutants_whose_places_do_not_count_for_each_other_keep_their_ids_in_partial_reports() {
        for (source, mutant) in [
            (
                "function f() { g(c + a + b); h(a + b); }",
                ("a + b", "a - b"),
            ),
            (
                "function f() { if (max > 0) a(); if (x > 0) b(); }",
                ("x > 0", "true"),
            ),
        ] {
            let full = fingerprint_file("a.js", &file(source, &[mutant, mutant])).unwrap();

            for left_out in 0..2 {
                let mut partial = file(source, &[mutant, mutant]);
                partial.mutants.remove(left_out);

                let ids = fingerprint_file("a.js", &partial).unwrap();

                assert_eq!(ids[0], full[1 - left_out], "{source} without {left_out}");
            }
        }
    }

    #[test]
    fn mutants_without_text_get_different_ids() {
        let mut empty = file(
            "function f() { a(); b(); }",
            &[("a()", "x()"), ("b()", "x()")],
        );
        for mutant in &mut empty.mutants {
            mutant.location.end = mutant.location.start;
        }

        let ids = fingerprint_file("a.js", &empty).unwrap();
        empty.mutants.reverse();
        let mut reversed = fingerprint_file("a.js", &empty).unwrap();
        reversed.reverse();

        assert_ne!(ids[0].id, ids[1].id);
        assert_eq!(ids, reversed);
    }

    #[test]
    fn mutants_that_match_in_every_field_get_different_ids() {
        let mut twins = file("x > 0;", &[("x > 0", "true")]);
        twins.mutants[0].replacement = None;
        twins.mutants.push(twins.mutants[0].clone());

        let ids = fingerprint_file("a.js", &twins).unwrap();

        assert_ne!(ids[0].id, ids[1].id);
        assert_eq!(ids[0].fuzzy_key, ids[1].fuzzy_key);
    }

    #[test]
    fn a_missing_replacement_is_replaced_by_the_description() {
        let mut base = file("x > 0;", &[("x > 0", "true")]);
        base.mutants[0].replacement = None;
        let described = |description: &str| {
            let mut mutant = base.mutants[0].clone();
            mutant.description = Some(description.to_owned());
            mutant
        };
        let (a, b) = (described("A"), described("B"));
        let mut forward = base.clone();
        forward.mutants = vec![a.clone(), b.clone()];
        let mut backward = base.clone();
        backward.mutants = vec![b, a];

        let forward = fingerprint_file("a.js", &forward).unwrap();
        let backward = fingerprint_file("a.js", &backward).unwrap();

        assert_ne!(forward[0], forward[1]);
        assert_eq!(forward[0], backward[1]);
        assert_eq!(forward[1], backward[0]);
    }

    #[test]
    fn a_replacement_wins_over_the_description() {
        let base = file("x > 0;", &[("x > 0", "true")]);
        let mut described = base.clone();
        described.mutants[0].description = Some("Replaced with true".to_owned());

        assert_eq!(
            fingerprint_file("a.js", &base).unwrap(),
            fingerprint_file("a.js", &described).unwrap()
        );
    }

    #[test]
    fn line_endings_do_not_matter() {
        // The text and the replacement both span lines.
        let lf = fingerprints(
            "a.js",
            "function f(v) {\n  return v;\n}\n",
            &[("{\n  return v;\n}", "{\n}")],
        );
        let crlf = fingerprints(
            "a.js",
            "function f(v) {\r\n  return v;\r\n}\r\n",
            &[("{\r\n  return v;\r\n}", "{\r\n}")],
        );

        assert_eq!(lf, crlf);
        // The name of the function spans lines.
        let mutant = [("x > 0", "true")];
        let lf = fingerprints("a.js", "module.exports\n  .B = memo(() => x > 0);", &mutant);
        let crlf = fingerprints(
            "a.js",
            "module.exports\r\n  .B = memo(() => x > 0);",
            &mutant,
        );
        let one_line = fingerprints("a.js", "module.exports.B = memo(() => x > 0);", &mutant);
        assert_eq!(lf[0].id, crlf[0].id);
        assert_eq!(lf[0].id, one_line[0].id);
        let mut description = file("x > 0;", &[("x > 0", "true")]);
        description.mutants[0].replacement = None;
        let plain = {
            description.mutants[0].description = Some("a\nb".to_owned());
            fingerprint_file("a.js", &description).unwrap()
        };
        description.mutants[0].description = Some("a\r\nb".to_owned());
        assert_eq!(plain, fingerprint_file("a.js", &description).unwrap());
    }

    #[test]
    fn places_with_other_line_endings_count_in_a_file_with_mixed_ones() {
        let source = "function f() { if (a) {\n b();\n } if (a) {\r\n b();\r\n } }";
        let mutants = [("{\n b();\n }", "{}"), ("{\r\n b();\r\n }", "{}")];
        let full = fingerprints("a.js", source, &mutants);
        assert_ne!(full[0].id, full[1].id);

        // Only the second block, and both in reverse order.
        let mut second = file(source, &mutants);
        second.mutants.remove(0);
        assert_eq!(fingerprint_file("a.js", &second).unwrap(), full[1..]);
        let mut reversed = file(source, &mutants);
        reversed.mutants.reverse();
        let mut backward = fingerprint_file("a.js", &reversed).unwrap();
        backward.reverse();
        assert_eq!(backward, full);

        // The same blocks, all with LF or all with CRLF.
        for same in [
            source.replace("\r\n", "\n"),
            source.replace('\n', "\r\n").replace("\r\r", "\r"),
        ] {
            let newline = if same.contains('\r') { "\r\n" } else { "\n" };
            let text = format!("{{{newline} b();{newline} }}");
            let ids = fingerprints("a.js", &same, &[(&text, "{}"), (&text, "{}")]);
            assert_eq!(
                ids.iter().map(|f| f.id).collect::<Vec<_>>(),
                [full[0].id, full[1].id]
            );
        }
    }

    #[test]
    fn only_a_carriage_return_before_a_line_feed_is_a_line_ending() {
        assert_eq!(unix_newlines("a\r\nb\r\n"), "a\nb\n");
        assert_eq!(unix_newlines("a\rb\n\r"), "a\rb\n\r");
    }

    #[test]
    fn the_engine_ids_do_not_matter() {
        let mut other = file(SOURCE, &MUTANTS);
        for (i, mutant) in other.mutants.iter_mut().enumerate() {
            mutant.id = format!("other-{}", 10 - i);
        }

        assert_eq!(
            fingerprint_file("a.js", &other).unwrap(),
            fingerprints("a.js", SOURCE, &MUTANTS)
        );
    }

    #[test]
    fn inserting_lines_and_moving_functions_keeps_the_ids() {
        let before = fingerprints("a.js", SOURCE, &MUTANTS);
        // `g` moves to the top, and lines come before everything.
        let (f, g) = SOURCE.split_once("function g").unwrap();
        let moved = format!("// new\n\nfunction g{}\n{f}", g.trim_end());

        let after = fingerprints("a.js", &moved, &[MUTANTS[0], MUTANTS[0], MUTANTS[0]]);

        // The mutants are now in the order g, f, f.
        assert_eq!(after[0].id, before[2].id);
        assert_eq!(after[1].id, before[0].id);
        assert_eq!(after[2].id, before[1].id);
    }

    #[test]
    fn renaming_the_function_keeps_only_the_fuzzy_key() {
        let before = fingerprints("a.js", SOURCE, &MUTANTS);
        let renamed = SOURCE.replace("function f(", "function h(");

        let after = fingerprints("a.js", &renamed, &MUTANTS);

        // `h` and `g` are the same two functions as before, in the same order.
        assert_eq!(after[0].fuzzy_key, before[0].fuzzy_key);
        assert_eq!(after[1].fuzzy_key, before[1].fuzzy_key);
        assert_eq!(after[2].fuzzy_key, before[2].fuzzy_key);
        assert_ne!(after[0].id, before[0].id);
        assert_ne!(after[1].id, before[1].id);
        // `g` was not renamed.
        assert_eq!(after[2].id, before[2].id);
    }

    #[test]
    fn renaming_to_the_name_of_another_function_still_gives_unique_ids() {
        let renamed = SOURCE.replace("function f(", "function g(");

        let after = fingerprints("a.js", &renamed, &MUTANTS);

        let ids: HashSet<_> = after.iter().map(|f| f.id).collect();
        assert_eq!(ids.len(), 3);
    }

    #[test]
    fn every_field_counts() {
        let source = "function f(v) { return [v > 0, v > 1]; }";
        let base = fingerprints("a.js", source, &[("v > 0", "true")])[0];

        for (label, other, fuzzy_changes) in [
            (
                "path",
                fingerprints("b.js", source, &[("v > 0", "true")]),
                false,
            ),
            (
                "replacement",
                fingerprints("a.js", source, &[("v > 0", "false")]),
                true,
            ),
            (
                "text",
                fingerprints("a.js", source, &[("v > 1", "true")]),
                true,
            ),
            (
                "function",
                fingerprints(
                    "a.js",
                    &source.replace("f(v)", "g(v)"),
                    &[("v > 0", "true")],
                ),
                false,
            ),
        ] {
            assert_ne!(other[0].id, base.id, "{label}");
            assert_eq!(
                other[0].fuzzy_key != base.fuzzy_key,
                fuzzy_changes,
                "{label}"
            );
        }
    }

    #[test]
    fn the_mutator_name_and_a_missing_replacement_count() {
        let source = "function f(v) { return v > 0; }";
        let base = file(source, &[("v > 0", "true")]);
        let mut renamed = base.clone();
        renamed.mutants[0].mutator_name = "EqualityOperator".to_owned();
        let mut without = base.clone();
        without.mutants[0].replacement = None;
        let mut empty = base.clone();
        empty.mutants[0].replacement = Some(String::new());

        let all: Vec<_> = [&base, &renamed, &without, &empty]
            .iter()
            .map(|file| fingerprint_file("a.js", file).unwrap()[0])
            .collect();

        let ids: HashSet<_> = all.iter().map(|f| f.id).collect();
        let fuzzy_keys: HashSet<_> = all.iter().map(|f| f.fuzzy_key).collect();
        assert_eq!((ids.len(), fuzzy_keys.len()), (4, 4));
    }

    #[test]
    fn only_the_fuzzy_key_ignores_indentation() {
        // A block, and a replacement and a description that span lines.
        let block = |indentation: &str| {
            let source = format!("function f(v) {{\n{indentation}a();\n{indentation}}}\n");
            let text = format!("{{\n{indentation}a();\n{indentation}}}");
            let replaced = format!("{{\n{indentation}}}");
            let replacing = fingerprints("a.js", &source, &[(&text, &replaced)])[0];
            let mut described = file(&source, &[(&text, "")]);
            described.mutants[0].replacement = None;
            described.mutants[0].description = Some(replaced.clone());
            [replacing, fingerprint_file("a.js", &described).unwrap()[0]]
        };

        for (two, four) in block("  ").into_iter().zip(block("    ")) {
            assert_eq!(two.fuzzy_key, four.fuzzy_key);
            assert_ne!(two.id, four.id);
        }
        // The first line has no indentation of its own, so spaces there are code.
        let spaced = fingerprints("a.js", "f( 1);", &[(" 1", "x")])[0];
        let unspaced = fingerprints("a.js", "f( 1);", &[("1", "x")])[0];
        assert_ne!(spaced.fuzzy_key, unspaced.fuzzy_key);
    }

    #[test]
    fn the_node_type_counts() {
        // The same text, once as a variable and once as a shorthand property.
        let variable = fingerprints("a.js", "f(a);", &[("a", "x")])[0];
        let property = fingerprints("a.js", "f({ a });", &[("a", "x")])[0];

        assert_ne!(variable.id, property.id);
        assert_ne!(variable.fuzzy_key, property.fuzzy_key);
    }

    #[test]
    fn the_ids_of_both_kinds_differ() {
        let fingerprint = fingerprints("a.js", "x > 0;", &[("x > 0", "true")])[0];

        assert_ne!(fingerprint.id, fingerprint.fuzzy_key);
    }

    #[test]
    fn fields_cannot_run_into_each_other() {
        let mut left = Vec::new();
        push_text(&mut left, Some("ab"));
        push_text(&mut left, Some("c"));
        let mut right = Vec::new();
        push_text(&mut right, Some("a"));
        push_text(&mut right, Some("bc"));

        assert_ne!(left, right);
    }

    #[test]
    fn no_function_differs_from_an_empty_name() {
        let mut none = Vec::new();
        push_text(&mut none, None);
        let mut empty = Vec::new();
        push_text(&mut empty, Some(""));

        assert_ne!(none, empty);
    }

    #[test]
    fn passes_on_errors() {
        let file = file("x > 0;", &[("x > 0", "true")]);

        assert!(matches!(
            fingerprint_file("a.vue", &file),
            Err(LocateError::UnsupportedFileType(_))
        ));
        let mut outside = file;
        outside.source = String::new();
        assert!(matches!(
            fingerprint_file("a.js", &outside),
            Err(LocateError::OutOfBounds(_))
        ));
    }

    #[test]
    fn displays_the_hash_as_hex() {
        let id = MutantId([0xab; 32]);

        assert_eq!(id.to_string(), "ab".repeat(32));
        assert_eq!(format!("{id:?}"), format!("MutantId({})", "ab".repeat(32)));
    }
}
