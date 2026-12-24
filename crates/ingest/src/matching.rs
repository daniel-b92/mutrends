//! Pairs the mutants of two commits: the one step that decides which mutant takes over which
//! history.
//!
//! [`match_files`] gets all files of both sides at once, and a [`Partner`] names the path it was
//! found at. So following mutants across files (task 13 of the roadmap) only changes this module.
//! It is not part of the fingerprints: changing it needs a rebuild of the database, but no new
//! [`fingerprint::VERSION`](crate::fingerprint::VERSION).
//!
//! # How mutants pair
//!
//! Only mutants of the same path with the same [`fuzzy_key`](Fingerprint::fuzzy_key) pair:
//!
//! 1. If the file's source is the same on both sides, each mutant pairs with the one at the same
//!    place ([`match_same_source`]).
//! 2. Else the sources are compared line by line, as `git diff --histogram` does. A mutant whose
//!    lines are all unchanged pairs with the one at the same place in them. If the other report
//!    doesn't have that one, it stays without a partner.
//! 3. The mutants on changed lines pair by the code around them, see
//!    [`match_mutants`](crate::fingerprint::match_mutants).
//!
//! # Guarantees
//!
//! `tests/fingerprint_properties.rs` checks these, and a change that breaks one is a bug:
//!
//! - **A mutant on an unchanged line keeps its history.** If a commit replaces lines that follow
//!   each other, or inserts some, every mutant on the other lines pairs with itself, and no mutant
//!   of the new lines takes its history. This also holds if a report has only some of the file's
//!   mutants. Two conditions: the new lines include one that the file didn't have before, and the
//!   mutants keep their node type (new code can change how the lines after it are parsed).
//! - A mutant on a changed line doesn't take the history of one in an unrelated function: see
//!   step 3 for what relates two functions.
//! - LF and CRLF are the same, if the file has no syntax errors. Else they can change node types,
//!   see the limitations of [`fingerprint`](crate::fingerprint).
//!
//! With several changed blocks, the line diff decides which lines are unchanged. That is what
//! `git diff --histogram` shows too, but no test can say that it is what the author did.
//!
//! # Known limitations
//!
//! - Lines that only move, or that are deleted next to identical ones, are ambiguous: a diff can
//!   take either of two identical lines for the one that stays.
//! - A line that a deleted function and a new one next to it have in common counts as unchanged,
//!   so the new function's mutant takes over the history, as in `git blame`.
//! - Reformatting changes lines. Their mutants pair by the code around them, with the limits of
//!   [`fingerprint`](crate::fingerprint).
//! - A renamed file or code moved to another file loses its history (task 13 of the roadmap).

use std::collections::{BTreeMap, HashMap, VecDeque};

use sha2::{Digest, Sha256};

use crate::fingerprint::{Fingerprint, Settled, match_the_rest};
use crate::git::Changes;
use crate::lines::Unchanged;

/// A file's source, as far as matching is concerned: CRLF and LF are the same.
#[derive(Debug, Clone)]
pub struct Source {
    text: String,
    hash: SourceHash,
}

/// What tells sources apart.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceHash([u8; 32]);

impl Source {
    pub fn new(text: &str) -> Self {
        let text = text.replace("\r\n", "\n");
        let hash = SourceHash(Sha256::digest(&text).into());
        Self { text, hash }
    }

    pub fn hash(&self) -> SourceHash {
        self.hash
    }
}

/// The mutants of a file.
#[derive(Debug, Clone, Copy)]
pub struct Mutants<'a> {
    pub source: &'a Source,
    pub fingerprints: &'a [Fingerprint],
}

/// The mutants of each file, by path.
pub type Files<'a> = BTreeMap<&'a str, Mutants<'a>>;

/// Where the same mutant is in the files before.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Partner<'a> {
    pub path: &'a str,
    /// The position of the mutant in that file.
    pub position: usize,
}

/// For each file after, the partner of each of its mutants, in their order.
pub type Matches<'a> = BTreeMap<&'a str, Vec<Option<Partner<'a>>>>;

/// Pairs the mutants of `after` with those of `before`. No mutant of `before` gets two partners.
/// Mutants without a partner are new, as far as `before` knows.
///
/// `changes` are the files that differ between the commits of the two sides, if both are known.
/// They are not used yet: every mutant is only looked for at its own path.
pub fn match_files<'a>(
    before: &Files<'a>,
    after: &Files<'a>,
    _changes: Option<&Changes>,
) -> Matches<'a> {
    after
        .iter()
        .map(|(&path, mutants)| {
            let partners = match before.get(path) {
                Some(before) => match_file(before, mutants),
                None => vec![None; mutants.fingerprints.len()],
            };
            let partners = partners
                .into_iter()
                .map(|found| found.map(|position| Partner { path, position }))
                .collect();
            (path, partners)
        })
        .collect()
}

/// For each mutant of `after`, the position of its partner in `before`, if both are mutants of the
/// same source. Unlike [`match_mutants`](crate::fingerprint::match_mutants), it can tell identical
/// mutants apart if a partial report has only some of them.
pub fn match_same_source(before: &[Fingerprint], after: &[Fingerprint]) -> Vec<Option<usize>> {
    let positions: HashMap<_, _> = before
        .iter()
        .enumerate()
        .map(|(position, fingerprint)| (fingerprint.same_source_key, position))
        .collect();
    after
        .iter()
        .map(|fingerprint| positions.get(&fingerprint.same_source_key).copied())
        .collect()
}

/// For each mutant of `after`, the position of its partner.
fn match_file(before: &Mutants, after: &Mutants) -> Vec<Option<usize>> {
    if before.source.hash == after.source.hash {
        return match_same_source(before.fingerprints, after.fingerprints);
    }
    let settled = on_unchanged_lines(before, after);
    match_the_rest(before.fingerprints, after.fingerprints, settled)
}

/// Pairs the mutants whose lines didn't change. One without a partner is only in one of the
/// reports, so it must not get another one.
fn on_unchanged_lines(before: &Mutants, after: &Mutants) -> Settled {
    let lines = Unchanged::between(&before.source.text, &after.source.text);
    // The mutants at each place, with the line it has after. Those at the same place that match in
    // every field pair in the order of the reports.
    let mut places: HashMap<_, VecDeque<usize>> = HashMap::new();
    let settled_before = before.fingerprints.iter().enumerate().map(|(b, mutant)| {
        let place = mutant.place;
        let line = lines.after(place.first_line..=place.last_line);
        if let Some(line) = line {
            let mutants = places.entry((line, place.column, mutant.fuzzy_key));
            mutants.or_default().push_back(b);
        }
        line.is_some()
    });
    let settled_before = settled_before.collect();
    let (pairs, settled_after) = after
        .fingerprints
        .iter()
        .map(|mutant| {
            let place = mutant.place;
            let unchanged = lines.before(place.first_line..=place.last_line).is_some();
            let partner = places
                .get_mut(&(place.first_line, place.column, mutant.fuzzy_key))
                .and_then(VecDeque::pop_front);
            (partner, unchanged)
        })
        .unzip();
    Settled {
        pairs,
        before: settled_before,
        after: settled_after,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fingerprint::{fingerprint_file, match_mutants};
    use crate::report::Report;

    /// The fingerprints of one `true` mutant for each `v > 0` in `source` whose position among
    /// them is in `which`.
    fn mutants(source: &str, which: &[usize]) -> (Source, Vec<Fingerprint>) {
        let places: Vec<usize> = source.match_indices("v > 0").map(|(at, _)| at).collect();
        let mutants: Vec<_> = which
            .iter()
            .map(|&i| {
                let position = |offset: usize| {
                    let line = source[..offset].matches('\n').count() + 1;
                    let column = offset - source[..offset].rfind('\n').map_or(0, |n| n + 1) + 1;
                    json!({ "line": line, "column": column })
                };
                json!({
                    "id": i.to_string(),
                    "mutatorName": "ConditionalExpression",
                    "replacement": "true",
                    "location": { "start": position(places[i]), "end": position(places[i] + 5) },
                    "status": "Survived",
                })
            })
            .collect();
        let report = json!({
            "schemaVersion": "2",
            "files": { "a.js": { "language": "javascript", "source": source, "mutants": mutants } },
        });
        let report = Report::from_json(report.to_string().as_bytes()).unwrap();
        let fingerprints = fingerprint_file("a.js", &report.files["a.js"]).unwrap();
        (Source::new(source), fingerprints)
    }

    fn files<'a>(
        path: &'a str,
        (source, fingerprints): &'a (Source, Vec<Fingerprint>),
    ) -> Files<'a> {
        let mutants = Mutants {
            source,
            fingerprints,
        };
        BTreeMap::from([(path, mutants)])
    }

    /// The position of the partner of each mutant of `after`.
    fn partners(
        before: &(Source, Vec<Fingerprint>),
        after: &(Source, Vec<Fingerprint>),
    ) -> Vec<Option<usize>> {
        let matches = match_files(&files("a.js", before), &files("a.js", after), None);
        let partners = matches["a.js"].iter();
        partners
            .map(|partner| partner.map(|partner| partner.position))
            .collect()
    }

    const TWO: &str = "function f(v) { if (v > 0) { a(); } if (v > 0) { a(); } }";

    #[test]
    fn the_same_source_tells_identical_mutants_apart() {
        let both = mutants(TWO, &[0, 1]);
        let second = mutants(TWO, &[1]);

        assert_eq!(partners(&both, &second), [Some(1)]);
        assert_eq!(partners(&second, &both), [None, Some(0)]);
        // With CRLF, it is still the same source.
        let lines = TWO.replace("; ", ";\n");
        let crlf = mutants(&lines.replace('\n', "\r\n"), &[1]);
        assert_eq!(partners(&mutants(&lines, &[0, 1]), &crlf), [Some(1)]);
    }

    #[test]
    fn mutants_on_unchanged_lines_pair_first() {
        // By the tokens around them, the new mutant is as close to the old one as that is itself.
        let before = mutants("function f(v) {\n  if (v > 0) a();\n}", &[0]);
        let source = "function f(v) {\n  if (v > 0) a(b);\n  if (v > 0) a();\n}";
        let after = mutants(source, &[0, 1]);

        assert_eq!(match_mutants(&before.1, &after.1), [Some(0), None]);
        assert_eq!(partners(&before, &after), [None, Some(0)]);
        // Also if the report leaves the old one out, and with other line endings.
        assert_eq!(partners(&before, &mutants(source, &[0])), [None]);
        let crlf = mutants(&source.replace('\n', "\r\n"), &[0, 1]);
        assert_eq!(partners(&before, &crlf), [None, Some(0)]);
    }

    #[test]
    fn deleted_lines_do_not_pass_their_history_on() {
        let body = |lines: &str| format!("function f(v) {{\n{lines}}}\n");
        let before = mutants(&body("  a(v > 0, b);\n  n();\n  a(v > 0, c);\n"), &[0, 1]);

        let after = mutants(&body("  n();\n  a(v > 0, c);\n"), &[0]);

        assert_eq!(partners(&before, &after), [Some(1)]);
    }

    #[test]
    fn mutants_on_changed_lines_pair_between_those_on_unchanged_ones() {
        let source = |first: &str, last: &str| {
            format!("function f(v) {{\n  {first}(v > 0);\n  m(v > 0);\n  {last}(v > 0);\n}}\n")
        };
        let before = mutants(&source("a", "b"), &[0, 1, 2]);

        // The first line is still there as a changed one, the last one is deleted.
        let after = source("c", "b").replace("  b(v > 0);\n", "");

        assert_eq!(
            partners(&before, &mutants(&after, &[0, 1])),
            [Some(0), Some(1)]
        );
        let after = source("a", "c").replace("  a(v > 0);\n", "");
        assert_eq!(
            partners(&before, &mutants(&after, &[0, 1])),
            [Some(1), Some(2)]
        );
    }

    #[test]
    fn unchanged_lines_show_that_a_function_was_renamed() {
        // The code on both sides of the second mutant changed, but the first one's line didn't.
        let before = mutants("function f(v) {\n  a(v > 0);\n  b(v > 0);\n}\n", &[0, 1]);
        let after = "function g(v) {\n  a(v > 0);\n  c();\n  if (v) return v > 0 && w;\n}\n";

        assert_eq!(
            partners(&before, &mutants(after, &[0, 1])),
            [Some(0), Some(1)]
        );
    }

    #[test]
    fn a_function_with_unchanged_lines_that_the_report_leaves_out_is_not_gone() {
        // `f` loses its second mutant, and the new function has one with the same tokens after it.
        // Without the first one, `f` would pass for renamed.
        let before = mutants(
            "function f(v) {\n  a(v > 0);\n  p(); if (v > 0) { b(); }\n}\n",
            &[0, 1],
        );
        let after = "function f(v) {\n  a(v > 0);\n}\n\
                     function g(v) {\n  q[1] = 2; while (v > 0) { b(); }\n}\n";

        assert_eq!(partners(&before, &mutants(after, &[1])), [None]);
        assert_eq!(partners(&before, &mutants(after, &[0, 1])), [Some(0), None]);
    }

    #[test]
    fn a_line_of_a_deleted_function_can_pass_for_one_of_a_new_function() {
        // Known limitation: the diff takes the call for unchanged, and the lines around it for
        // changed ones.
        let source = |name: &str, last: &str| {
            format!("function {name}(v) {{\n  a(v > 0);\n  {last}();\n}}\n")
        };

        let found = partners(
            &mutants(&source("f", "x"), &[0]),
            &mutants(&source("g", "y"), &[0]),
        );

        assert_eq!(found, [Some(0)]);
    }

    #[test]
    fn mutants_only_pair_at_their_own_path() {
        let mutants = mutants(TWO, &[0, 1]);

        let matches = match_files(&files("a.js", &mutants), &files("b.js", &mutants), None);

        assert_eq!(matches["b.js"], [None, None]);
    }
}
