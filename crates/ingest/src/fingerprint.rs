//! Stable mutant IDs, computed here and never taken from the engine.
//!
//! A [`Fingerprint`] has two parts:
//!
//! - [`Fingerprint::id`] hashes the file path, the enclosing function, the node type, the
//!   mutation kind (mutator name and replacement), the original text and an occurrence index.
//! - [`Fingerprint::fuzzy_key`] hashes the same, except the enclosing function and the index. It
//!   still finds a mutant after its function was renamed, but identical mutants share it.
//!
//! [`Fingerprint::same_source_key`] is only for two reports of the same source, see
//! [`match_same_source`](crate::matching::match_same_source).
//!
//! To follow mutants across commits, use [`match_files`](crate::matching::match_files), not the
//! `id`. It pairs the mutants on unchanged lines first, and leaves those on changed lines to
//! [`match_mutants`]. That pairs mutants with the same `fuzzy_key` and compares the code around
//! them, so it finds a mutant again after its `id` shifted, and a mutant does not take on the
//! history of another one with the same `fuzzy_key` in an unrelated function.
//!
//! # Guarantees
//!
//! These hold for every file. `tests/fingerprint_properties.rs` checks each of them on
//! generated files and on the real reports in `fixtures/`, and a change that breaks one is a
//! bug:
//!
//! - No two mutants of a file share an `id`.
//! - The order of the report changes no `id`. Only mutants at the same place that match in
//!   every field can trade theirs.
//! - LF and CRLF line endings, in all lines or in some, give the same IDs, if the grammar parses
//!   the file without syntax errors.
//! - The same file gives the same IDs, and [`match_mutants`] pairs each mutant with itself, in
//!   whatever order the reports list them.
//! - A new function between two others, or at the start or the end of the file, changes no
//!   other mutant's `id`.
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
//! - After a statement was inserted into a function, [`match_mutants`] pairs every mutant
//!   whose code did not change with itself, also if its `id` shifted. It can fail if the new
//!   code has a mutant of its own with the same `fuzzy_key`, see the known limitations.
//! - [`match_mutants`] finds mutants again after their function was renamed or their code
//!   moved to another function. Its docs list the cases it gets wrong.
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
//! Those of [`match_mutants`] only reach the history for mutants on changed lines:
//! [`match_files`](crate::matching::match_files) settles the others before.
//!
//! - Inserting a place that counts for a mutant above it shifts its index, and the inserted
//!   one gets the old one's `id`. So history has to follow
//!   [`match_files`](crate::matching::match_files), not the `id`.
//! - Identical mutants in a function with the same four tokens on each side, such as those of
//!   repeated `if (v > 0) { a(); }` blocks, cannot be told apart. If the code of one of them
//!   changes, [`match_mutants`] can give its history to the other one. A mutant that spans a
//!   whole function body, or the expression body of an arrow function, has no tokens around
//!   it at all.
//! - [`match_mutants`] compares only the four tokens on each side, not a diff of the code. If
//!   code inserted next to a mutant has a mutant of its own with the same `fuzzy_key`, and the
//!   tokens around the new one are as much like the old ones as those around the old one still
//!   are, the new one gets the history. Inserting `if (v > 0) a(b);` above `if (v > 0) a();`
//!   does that: the old one's tokens changed on one side, the new one's on the other, and the
//!   earlier one wins the tie. Outside functions, the tokens around a mutant can be those of
//!   the function next to it, so a new function can do the same.
//! - The same goes for deleted code. If a function has two identical mutants, the code of one
//!   of them is deleted and the code next to the other one changes, the tokens around the
//!   deleted one can be as much like the new ones as those around the one that stays, and the
//!   earlier one wins the tie. If that is the deleted one, the mutant that stays takes over its
//!   history, and its own old version is taken for removed. In the stability test, deleting
//!   the first of two `xs?.map((x) => x.p) ?? []` in a function and editing the arguments next
//!   to the second one did that.
//! - A new function without mutants can also mix up identical mutants outside functions. If it is
//!   inserted between two of them, the second one can get the tokens around it that the first
//!   one had, such as the `}` of another function before it. Then it takes over the first one's
//!   history, and the first one can start over.
//! - Mutants without text have no places to count. They are numbered by their offset among the
//!   report's mutants without text that match them in every other field, so a partial report
//!   can change their IDs. Their `same_source_key` has the offset instead.
//! - Mutants at the same place that match in every field, which only happens if the engine
//!   gives neither a `replacement` nor a `description`, are told apart by their order in the
//!   report. A partial report that leaves out one of them can give its IDs to another.
//! - The path is part of the IDs, so it must be relative to the repository root (see
//!   [`fingerprint_file`]), and renaming a file loses its mutants' history.
//! - Tree-sitter can recover from a syntax error in another way if the line endings differ. Then
//!   mutants after the error can get another node type or function, and with it other IDs. Engines
//!   rarely have mutants in such a file, since they parse it too.
//! - The grammars decide the node types and function names, so they are pinned in
//!   `Cargo.toml`.
//!
//! Changing how the IDs are computed changes stored IDs, so it needs a new [`VERSION`].

use std::borrow::Cow;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::ops::Range;

use sha2::{Digest, Sha256};

use crate::locate::{LocateError, MutatedNode, SourceFile};
use crate::report::{FileResult, Mutant};

/// The version of the fingerprint algorithm. It is part of every hash.
pub const VERSION: u32 = 1;

/// How many tokens on each side of a mutant [`match_mutants`] compares.
const CONTEXT_TOKENS: usize = 4;

/// The identity of a mutant in the history.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Fingerprint {
    /// Unique within the file. It identifies the mutant within its function, but code inserted
    /// above the mutant can shift it: see the module docs.
    pub id: MutantId,
    /// Identifies the mutant independently of the name of its function. Not unique: identical
    /// mutants in different functions share it.
    pub fuzzy_key: MutantId,
    /// Identifies the mutant among those of the same source, whichever of them a report has.
    /// Unique within the file. It is the `id`, except for a mutant without text, whose `id`
    /// depends on the other mutants of the report. It says nothing about another source.
    pub same_source_key: MutantId,
    /// Byte offset of the mutated code in the source. It orders the mutants with the same
    /// `fuzzy_key`.
    pub offset: usize,
    /// Where the mutated code is.
    pub(crate) place: Place,
    /// Everything of `id` but the occurrence index: the mutants that are numbered together.
    group: u64,
    /// The enclosing function.
    function: u64,
    /// The tokens right before and right after the mutated code, in the body of its function,
    /// each side nearest first.
    context: [[u64; CONTEXT_TOKENS]; 2],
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
            let fuzzy_key = fuzzy_key(path, mutant, node);
            let strict_key = strict_key(node, &fuzzy_key);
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
            let mut function = Vec::new();
            push_text(
                &mut function,
                node.function.as_deref().map(unix_newlines).as_deref(),
            );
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
                offset: node.range.start,
                place: Place {
                    first_line,
                    last_line: line_of(node.range.end),
                    column: node.range.start - line_starts[first_line],
                },
                group: short_hash("group", strict_key, &[placement]),
                function: short_hash("function", &function, &[]),
                context: context(&source, node.range.clone()),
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

/// Stands for a missing token in [`Fingerprint::context`].
const NO_TOKEN: u64 = 0;

/// The tokens around `range`, each side nearest first. A side with fewer tokens is filled up
/// with [`NO_TOKEN`].
fn context(source: &SourceFile, range: Range<usize>) -> [[u64; CONTEXT_TOKENS]; 2] {
    let [mut before, after] = source.tokens_around(range, CONTEXT_TOKENS);
    before.reverse();
    [before, after].map(|tokens| {
        let mut hashes = [NO_TOKEN; CONTEXT_TOKENS];
        for (hash, token) in hashes.iter_mut().zip(tokens) {
            *hash = short_hash("token", unix_newlines(token).as_bytes(), &[]);
        }
        hashes
    })
}

/// How many tokens around two mutants are the same, counted on each side from the mutant
/// outward up to the first that differs. Missing tokens do not count: the start and the end of
/// a body are tokens of their own, `{` and `}`, so they would count twice. Then a mutant that
/// was inserted at the start of a body would be as similar to the one that was there before as
/// that one is to itself.
fn similarity(before: &Fingerprint, after: &Fingerprint) -> u32 {
    let same = |side: usize| {
        let pairs = before.context[side].iter().zip(&after.context[side]);
        pairs.take_while(|(b, a)| b == a && **b != NO_TOKEN).count() as u32
    };
    same(0) + same(1)
}

/// Pairs the mutants of two versions of a file by the code around them. For each mutant of `after`,
/// the result has the position in `before` of the same mutant, if there is one. Mutants that stay
/// without a partner were added or removed.
///
/// This is for mutants on changed lines. [`match_files`](crate::matching::match_files) pairs those
/// on unchanged ones first, so the history has to use that.
///
/// Only mutants with the same `fuzzy_key` pair. The code around them decides which: the four
/// tokens on each side, in the body of their function. In this order:
///
/// 1. Mutants of the same function that would share an `id` but for its occurrence index, and
///    have the same code around them, in source order. An identical place inserted above a
///    mutant shifts its index, and so its `id`, but not this.
/// 2. The rest with the same code around them, also in different functions: a function was
///    renamed, or code moved to another one.
/// 3. The rest of step 1, in source order, between its pairs: the code around them changed. Of
///    the ways to pair as many as possible, the one with the most tokens around them that are
///    still the same wins, counted from each mutant outward.
/// 4. The rest in two functions that step 2 paired other mutants of: a renamed function whose
///    code changed around some of its mutants.
/// 5. The rest with as many tokens around them that are still the same as one side has, in a
///    function that only `before` has mutants in and one that only `after` has mutants in: a
///    function that was renamed or split, with code changed next to the mutant.
///
/// So a mutant only pairs with one in another function if there is more than the `fuzzy_key`
/// to go by: a deleted mutant does not pass its history to a new one in an unrelated function.
/// If there is nothing else, such as for identical functions, mutants pair
/// in source order. Step 5 knows functions only by their mutants, so for partial reports it
/// takes a function that the report of `after` leaves out for one that is gone.
///
/// Steps 1 and 3 do not know which code is new. If code inserted next to a mutant has an
/// identical mutant whose tokens around it are as close to the old ones, the new mutant can win
/// and the old one is taken for added. Neither do they know which code is deleted: of two
/// identical mutants, the deleted one can pass its history to the one that stays, whose old
/// version is then taken for removed. See the known limitations in the module docs.
///
/// The history has to follow these pairs, not the `id`: after an identical place was inserted
/// above a mutant, the new mutant has the `id` that the old one had.
pub fn match_mutants(before: &[Fingerprint], after: &[Fingerprint]) -> Vec<Option<usize>> {
    match_the_rest(before, after, Settled::nothing(before.len(), after.len()))
}

/// What is known of the mutants before [`match_the_rest`] looks at the code around them.
pub(crate) struct Settled {
    /// For each mutant after, its partner.
    pub pairs: Vec<Option<usize>>,
    /// The mutants before that must not get another partner. The code of those without one is still
    /// there.
    pub before: Vec<bool>,
    /// The mutants after that must not get another partner.
    pub after: Vec<bool>,
}

impl Settled {
    fn nothing(before: usize, after: usize) -> Self {
        Self {
            pairs: vec![None; after],
            before: vec![false; before],
            after: vec![false; after],
        }
    }
}

/// [`match_mutants`] for the mutants that aren't settled. The pairs that are count like those of
/// steps 1 and 2: step 3 pairs between them, and they tie functions together for step 4.
pub(crate) fn match_the_rest(
    before: &[Fingerprint],
    after: &[Fingerprint],
    settled: Settled,
) -> Vec<Option<usize>> {
    // The code of a mutant that is settled without a partner is still there, although the report of
    // `after` leaves the mutant out. So its function isn't gone.
    let mut functions_after: HashSet<u64> = after.iter().map(|f| f.function).collect();
    let mut has_partner = vec![false; before.len()];
    for &b in settled.pairs.iter().flatten() {
        has_partner[b] = true;
    }
    for (b, fingerprint) in before.iter().enumerate() {
        if settled.before[b] && !has_partner[b] {
            functions_after.insert(fingerprint.function);
        }
    }
    let functions_before: HashSet<u64> = before.iter().map(|f| f.function).collect();

    let mut pairs = Pairs {
        before,
        after,
        taken: settled.before,
        done: settled.after,
        matches: settled.pairs,
    };

    // Step 1, which leaves gaps between its pairs for step 3.
    let before_groups = grouped(before);
    let after_groups = grouped(after);
    let mut gaps = Vec::new();
    for (group, afters) in &after_groups {
        let Some(befores) = before_groups.get(group) else {
            continue;
        };
        for (befores, afters) in pairs.between_settled(befores, afters) {
            let same = longest_common_subsequence(befores.len(), afters.len(), |i, j| {
                before[befores[i]].context == after[afters[j]].context
            });
            let mut from = (0, 0);
            for (i, j) in same {
                pairs.pair(befores[i], afters[j]);
                gaps.push((befores[from.0..i].to_vec(), afters[from.1..j].to_vec()));
                from = (i + 1, j + 1);
            }
            gaps.push((befores[from.0..].to_vec(), afters[from.1..].to_vec()));
        }
    }

    pairs.pair_left_overs(|b, a| b.context == a.context);

    for (mut befores, mut afters) in gaps {
        befores.retain(|&b| !pairs.taken[b]);
        afters.retain(|&a| !pairs.done[a]);
        let score = |i: usize, j: usize| Some(similarity(&before[befores[i]], &after[afters[j]]));
        for (i, j) in align(befores.len(), afters.len(), score) {
            pairs.pair(befores[i], afters[j]);
        }
    }

    let renamed: HashSet<(u64, u64)> = pairs
        .matches
        .iter()
        .enumerate()
        .filter_map(|(a, b)| Some((before[(*b)?].function, after[a].function)))
        .filter(|(b, a)| b != a)
        .collect();
    pairs.pair_left_overs(|b, a| renamed.contains(&(b.function, a.function)));

    pairs.pair_left_overs(|b, a| {
        !functions_after.contains(&b.function)
            && !functions_before.contains(&a.function)
            && similarity(b, a) >= CONTEXT_TOKENS as u32
    });

    pairs.matches
}

/// The pairs [`match_the_rest`] has found so far.
struct Pairs<'a> {
    before: &'a [Fingerprint],
    after: &'a [Fingerprint],
    /// Whether each mutant of `before` is settled or has a partner.
    taken: Vec<bool>,
    /// The same for `after`.
    done: Vec<bool>,
    matches: Vec<Option<usize>>,
}

impl Pairs<'_> {
    fn pair(&mut self, before: usize, after: usize) {
        debug_assert!(!self.taken[before] && !self.done[after]);
        self.taken[before] = true;
        self.done[after] = true;
        self.matches[after] = Some(before);
    }

    /// The mutants of a group that aren't settled, split up by the settled pairs of the group.
    /// `befores` and `afters` are in source order, and so are the settled pairs.
    fn between_settled(
        &self,
        befores: &[usize],
        afters: &[usize],
    ) -> Vec<(Vec<usize>, Vec<usize>)> {
        let mut parts = Vec::new();
        let mut befores = befores.iter().copied();
        let mut part = Vec::new();
        for &a in afters {
            if !self.done[a] {
                part.push(a);
            } else if let Some(partner) = self.matches[a]
                && befores.clone().any(|b| b == partner)
            {
                let above = befores.by_ref().take_while(|&b| b != partner);
                let above = above.filter(|&b| !self.taken[b]).collect();
                parts.push((above, std::mem::take(&mut part)));
            }
        }
        parts.push((befores.filter(|&b| !self.taken[b]).collect(), part));
        parts
    }

    /// Pairs each mutant without a partner, in source order, with the first one of `before`
    /// without a partner, in source order, that has the same `fuzzy_key` and `fits` it.
    fn pair_left_overs(&mut self, fits: impl Fn(&Fingerprint, &Fingerprint) -> bool) {
        let mut free: HashMap<MutantId, Vec<usize>> = HashMap::new();
        for b in sorted_by_key(self.before, |f| f.offset).filter(|&b| !self.taken[b]) {
            free.entry(self.before[b].fuzzy_key).or_default().push(b);
        }
        let unmatched: Vec<usize> = sorted_by_key(self.after, |f| f.offset)
            .filter(|&a| !self.done[a])
            .collect();
        for a in unmatched {
            let Some(candidates) = free.get_mut(&self.after[a].fuzzy_key) else {
                continue;
            };
            let after = &self.after[a];
            if let Some(k) = candidates
                .iter()
                .position(|&b| fits(&self.before[b], after))
            {
                let b = candidates.remove(k);
                self.pair(b, a);
            }
        }
    }
}

/// The positions of the mutants of each group, in source order.
fn grouped(fingerprints: &[Fingerprint]) -> HashMap<u64, Vec<usize>> {
    let mut groups: HashMap<u64, Vec<usize>> = HashMap::new();
    for i in sorted_by_key(fingerprints, |f| f.offset) {
        groups.entry(fingerprints[i].group).or_default().push(i);
    }
    groups
}

/// The pairs of a longest common subsequence of two sequences of lengths `n` and `m`, in which
/// item `i` of the first is the same as item `j` of the second if `same(i, j)`.
fn longest_common_subsequence(
    n: usize,
    m: usize,
    same: impl Fn(usize, usize) -> bool,
) -> Vec<(usize, usize)> {
    // Usually little changes, so the start and the end are the same.
    let prefix = (0..n.min(m)).take_while(|&k| same(k, k)).count();
    let suffix = (0..n.min(m) - prefix)
        .take_while(|&k| same(n - 1 - k, m - 1 - k))
        .count();
    let middle = align(n - prefix - suffix, m - prefix - suffix, |i, j| {
        same(prefix + i, prefix + j).then_some(0)
    });
    (0..prefix)
        .map(|k| (k, k))
        .chain(middle.into_iter().map(|(i, j)| (prefix + i, prefix + j)))
        .chain((0..suffix).rev().map(|k| (n - 1 - k, m - 1 - k)))
        .collect()
}

/// Beyond this many cells, [`align`] gives up on the best alignment.
const MAX_ALIGNMENT_CELLS: usize = 1 << 22;

/// The pairs of an alignment of two sequences of lengths `n` and `m` that keeps their order:
/// as many pairs as there can be, and of those the highest total `score`. Item `i` of the first
/// can pair with item `j` of the second if `score(i, j)` is not `None`. Of equally good
/// alignments, the one that pairs earlier items wins.
///
/// For sequences too long for that, it pairs the items that can in order, as far as it gets.
fn align(n: usize, m: usize, score: impl Fn(usize, usize) -> Option<u32>) -> Vec<(usize, usize)> {
    if (n + 1).saturating_mul(m + 1) > MAX_ALIGNMENT_CELLS {
        return (0..n.min(m))
            .filter(|&k| score(k, k).is_some())
            .map(|k| (k, k))
            .collect();
    }
    // `best[i * width + j]` is the best alignment of the first `i` and `j` items, as the
    // number of pairs and their total score.
    let width = m + 1;
    let mut best = vec![(0u32, 0u32); (n + 1) * width];
    let paired = |best: &[(u32, u32)], i: usize, j: usize| {
        let (pairs, total) = best[(i - 1) * width + j - 1];
        score(i - 1, j - 1).map(|score| (pairs + 1, total + score))
    };
    for i in 1..=n {
        for j in 1..=m {
            let skip = best[(i - 1) * width + j].max(best[i * width + j - 1]);
            best[i * width + j] = paired(&best, i, j).map_or(skip, |pair| pair.max(skip));
        }
    }

    // From the end, skipping an item if that is as good, so that earlier items pair.
    let mut pairs = Vec::new();
    let (mut i, mut j) = (n, m);
    while i > 0 && j > 0 {
        let here = best[i * width + j];
        if best[(i - 1) * width + j] == here {
            i -= 1;
        } else if best[i * width + j - 1] == here {
            j -= 1;
        } else {
            debug_assert_eq!(paired(&best, i, j), Some(here));
            pairs.push((i - 1, j - 1));
            i -= 1;
            j -= 1;
        }
    }
    pairs.reverse();
    pairs
}

/// How a place sits in the syntax tree, as bits: 1 if no node spans exactly the mutated code,
/// 2 if it starts or ends inside a token. Usual places are 0. A place only counts for a mutant
/// if it sits the same way: `a + b` in `c + a + b` is no node, and `x > 0` in `max > 0` splits
/// a token, so they do not count for a mutant of the expression `a + b` or `x > 0`.
fn placement(node: &MutatedNode) -> u32 {
    u32::from(node.node_range != node.range) | (u32::from(node.splits_token) << 1)
}

/// The positions of `items`, ordered by `key`. The sort is stable, so items with the same key
/// keep their order.
fn sorted_by_key<T>(items: &[T], key: impl Fn(&T) -> usize) -> impl Iterator<Item = usize> {
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by_key(|&i| key(&items[i]));
    order.into_iter()
}

/// Everything that identifies a mutant but its function.
fn fuzzy_key(path: &str, mutant: &Mutant, node: &MutatedNode) -> Vec<u8> {
    let mut key = Vec::new();
    push_text(&mut key, Some(path));
    push_text(&mut key, Some(&node.node_type));
    push_text(&mut key, Some(&mutant.mutator_name));
    push_text(
        &mut key,
        mutant.replacement.as_deref().map(unix_newlines).as_deref(),
    );
    if mutant.replacement.is_none() {
        // The description is the next best thing to tell mutants at the same place apart.
        push_text(
            &mut key,
            mutant.description.as_deref().map(unix_newlines).as_deref(),
        );
    }
    push_text(&mut key, Some(&unix_newlines(node.text)));
    key
}

fn strict_key(node: &MutatedNode, fuzzy_key: &[u8]) -> Vec<u8> {
    let mut key = Vec::new();
    push_text(
        &mut key,
        node.function.as_deref().map(unix_newlines).as_deref(),
    );
    key.extend_from_slice(fuzzy_key);
    key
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

/// The first 8 bytes of [`hash`], for what is only compared within one file.
fn short_hash(kind: &str, key: &[u8], counts: &[u32]) -> u64 {
    let bytes = hash(kind, key, counts).0;
    u64::from_le_bytes(bytes[..8].try_into().expect("a hash has 32 bytes"))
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
            assert_eq!(match_mutants(&ids, &ids), [Some(0), Some(1)], "{source}");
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
    fn matches_within_a_function_first() {
        // `f` is renamed to `h` and moved below `g`, which has the same mutant and stays as it
        // is. Counting `g`'s mutant among the left-overs would pair `h` with nothing.
        let mutants = [("v > 0", "true"), ("v > 0", "true")];
        let before = fingerprints(
            "a.js",
            "function f(v) { a(v > 0); }\nfunction g(v) { b(v > 0); }",
            &mutants,
        );
        let after = fingerprints(
            "a.js",
            "function g(v) { b(v > 0); }\nfunction h(v) { a(v > 0); }",
            &mutants,
        );

        assert_eq!(match_mutants(&before, &after), [Some(1), Some(0)]);
        assert_eq!(match_mutants(&before, &before), [Some(0), Some(1)]);
    }

    #[test]
    fn matching_pairs_left_overs_in_source_order_and_leaves_extra_mutants_alone() {
        let one = [("v > 0", "true")];
        let two = [("v > 0", "true"), ("v > 0", "true")];
        let before = fingerprints("a.js", "function f(v) { a(v > 0); b(v > 0); }", &two);
        // Both functions are renamed, and a third mutant is new. The order of the report does
        // not decide who is paired.
        let source =
            "function x(v) { a(v > 0); }\nfunction y(v) { b(v > 0); }\nfunction z(v) { c(v > 0); }";
        let mut after = file(source, &[one[0], one[0], one[0]]);
        after.mutants.reverse();
        let after = fingerprint_file("a.js", &after).unwrap();

        assert_eq!(match_mutants(&before, &after), [None, Some(1), Some(0)]);
    }

    #[test]
    fn an_identical_place_inserted_above_does_not_shift_the_matches() {
        let before = fingerprints("a.js", SOURCE, &MUTANTS);
        for (above, expected) in [
            ("function f(v) {\n", [None, Some(0), Some(1), Some(2)]),
            ("  if (v > 0) { a(); }\n", [Some(0), None, Some(1), Some(2)]),
        ] {
            let source = SOURCE.replacen(above, &format!("{above}  if (v > 0) {{ n(); }}\n"), 1);

            let after = fingerprints("a.js", &source, &[MUTANTS[0]; 4]);

            assert_eq!(match_mutants(&before, &after), expected, "after {above:?}");
        }
        // The IDs shift, so they would match the wrong mutants.
        let source = SOURCE.replacen("{\n", "{\n  if (v > 0) { n(); }\n", 1);
        let after = fingerprints("a.js", &source, &[MUTANTS[0]; 4]);
        assert_eq!(after[0].id, before[0].id);
        assert_eq!(after[1].id, before[1].id);
    }

    #[test]
    fn a_mutant_of_a_function_that_is_still_there_stays_out_of_others() {
        let mutants = [("v > 0", "true"), ("v > 0", "true"), ("v < 1", "true")];
        let before = fingerprints(
            "a.js",
            "function f(v) { if (v > 0) a(); }\n\
             function g(v) { if (v > 0) b(); return v < 1; }",
            &mutants,
        );
        // `h` is new and comes first, `f` is renamed, and `g` loses a mutant.
        let after = fingerprints(
            "a.js",
            "function h(v) { if (v > 0) c(); }\n\
             function f2(v) { if (v > 0) a(); }\n\
             function g(v) { return v < 1; }",
            &mutants,
        );

        assert_eq!(match_mutants(&before, &after), [None, Some(0), Some(2)]);
    }

    #[test]
    fn code_moved_to_another_function_keeps_its_match() {
        let mutants = [("v > 0", "true"), ("v > 0", "true")];
        let before = fingerprints(
            "a.js",
            "function f(v) { if (v > 0) a(); }\nfunction g(v) {}",
            &mutants[..1],
        );
        // `f` gets another `v > 0`, with the same ID as the one that moved to `g`.
        let after = fingerprints(
            "a.js",
            "function f(v) { if (v > 0) z(); }\nfunction g(v) { if (v > 0) a(); }",
            &mutants,
        );

        assert_eq!(after[0].id, before[0].id);
        assert_eq!(match_mutants(&before, &after), [None, Some(0)]);
    }

    #[test]
    fn the_rest_of_a_renamed_function_follows_its_other_mutants() {
        let mutants = [("v > 0", "true"), ("v < 1", "true")];
        let before = fingerprints(
            "a.js",
            "function f(v) { a(v > 0); b(); return v < 1; }",
            &mutants,
        );
        // The code on both sides of `v < 1` changed, but `v > 0` shows where `f` went.
        let after = fingerprints(
            "a.js",
            "function f2(v) { a(v > 0); b(); c(); if (v) return v < 1 && w; }",
            &mutants,
        );

        assert_eq!(match_mutants(&before, &after), [Some(0), Some(1)]);
        // Without `v > 0`, nothing ties the two functions together.
        assert_eq!(match_mutants(&before[1..], &after[1..]), [None]);
    }

    #[test]
    fn a_new_function_without_mutants_can_shift_identical_mutants_outside_functions() {
        // Known limitation: the new function ends like the class, so the second call now has the
        // tokens around it that the first one had.
        let two = [("a + b", "a - b"), ("a + b", "a - b")];
        let class = "class G { f(v) { } }\n";
        let calls = "h(a + b);\nh(a + b);\nh(a + b);\n";
        let before = fingerprints("a.js", &format!("{class}{calls}"), &two);
        let source = format!(
            "{class}{}",
            calls.replacen('\n', "\nfunction n() { { } }\n", 1)
        );
        let after = fingerprints("a.js", &source, &two);

        assert_eq!(after[1].context, before[0].context);
        assert_eq!(match_mutants(&before, &after), [None, Some(0)]);
    }

    #[test]
    fn a_deleted_identical_mutant_can_pass_its_history_on() {
        // Known limitation: the first call is deleted and the argument next to the second one
        // changed. Both old mutants are as close to the new one, and the earlier one wins.
        let two = [("v > 0", "true"), ("v > 0", "true")];
        let before = fingerprints(
            "a.js",
            "function f(v) { x(); a(v > 0, b); a(v > 0, c); }",
            &two,
        );
        let after = fingerprints("a.js", "function f(v) { x(); a(v > 0, d); }", &two[..1]);

        assert_eq!(match_mutants(&before, &after), [Some(0)]);
        // If the code next to the one that stays does not change, it keeps its history.
        let after = fingerprints("a.js", "function f(v) { x(); a(v > 0, c); }", &two[..1]);

        assert_eq!(match_mutants(&before, &after), [Some(1)]);
    }

    #[test]
    fn aligns_as_many_pairs_as_possible_then_the_best_ones() {
        // Item 1 of the first pairs best with item 0 of the second, but that leaves one pair.
        let score = |i: usize, j: usize| Some([[0, 0], [5, 0]][i][j]);
        assert_eq!(align(2, 2, score), [(0, 0), (1, 1)]);
        // Of equal pairs, the earlier ones win.
        assert_eq!(align(1, 3, |_, _| Some(0)), [(0, 0)]);
        assert_eq!(
            align(2, 3, |_, j| Some(u32::from(j == 2))),
            [(0, 0), (1, 2)]
        );
        // Items that cannot pair are skipped.
        assert_eq!(
            align(2, 2, |i, j| (i == 1 && j == 0).then_some(0)),
            [(1, 0)]
        );
        assert_eq!(align(0, 3, |_, _| Some(0)), []);
    }

    #[test]
    fn finds_the_longest_common_subsequence() {
        let lcs = |a: &str, b: &str| {
            let (a, b) = (a.as_bytes(), b.as_bytes());
            longest_common_subsequence(a.len(), b.len(), |i, j| a[i] == b[j])
        };

        assert_eq!(lcs("abc", "abc"), [(0, 0), (1, 1), (2, 2)]);
        assert_eq!(lcs("abc", "xabc"), [(0, 1), (1, 2), (2, 3)]);
        assert_eq!(lcs("abcd", "abxcd"), [(0, 0), (1, 1), (2, 3), (3, 4)]);
        assert_eq!(lcs("aXb", "aYb"), [(0, 0), (2, 2)]);
        assert_eq!(lcs("aa", "a"), [(0, 0)]);
        assert_eq!(lcs("", "a"), []);
    }

    #[test]
    fn a_huge_alignment_pairs_in_order() {
        let n = 3000;

        let pairs = align(n, n, |i, j| (i == j && i % 2 == 0).then_some(0));

        assert_eq!(pairs.len(), n / 2);
        assert!(pairs.iter().all(|&(i, j)| i == j));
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
