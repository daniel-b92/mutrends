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
//! Only mutants of the same path pair. The old side may have several versions of a file, newest
//! first, each with mutants of another source: a partial run leaves the mutants it didn't test in
//! the version they were last seen in.
//!
//! 1. A version with the same source (LF and CRLF count as the same) comes first: its mutants
//!    pair by their [`same_source_key`](Fingerprint::same_source_key), which only holds for the
//!    same source. [`match_some_mutants`] would pair the second of two identical mutants with the
//!    first if a partial report only has the second. The `id` would do the same to mutants
//!    without text. The limits of the key are in the docs of [`crate::fingerprint`].
//! 2. The other versions are matched with [`match_some_mutants`], newest first, each with the
//!    mutants that are still without a partner. A function only counts as new if no version has
//!    it, and as gone if the whole report doesn't: otherwise, a new mutant could take over the
//!    history of a deleted one in an unrelated function. The price is that in a function that was
//!    renamed since an older version, mutants can start over if a newer version already has the
//!    new name and the code around them changed.

use std::collections::{BTreeMap, HashMap};

use sha2::{Digest, Sha256};

use crate::fingerprint::{Fingerprint, Functions, match_some_mutants};
use crate::git::Changes;

/// A file's source, as far as matching is concerned: CRLF and LF are the same.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct SourceHash([u8; 32]);

impl SourceHash {
    pub fn of(source: &str) -> Self {
        Self(Sha256::digest(source.replace("\r\n", "\n")).into())
    }
}

/// Mutants of one source of a file.
#[derive(Debug, Clone, Copy)]
pub struct Mutants<'a> {
    pub source: SourceHash,
    pub fingerprints: &'a [Fingerprint],
}

/// The mutants a commit is matched against: the versions of each file, newest first. No mutant
/// is in two of them.
pub type Before<'a> = BTreeMap<&'a str, Vec<Mutants<'a>>>;

/// The mutants of each file of a report.
pub type After<'a> = BTreeMap<&'a str, Mutants<'a>>;

/// Where the same mutant is in [`Before`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Partner<'a> {
    pub path: &'a str,
    /// The position of the version among those of `path`.
    pub version: usize,
    /// The position of the mutant in that version.
    pub position: usize,
}

/// For each file of [`After`], the partner of each of its mutants, in their order.
pub type Matches<'a> = BTreeMap<&'a str, Vec<Option<Partner<'a>>>>;

/// Pairs the mutants of `after` with those of `before`. No mutant of `before` gets two partners.
/// Mutants without a partner are new, as far as `before` knows.
///
/// `changes` are the files that differ between the commits of the two sides, if both are known.
/// They are not used yet: every mutant is only looked for at its own path.
pub fn match_files<'a>(
    before: &Before<'a>,
    after: &After<'a>,
    _changes: Option<&Changes>,
) -> Matches<'a> {
    after
        .iter()
        .map(|(&path, mutants)| {
            let versions = before.get(path).map_or(&[][..], Vec::as_slice);
            let partners = match_file(versions, mutants)
                .into_iter()
                .map(|found| {
                    found.map(|(version, position)| Partner {
                        path,
                        version,
                        position,
                    })
                })
                .collect();
            (path, partners)
        })
        .collect()
}

/// For each mutant of `after`, the position of its partner in `before`, if both are mutants of the
/// same source. Unlike [`match_some_mutants`], it can tell identical mutants apart if a partial report
/// has only some of them.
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

/// For each mutant of `after`, the version and position of its partner.
fn match_file(versions: &[Mutants], after: &Mutants) -> Vec<Option<(usize, usize)>> {
    let mut found = vec![None; after.fingerprints.len()];
    let same_source = versions
        .iter()
        .position(|version| version.source == after.source);
    if let Some(v) = same_source {
        let pairs = match_same_source(versions[v].fingerprints, after.fingerprints);
        for (found, position) in found.iter_mut().zip(pairs) {
            *found = position.map(|position| (v, position));
        }
    }
    let functions = Functions::of(
        versions.iter().flat_map(|version| version.fingerprints),
        after.fingerprints,
    );
    for (v, version) in versions.iter().enumerate() {
        if Some(v) == same_source {
            continue;
        }
        let rest: Vec<usize> = (0..found.len()).filter(|&a| found[a].is_none()).collect();
        if rest.is_empty() {
            break;
        }
        let fingerprints: Vec<Fingerprint> = rest.iter().map(|&a| after.fingerprints[a]).collect();
        let pairs = match_some_mutants(version.fingerprints, &fingerprints, &functions);
        for (a, position) in rest.into_iter().zip(pairs) {
            found[a] = position.map(|position| (v, position));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::fingerprint::fingerprint_file;
    use crate::report::Report;

    /// The fingerprints of one `true` mutant for each `v > 0` in `source` whose position among
    /// them is in `which`.
    fn mutants(source: &str, which: &[usize]) -> (SourceHash, Vec<Fingerprint>) {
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
        (SourceHash::of(source), fingerprints)
    }

    fn version((source, fingerprints): &(SourceHash, Vec<Fingerprint>)) -> Mutants<'_> {
        Mutants {
            source: *source,
            fingerprints,
        }
    }

    /// The version and position of the partner of each mutant of `after`.
    fn partners(
        before: &[&(SourceHash, Vec<Fingerprint>)],
        after: &(SourceHash, Vec<Fingerprint>),
    ) -> Vec<Option<(usize, usize)>> {
        let before: Before =
            BTreeMap::from([("a.js", before.iter().map(|m| version(m)).collect())]);
        let after = BTreeMap::from([("a.js", version(after))]);
        let matches = match_files(&before, &after, None);
        matches["a.js"]
            .iter()
            .map(|partner| {
                partner.map(|partner| {
                    assert_eq!(partner.path, "a.js");
                    (partner.version, partner.position)
                })
            })
            .collect()
    }

    const TWO: &str = "function f(v) { if (v > 0) { a(); } if (v > 0) { a(); } }";

    #[test]
    fn the_same_source_tells_identical_mutants_apart() {
        let both = mutants(TWO, &[0, 1]);
        let second = mutants(TWO, &[1]);

        assert_eq!(partners(&[&both], &second), [Some((0, 1))]);
        assert_eq!(partners(&[&second], &both), [None, Some((0, 0))]);
        // With CRLF, it is still the same source.
        let lines = TWO.replace("; ", ";\n");
        let crlf = mutants(&lines.replace('\n', "\r\n"), &[1]);
        assert_eq!(
            partners(&[&mutants(&lines, &[0, 1])], &crlf),
            [Some((0, 1))]
        );
    }

    #[test]
    fn the_version_with_the_same_source_comes_first() {
        let old = mutants(&format!("{TWO}\nb();"), &[0, 1]);
        let current = mutants(TWO, &[1]);
        let after = mutants(TWO, &[0, 1]);

        assert_eq!(
            partners(&[&old, &current], &after),
            [Some((0, 0)), Some((1, 0))]
        );
    }

    #[test]
    fn older_versions_get_what_newer_ones_leave() {
        let newest = mutants("function f(v) { a(v > 0); }", &[0]);
        let older = mutants("function g(v) { b(v > 0); }", &[0]);
        let after = mutants(
            "function f(v) { a(v > 0); }\nfunction g(v) { b(v > 0); }",
            &[0, 1],
        );

        assert_eq!(
            partners(&[&newest, &older], &after),
            [Some((0, 0)), Some((1, 0))]
        );
    }

    #[test]
    fn mutants_only_pair_at_their_own_path() {
        let mutants = mutants(TWO, &[0, 1]);
        let before: Before = BTreeMap::from([("a.js", vec![version(&mutants)])]);
        let after = BTreeMap::from([("b.js", version(&mutants))]);

        assert_eq!(match_files(&before, &after, None)["b.js"], [None, None]);
    }
}
