//! Pairs the mutants of two commits: the one step that decides which mutant takes over which
//! history.
//!
//! [`match_files`] gets all files of both sides at once, and a [`Partner`] names the path it was
//! found at, which can be another one. It is not part of the fingerprints: changing it needs a
//! rebuild of the database, but no new [`fingerprint::VERSION`](crate::fingerprint::VERSION).
//!
//! # How mutants pair
//!
//! **Same line, same history. Changed line, new mutant.** Only mutants with the same
//! [`fuzzy_key`](Fingerprint::fuzzy_key) pair. First, those of the same path:
//!
//! 1. If the file's source is the same on both sides, each mutant pairs with the one at the same
//!    place ([`match_same_source`]).
//! 2. Else the sources are compared line by line, as `git diff --histogram` does. A mutant whose
//!    lines are all unchanged pairs with the one at the same place in them.
//!
//! Then, for each file that git takes for renamed ([`Changes::renamed`]), the mutants that are
//! left pair by the same line diff, between the file at its old path and the one at its new path.
//!
//! All others stay without a partner. Nothing in the reports says whether a mutant on a changed line
//! is the old one or another one like it, so this doesn't guess.
//!
//! # Guarantees
//!
//! `tests/fingerprint_properties.rs` checks these, and a change that breaks one is a bug:
//!
//! - **A mutant on an unchanged line keeps its history.** If a commit replaces lines that follow
//!   each other, or inserts some, every mutant on the other lines pairs with itself, and no mutant
//!   of the new lines takes its history. This also holds if a report has only some of the file's
//!   mutants. Three conditions:
//!   - The new lines include one that the file didn't have before.
//!   - If another new line is a copy of one that the file had before, none of the new or replaced
//!     lines reads the same as the line right above or right below the changed block.
//!   - The mutants keep their node type (new code can change how the lines after it are parsed).
//! - **A renamed file keeps its mutants:** what holds above also holds between the file at its old
//!   path and at its new one, if git takes it for renamed.
//! - **A mutant on a changed line has no partner.** The lines of two partners read the same, and
//!   both mutants are at the same place in them.
//! - LF and CRLF are the same, if the file has no syntax errors. Else they can change node types,
//!   see the limitations of [`fingerprint`](crate::fingerprint).
//!
//! With several changed blocks, the line diff decides which lines are unchanged. That is nearly always
//! what `git diff --histogram` shows too, but no test can say that it is what the author did.
//!
//! # Known limitations
//!
//! - Any change to a line loses the history of its mutants, also one that doesn't touch their code,
//!   such as other indentation, a reformatted line or a new comment at its end. A mutant that spans
//!   several lines loses it if one of them changes: renaming a function does that to the mutant of
//!   its body, which starts on the line with the name.
//! - A byte order mark is part of the first line, so adding or removing one loses the history of the
//!   mutants on that line. [`on_unchanged_lines`] ignores it.
//! - New code can change how the unchanged lines after it are parsed, for example if it breaks the
//!   syntax. A mutant whose node type changes that way loses its history.
//! - Code that moves within a file loses its history, since a diff shows it as deleted and added.
//! - Lines that swap places, or that are deleted next to identical ones, are ambiguous: a diff can
//!   take either of two lines for the one that stays. If a line is deleted on one side of a
//!   mutant and one that reads the same is added on the other side, the diff can take that one for
//!   unchanged, and the mutant's line for the one that moved.
//! - The same goes for copied lines: if the new lines end with a copy of the line above them, or start
//!   with one of the line below them, the diff can take the copy for the old line. Then the mutant of
//!   the copy takes over the history, and the old one counts as new.
//! - A line that a deleted function and a new one next to it have in common counts as unchanged,
//!   so the new function's mutant takes over the history, as in `git blame`.
//! - Code that moves to another file loses its history, unless the whole file is renamed (moved
//!   blocks are still open in task 13 of the roadmap).
//! - A renamed file is only followed if git takes it for renamed. Without a repository, or without
//!   the two commits and their contents, it isn't, and neither is a file that changed too much, or
//!   one that is renamed in uncommitted changes.
//! - `changes` are those between the two commits. A rename that happened before that, after the
//!   report that the files `before` are from, isn't seen. That can be so if the last run before this
//!   one is of another engine or run directory, such as another package.
//! - If `before` still has a file at the new path of a renamed one, from before it was deleted,
//!   its mutants on unchanged lines come first.

use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};

use sha2::{Digest, Sha256};

use crate::fingerprint::Fingerprint;
use crate::git::{Changes, Rename};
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

    /// Whether the two differ at most in their line endings and a byte order mark, which a checkout
    /// or an engine may change.
    pub fn same_code(&self, other: &Source) -> bool {
        self.code() == other.code()
    }

    /// The text without a byte order mark.
    fn code(&self) -> &str {
        self.text.strip_prefix('\u{feff}').unwrap_or(&self.text)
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
/// Without them, every mutant is only looked for at its own path.
pub fn match_files<'a>(
    before: &Files<'a>,
    after: &Files<'a>,
    changes: Option<&Changes>,
) -> Matches<'a> {
    let mut matches: Matches = after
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
        .collect();
    for rename in changes.iter().flat_map(|changes| &changes.renamed) {
        match_renamed(before, after, rename, &mut matches);
    }
    matches
}

/// Gives the mutants of a renamed file that have no partner yet those of its old path, if the two
/// sides have the file.
fn match_renamed<'a>(
    before: &Files<'a>,
    after: &Files<'a>,
    rename: &Rename,
    matches: &mut Matches<'a>,
) {
    let (Some((&from, old)), Some((&to, new))) = (
        before.get_key_value(rename.from.as_str()),
        after.get_key_value(rename.to.as_str()),
    ) else {
        return;
    };
    // Those that are still at the old path, if the report has that too.
    let taken: HashSet<usize> = matches
        .get(from)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|partner| partner.path == from)
        .map(|partner| partner.position)
        .collect();
    // Also if the sources are the same: `same_source_key` has the path in it.
    let found = match_unchanged_lines(old, new);
    let partners = matches.get_mut(to).expect("each file after has partners");
    for (partner, position) in partners.iter_mut().zip(found) {
        if partner.is_none()
            && let Some(position) = position.filter(|position| !taken.contains(position))
        {
            *partner = Some(Partner {
                path: from,
                position,
            });
        }
    }
}

/// For each mutant of `after`, the position of its partner in `before`, if both are mutants of the
/// same source.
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

/// For each mutant of `mutants`, whether its lines are all unchanged and still together in
/// `after`, another version of their file. So it is for the mutants that keep their history in
/// [`match_files`], but a byte order mark is no change here.
pub fn on_unchanged_lines(mutants: &Mutants, after: &Source) -> Vec<bool> {
    if mutants.source.same_code(after) {
        return vec![true; mutants.fingerprints.len()];
    }
    let lines = Unchanged::between(mutants.source.code(), after.code());
    mutants
        .fingerprints
        .iter()
        .map(|mutant| {
            let place = mutant.place;
            lines.after(place.first_line..=place.last_line).is_some()
        })
        .collect()
}

/// For each mutant of `after`, the position of its partner.
fn match_file(before: &Mutants, after: &Mutants) -> Vec<Option<usize>> {
    if before.source.hash == after.source.hash {
        return match_same_source(before.fingerprints, after.fingerprints);
    }
    match_unchanged_lines(before, after)
}

/// For each mutant of `after`, the position of its partner, if their lines didn't change.
fn match_unchanged_lines(before: &Mutants, after: &Mutants) -> Vec<Option<usize>> {
    let lines = Unchanged::between(&before.source.text, &after.source.text);
    // The mutants at each place, with the line it has after. Those at the same place that match in
    // every field pair in the order of the reports.
    let mut places: HashMap<_, VecDeque<usize>> = HashMap::new();
    for (position, mutant) in before.fingerprints.iter().enumerate() {
        let place = mutant.place;
        if let Some(line) = lines.after(place.first_line..=place.last_line) {
            let mutants = places.entry((line, place.column, mutant.fuzzy_key));
            mutants.or_default().push_back(position);
        }
    }
    let partners = after.fingerprints.iter().map(|mutant| {
        let place = (
            mutant.place.first_line,
            mutant.place.column,
            mutant.fuzzy_key,
        );
        places.get_mut(&place)?.pop_front()
    });
    partners.collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fingerprint::fingerprint_file;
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
    fn a_new_identical_mutant_does_not_take_the_history() {
        let before = mutants("function f(v) {\n  if (v > 0) a();\n}", &[0]);
        let source = "function f(v) {\n  if (v > 0) a(b);\n  if (v > 0) a();\n}";
        let after = mutants(source, &[0, 1]);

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
    fn mutants_on_changed_lines_are_new() {
        let before = mutants("function f(v) {\n  a(v > 0);\n  b(v > 0);\n}\n", &[0, 1]);

        for changed in [
            // The code next to the mutant, a comment, and the indentation.
            "  c(v > 0);",
            "  a(v > 0); // new",
            "    a(v > 0);",
        ] {
            let after = format!("function f(v) {{\n{changed}\n  b(v > 0);\n}}\n");

            assert_eq!(
                partners(&before, &mutants(&after, &[0, 1])),
                [None, Some(1)],
                "{changed}"
            );
        }
    }

    #[test]
    fn renaming_a_function_only_affects_the_line_with_its_name() {
        let source = |name: &str| format!("function {name}(v, w = v > 0) {{\n  a(v > 0);\n}}\n");

        let found = partners(
            &mutants(&source("f"), &[0, 1]),
            &mutants(&source("g"), &[0, 1]),
        );

        assert_eq!(found, [None, Some(1)]);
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

    /// [`on_unchanged_lines`] of the mutants of `before`.
    fn stay(before: &(Source, Vec<Fingerprint>), after: &str) -> Vec<bool> {
        let (source, fingerprints) = before;
        let mutants = Mutants {
            source,
            fingerprints,
        };
        on_unchanged_lines(&mutants, &Source::new(after))
    }

    #[test]
    fn mutants_on_changed_lines_are_not_on_unchanged_ones() {
        let source = "function f(v) {\n  a(v > 0);\n  b(v > 0);\n}\n";
        let before = mutants(source, &[0, 1]);

        assert_eq!(stay(&before, source), [true, true]);
        assert_eq!(
            stay(&before, &source.replace("a(v > 0)", "c(v > 0)")),
            [false, true]
        );
        // Moved by a new line, and deleted.
        assert_eq!(stay(&before, &format!("x();\n{source}")), [true, true]);
        assert_eq!(stay(&before, ""), [false, false]);
    }

    #[test]
    fn a_byte_order_mark_and_other_line_endings_are_no_change() {
        // On the first line, which a byte order mark is part of.
        let source = "const a = (v) => v > 0;\nb();\n";
        let before = mutants(source, &[0]);
        let marked = format!("\u{feff}{}", source.replace('\n', "\r\n"));

        assert_eq!(stay(&before, &marked), [true]);
        assert_eq!(stay(&before, &format!("{marked}c();\r\n")), [true]);
        assert!(Source::new(&marked).same_code(&before.0));
        assert!(!Source::new("other").same_code(&before.0));
    }

    #[test]
    fn a_renamed_file_gets_what_is_not_at_its_old_path_anymore() {
        let mutants = mutants(TWO, &[0, 1]);
        let renamed = Changes {
            renamed: vec![Rename {
                from: "a.js".to_string(),
                to: "b.js".to_string(),
            }],
            ..Changes::default()
        };
        let matches = |after: &Files<'static>, before: &Files<'static>| {
            let matches = match_files(before, after, Some(&renamed));
            matches.into_values().collect::<Vec<_>>()
        };
        let mutants: &'static _ = Box::leak(Box::new(mutants));
        let old = |position| {
            Some(Partner {
                path: "a.js",
                position,
            })
        };
        let new = files("b.js", mutants);

        assert_eq!(matches(&new, &files("a.js", mutants)), [[old(0), old(1)]]);
        // A report that has both paths.
        let mut both = files("a.js", mutants);
        both.extend(files("b.js", mutants));
        assert_eq!(
            matches(&both, &files("a.js", mutants)),
            [[old(0), old(1)], [None, None]]
        );
        // A history that has both paths: what is at the new one comes first.
        let same = |position| {
            Some(Partner {
                path: "b.js",
                position,
            })
        };
        assert_eq!(matches(&new, &both), [[same(0), same(1)]]);
    }

    #[test]
    fn without_a_rename_mutants_only_pair_at_their_own_path() {
        let mutants = mutants(TWO, &[0, 1]);

        let matches = match_files(&files("a.js", &mutants), &files("b.js", &mutants), None);

        assert_eq!(matches["b.js"], [None, None]);
    }
}
