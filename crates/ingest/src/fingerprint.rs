//! Stable mutant IDs, computed here and never taken from the engine.
//!
//! A [`Fingerprint`] has two IDs:
//!
//! - [`Fingerprint::id`] hashes the file path, the enclosing function, the node type, the
//!   mutation kind (mutator name and replacement), the original text and an occurrence index.
//! - [`Fingerprint::fuzzy_id`] hashes the same, except the enclosing function. It still finds a
//!   mutant after its function was renamed.
//!
//! To follow mutants across commits, match by `id` first. Match the mutants that are left by
//! `fuzzy_id`. Both are unique within a file.
//!
//! The occurrence index tells identical mutants apart. It counts, in source order, the mutants
//! with the same fields: within the function for `id`, within the file for `fuzzy_id`. The
//! fuzzy one must count across functions, because after a rename nothing says which function
//! is which. The index is the weak spot: inserting an identical mutant above another one
//! shifts it.
//!
//! The IDs depend on nothing but the report's source and the mutants' locations, so the same
//! mutant gets the same ID whatever else changed in the file: lines inserted above it, other
//! functions moved around, the engine's own IDs and the order of the report. Changing anything
//! here changes every ID, so it needs a new [`VERSION`].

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
    /// Identifies the mutant within its function.
    pub id: MutantId,
    /// Identifies the mutant independently of the name of its function.
    pub fuzzy_id: MutantId,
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
/// `path` is the file's key in the report. The result has one entry per mutant, in the order of
/// `file.mutants`.
pub fn fingerprint_file(path: &str, file: &FileResult) -> Result<Vec<Fingerprint>, LocateError> {
    let source = SourceFile::parse(path, &file.source)?;
    let located = file
        .mutants
        .iter()
        .map(|mutant| source.locate(mutant.location))
        .collect::<Result<Vec<_>, _>>()?;

    // Count in source order, not in the order of the report. The sort is stable, so mutants
    // at the same place keep their order, and they only share a place if they differ otherwise.
    let mut order: Vec<usize> = (0..located.len()).collect();
    order.sort_by_key(|&i| (located[i].range.start, located[i].range.end));

    let mut fingerprints = vec![None; located.len()];
    let mut strict_counts = HashMap::new();
    let mut fuzzy_counts = HashMap::new();
    for i in order {
        let (mutant, node) = (&file.mutants[i], &located[i]);
        let fuzzy_key = fuzzy_key(path, mutant, node);
        let strict_key = strict_key(node, &fuzzy_key);
        fingerprints[i] = Some(Fingerprint {
            id: hash(
                "strict",
                &strict_key,
                next_index(&mut strict_counts, strict_key.clone()),
            ),
            fuzzy_id: hash(
                "fuzzy",
                &fuzzy_key,
                next_index(&mut fuzzy_counts, fuzzy_key.clone()),
            ),
        });
    }
    Ok(fingerprints.into_iter().flatten().collect())
}

/// The number of times `key` was seen before.
fn next_index(counts: &mut HashMap<Vec<u8>, u32>, key: Vec<u8>) -> u32 {
    let count = counts.entry(key).or_insert(0);
    *count += 1;
    *count - 1
}

/// Everything that identifies a mutant but its function.
fn fuzzy_key(path: &str, mutant: &Mutant, node: &MutatedNode) -> Vec<u8> {
    let mut key = Vec::new();
    push_text(&mut key, Some(path));
    push_text(&mut key, Some(&node.node_type));
    push_text(&mut key, Some(&mutant.mutator_name));
    push_text(&mut key, mutant.replacement.as_deref());
    push_text(&mut key, Some(node.text));
    key
}

fn strict_key(node: &MutatedNode, fuzzy_key: &[u8]) -> Vec<u8> {
    let mut key = Vec::new();
    push_text(&mut key, node.function.as_deref());
    key.extend_from_slice(fuzzy_key);
    key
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

/// `kind` keeps the two kinds of IDs apart, even if their fields were the same.
fn hash(kind: &str, key: &[u8], index: u32) -> MutantId {
    let mut hasher = Sha256::new();
    hasher.update(format!("mutrends/fingerprint/v{VERSION}/{kind}\n"));
    hasher.update(key);
    hasher.update(index.to_le_bytes());
    MutantId(hasher.finalize().into())
}

#[cfg(test)]
mod tests {
    use std::collections::HashSet;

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

    #[test]
    fn identical_mutants_get_different_ids() {
        let fingerprints = fingerprints("a.js", SOURCE, &MUTANTS);

        let ids: HashSet<_> = fingerprints.iter().map(|f| f.id).collect();
        let fuzzy_ids: HashSet<_> = fingerprints.iter().map(|f| f.fuzzy_id).collect();

        assert_eq!(ids.len(), 3);
        assert_eq!(fuzzy_ids.len(), 3);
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
    fn renaming_the_function_keeps_only_the_fuzzy_id() {
        let before = fingerprints("a.js", SOURCE, &MUTANTS);
        let renamed = SOURCE.replace("function f(", "function h(");

        let after = fingerprints("a.js", &renamed, &MUTANTS);

        // `h` and `g` are the same two functions as before, in the same order.
        assert_eq!(after[0].fuzzy_id, before[0].fuzzy_id);
        assert_eq!(after[1].fuzzy_id, before[1].fuzzy_id);
        assert_eq!(after[2].fuzzy_id, before[2].fuzzy_id);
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
        let fuzzy_ids: HashSet<_> = after.iter().map(|f| f.fuzzy_id).collect();
        assert_eq!((ids.len(), fuzzy_ids.len()), (3, 3));
    }

    #[test]
    fn every_field_counts() {
        let source = "function f(v) { return [v > 0, v > 1]; }";
        let base = fingerprints("a.js", source, &[("v > 0", "true")])[0];

        for (label, other, fuzzy_changes) in [
            (
                "path",
                fingerprints("b.js", source, &[("v > 0", "true")]),
                true,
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
            assert_eq!(other[0].fuzzy_id != base.fuzzy_id, fuzzy_changes, "{label}");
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
        let fuzzy_ids: HashSet<_> = all.iter().map(|f| f.fuzzy_id).collect();
        assert_eq!((ids.len(), fuzzy_ids.len()), (4, 4));
    }

    #[test]
    fn the_node_type_counts() {
        // The same text, once as a variable and once as a shorthand property.
        let variable = fingerprints("a.js", "f(a);", &[("a", "x")])[0];
        let property = fingerprints("a.js", "f({ a });", &[("a", "x")])[0];

        assert_ne!(variable.id, property.id);
        assert_ne!(variable.fuzzy_id, property.fuzzy_id);
    }

    #[test]
    fn the_ids_of_both_kinds_differ() {
        let fingerprint = fingerprints("a.js", "x > 0;", &[("x > 0", "true")])[0];

        assert_ne!(fingerprint.id, fingerprint.fuzzy_id);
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
