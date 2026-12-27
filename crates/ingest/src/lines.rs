//! Which lines two sources of a file have in common, and which blocks of lines moved from one
//! file to another.

use std::collections::{HashMap, HashSet};
use std::ops::RangeInclusive;

use gix::diff::blob::{Algorithm, Diff, InternedInput};

/// The lines of two sources that a line diff leaves unchanged.
///
/// Lines end at `\n` and are counted from 0. LF and CRLF are the same.
pub(crate) struct Unchanged {
    /// For each line before, which one it is after.
    after: Vec<Option<usize>>,
    /// How many lines the source after has.
    lines_after: usize,
}

impl Unchanged {
    /// Compares two sources as `git diff --histogram` does. If they differ in one block of lines,
    /// all lines outside of it are unchanged under two conditions:
    /// - The block has a new line that the source before doesn't have.
    /// - If another new line is a copy of one that the source before has, none of the block's old or
    ///   new lines reads the same as the line right above or below it.
    pub(crate) fn between(before: &str, after: &str) -> Self {
        let mut input = InternedInput::default();
        input.update_before(lines(before));
        input.update_after(lines(after));
        let mut diff = Diff::compute(Algorithm::Histogram, &input);
        diff.postprocess_lines(&input);

        let mut unchanged = vec![None; input.before.len()];
        // Both sources have the unchanged lines in the same order.
        let left = (0..input.before.len()).filter(|&line| !diff.is_removed(line as u32));
        let stayed = (0..input.after.len()).filter(|&line| !diff.is_added(line as u32));
        for (before, after) in left.zip(stayed) {
            unchanged[before] = Some(after);
        }
        Self {
            after: unchanged,
            lines_after: input.after.len(),
        }
    }

    /// Where these lines of the source before start after, if all of them are unchanged and still
    /// follow each other.
    pub(crate) fn after(&self, lines: RangeInclusive<usize>) -> Option<usize> {
        let after = self.after.get(lines)?;
        let start = (*after.first()?)?;
        let together = (start..)
            .zip(after)
            .all(|(line, after)| *after == Some(line));
        together.then_some(start)
    }
}

/// The lines of a file that a change removed from it, or added to it.
pub(crate) struct Changed<'a> {
    lines: Vec<&'a str>,
    /// Whether each of the lines is removed or added.
    changed: Vec<bool>,
}

impl<'a> Changed<'a> {
    /// All lines of a file that only one side has.
    pub(crate) fn all(source: &'a str) -> Self {
        let lines: Vec<&str> = lines(source).collect();
        let changed = vec![true; lines.len()];
        Self { lines, changed }
    }

    /// The lines of the source before that the source after doesn't have. `unchanged` must be of
    /// that source.
    pub(crate) fn removed(before: &'a str, unchanged: &Unchanged) -> Self {
        Self {
            lines: lines(before).collect(),
            changed: unchanged.after.iter().map(Option::is_none).collect(),
        }
    }

    /// The lines of the source after that the source before doesn't have. `unchanged` must be of
    /// that source.
    pub(crate) fn added(after: &'a str, unchanged: &Unchanged) -> Self {
        let mut changed = vec![true; unchanged.lines_after];
        for &line in unchanged.after.iter().flatten() {
            changed[line] = false;
        }
        Self {
            lines: lines(after).collect(),
            changed,
        }
    }
}

/// How many lines a block has to start from. See [`MovedBlocks`].
const SEED: usize = 3;

/// How many letters and digits a block needs, the minimum of `git diff --color-moved`.
const LETTERS_AND_DIGITS: usize = 20;

/// The blocks of lines that moved from one file to another.
///
/// A block is lines that follow each other, removed from one file and added to another. Lines are
/// the same if they only differ in their indentation, and all lines of a block shift by the same
/// width. Blank lines fit any shift.
///
/// - A block grows from [`SEED`] lines that are only once among all removed lines and only once
///   among all added ones, in both directions while the lines are the same.
/// - It needs [`LETTERS_AND_DIGITS`].
/// - A line that is in two blocks belongs to none.
///
/// A block can also be within a file. It is up to the caller whether that is a move.
pub(crate) struct MovedBlocks {
    blocks: Vec<Block>,
    /// The block of each line of each file that lines were removed from.
    from: Vec<Vec<Owner>>,
    /// The same for the files that lines were added to.
    to: Vec<Vec<Owner>>,
}

/// A line of a file, by the positions of both.
type At = (usize, usize);

struct Block {
    /// Its first line, among the removed ones.
    from: At,
    /// Its first line, among the added ones.
    to: At,
    /// How many bytes its indentation grew by.
    shift: isize,
}

#[derive(Clone, Copy, PartialEq)]
enum Owner {
    Nobody,
    One(usize),
    Several,
}

/// Where a range of removed lines is after the move.
pub(crate) struct Target {
    /// The position of the file among those that lines were added to.
    pub file: usize,
    pub first_line: usize,
    /// How many bytes the indentation grew by.
    pub shift: isize,
}

/// [`SEED`] lines without their common indentation: the code of each, and how far it is indented
/// from the first one that isn't blank.
type Seed<'a> = [(&'a str, Option<isize>); SEED];

impl MovedBlocks {
    /// The blocks that are in the `removed` lines of some files and in the `added` lines of some.
    pub(crate) fn between(removed: &[Changed], added: &[Changed]) -> Self {
        // How often each seed is on each side, and where it is first.
        let count = |files| {
            let mut counts: HashMap<Seed, (usize, At)> = HashMap::new();
            for (at, seed) in seeds(files) {
                counts.entry(seed).or_insert((0, at)).0 += 1;
            }
            counts
        };
        let (before, after) = (count(removed), count(added));

        let owners = |files: &[Changed]| -> Vec<Vec<Owner>> {
            let files = files.iter();
            files
                .map(|file| vec![Owner::Nobody; file.lines.len()])
                .collect()
        };
        let mut moved = Self {
            blocks: Vec::new(),
            from: owners(removed),
            to: owners(added),
        };
        // The pairs of lines that a block has grown over. Seeds there would give the same block.
        let mut grown: HashSet<(At, At)> = HashSet::new();
        for (from, seed) in seeds(removed) {
            let (Some(&(1, _)), Some(&(1, to))) = (before.get(&seed), after.get(&seed)) else {
                continue;
            };
            if !grown.contains(&(from, to)) {
                moved.grow(removed, added, (from, to), &mut grown);
            }
        }
        moved
    }

    /// Adds the block around a seed that starts at these lines.
    fn grow(
        &mut self,
        removed: &[Changed],
        added: &[Changed],
        (from, to): (At, At),
        grown: &mut HashSet<(At, At)>,
    ) {
        let (old, new) = (&removed[from.0], &added[to.0]);
        let shift = (0..SEED).find_map(|i| {
            let indentation = |file: &Changed, line: usize| code(file.lines[line]).1;
            Some(indentation(new, to.1 + i)? - indentation(old, from.1 + i)?)
        });
        let shift = shift.expect("a seed has a line that isn't blank");
        let same = |i: usize, j: usize| {
            if !(old.changed.get(i) == Some(&true) && new.changed.get(j) == Some(&true)) {
                return false;
            }
            let ((old, before), (new, after)) = (code(old.lines[i]), code(new.lines[j]));
            old == new && before.zip(after).is_none_or(|(a, b)| b - a == shift)
        };
        let above = (1..=from.1.min(to.1))
            .take_while(|&n| same(from.1 - n, to.1 - n))
            .count();
        let below = (SEED..).take_while(|&n| same(from.1 + n, to.1 + n)).count();
        let (start, end) = ((from.0, from.1 - above), from.1 + SEED + below);
        let to = (to.0, to.1 - above);

        let lines = end - start.1;
        for n in 0..lines {
            grown.insert(((start.0, start.1 + n), (to.0, to.1 + n)));
        }
        let letters_and_digits = old.lines[start.1..end]
            .iter()
            .flat_map(|line| line.chars())
            .filter(|c| c.is_alphanumeric())
            .count();
        if letters_and_digits < LETTERS_AND_DIGITS {
            return;
        }
        let block = self.blocks.len();
        let own = |owner: &mut Owner| {
            *owner = match owner {
                Owner::Nobody => Owner::One(block),
                Owner::One(_) | Owner::Several => Owner::Several,
            };
        };
        self.from[start.0][start.1..end].iter_mut().for_each(own);
        self.to[to.0][to.1..to.1 + lines].iter_mut().for_each(own);
        self.blocks.push(Block {
            from: start,
            to,
            shift,
        });
    }

    /// Where these lines of the file at position `file` of the removed ones are now, if all of
    /// them are in one block.
    pub(crate) fn after(&self, file: usize, lines: RangeInclusive<usize>) -> Option<Target> {
        let owners = &self.from[file];
        let Some(&Owner::One(found)) = owners.get(*lines.start()) else {
            return None;
        };
        let block = &self.blocks[found];
        let to = |line: usize| block.to.1 + (line - block.from.1);
        let all = lines.clone().all(|line| {
            owners.get(line) == Some(&Owner::One(found))
                && self.to[block.to.0][to(line)] == Owner::One(found)
        });
        all.then(|| Target {
            file: block.to.0,
            first_line: to(*lines.start()),
            shift: block.shift,
        })
    }
}

/// The code of a line without its indentation, and how many bytes that has. A blank line has no
/// indentation, so that it fits any.
fn code(line: &str) -> (&str, Option<isize>) {
    let code = line.trim_start_matches([' ', '\t']);
    let indentation = (!code.is_empty()).then(|| (line.len() - code.len()) as isize);
    (code, indentation)
}

/// Every [`SEED`] changed lines that follow each other and aren't all blank, and where they
/// start.
fn seeds<'a>(files: &'a [Changed<'a>]) -> impl Iterator<Item = (At, Seed<'a>)> {
    files.iter().enumerate().flat_map(|(position, file)| {
        let starts = 0..(file.lines.len() + 1).saturating_sub(SEED);
        starts.filter_map(move |start| {
            if file.changed[start..start + SEED].contains(&false) {
                return None;
            }
            let mut seed: Seed = std::array::from_fn(|i| code(file.lines[start + i]));
            let first = seed.iter().find_map(|line| line.1)?;
            for line in &mut seed {
                line.1 = line.1.map(|indentation| indentation - first);
            }
            Some(((position, start), seed))
        })
    })
}

fn lines(source: &str) -> impl Iterator<Item = &str> {
    source
        .split('\n')
        .map(|line| line.strip_suffix('\r').unwrap_or(line))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_lines_again_that_moved() {
        let lines = Unchanged::between("a\nb\nc\nd", "new\na\nb\nother\nd\n");

        let after: Vec<_> = (0..5).map(|line| lines.after(line..=line)).collect();
        assert_eq!(after, [Some(1), Some(2), None, Some(4), None]);
    }

    #[test]
    fn several_lines_are_only_unchanged_together() {
        let lines = Unchanged::between("a\nb\nc", "a\nb\nnew\nc");

        assert_eq!(lines.after(0..=1), Some(0));
        assert_eq!(lines.after(1..=2), None);
        assert_eq!(lines.after(2..=2), Some(3));
    }

    #[test]
    fn line_endings_do_not_matter() {
        let lines = Unchanged::between("a\nb\n", "a\r\nnew\r\nb\n");

        assert_eq!(lines.after(0..=0), Some(0));
        assert_eq!(lines.after(1..=2), Some(2));
    }

    #[test]
    fn lines_outside_of_the_source_are_not_unchanged() {
        let lines = Unchanged::between("", "a");

        assert_eq!(lines.after(0..=0), None);
        assert_eq!(lines.after(7..=9), None);
    }

    #[test]
    fn tells_removed_and_added_lines_apart() {
        let (before, after) = ("a\nb\nc", "a\nnew\nc\nd");
        let lines = Unchanged::between(before, after);

        assert_eq!(
            Changed::removed(before, &lines).changed,
            [false, true, false]
        );
        assert_eq!(
            Changed::added(after, &lines).changed,
            [false, true, false, true]
        );
    }

    /// Where each line of the `removed` files is in the `added` ones, as file, line and shift.
    fn moves(removed: &[&str], added: &[&str]) -> Vec<Vec<Option<(usize, usize, isize)>>> {
        let old: Vec<Changed> = removed.iter().map(|source| Changed::all(source)).collect();
        let new: Vec<Changed> = added.iter().map(|source| Changed::all(source)).collect();
        let blocks = MovedBlocks::between(&old, &new);
        let files = old.iter().enumerate();
        files
            .map(|(file, changed)| {
                (0..changed.lines.len())
                    .map(|line| {
                        let to = blocks.after(file, line..=line)?;
                        Some((to.file, to.first_line, to.shift))
                    })
                    .collect()
            })
            .collect()
    }

    /// The same for one file, without the shifts.
    fn lines_to(removed: &str, added: &str) -> Vec<Option<usize>> {
        let moved = moves(&[removed], &[added]).remove(0);
        let lines = moved.into_iter();
        lines.map(|to| to.map(|(_, line, _)| line)).collect()
    }

    const BLOCK: &str = "firstCall();\nsecondCall();\nthirdCall();";

    #[test]
    fn a_block_moves_with_another_indentation() {
        let block = "if (one) {\n  twoThree();\n\n  fourFive();\n}";
        let indented = "new();\n    if (one) {\n      twoThree();\n  \n      fourFive();\n    }";

        let moved = moves(&[block], &[indented]);

        let expected: Vec<_> = (1..=5).map(|line| Some((0, line, 4))).collect();
        assert_eq!(moved, [expected]);
        // And back.
        let back = moves(&[indented], &[block]);
        assert_eq!(back[0][0], None);
        assert_eq!(back[0][1], Some((0, 0, -4)));
    }

    #[test]
    fn all_lines_of_a_block_shift_by_the_same_width() {
        let added = "  firstCall();\n  secondCall();\n  thirdCall();\n    fourthCall();";

        let found = lines_to(&format!("{BLOCK}\nfourthCall();"), added);

        assert_eq!(found, [Some(0), Some(1), Some(2), None]);
    }

    #[test]
    fn a_block_needs_three_lines_and_twenty_letters_and_digits() {
        assert_eq!(lines_to(BLOCK, BLOCK), [Some(0), Some(1), Some(2)]);
        assert_eq!(
            lines_to(
                "aVeryLongName();\nanotherName();",
                "aVeryLongName();\nanotherName();"
            ),
            [None, None]
        );
        // 19 and 20 of them.
        let short = "abcdefg();\nhijklm();\nnopqrs();";
        assert_eq!(lines_to(short, short), [None; 3]);
        let long = "abcdefg();\nhijklm();\nnopqrst();";
        assert_eq!(lines_to(long, long), [Some(0), Some(1), Some(2)]);
    }

    #[test]
    fn a_block_that_is_in_two_places_belongs_to_neither() {
        let twice = format!("{BLOCK}\nother();\n    {}", BLOCK.replace('\n', "\n    "));

        assert_eq!(lines_to(BLOCK, &twice), [None; 3]);
        assert!(lines_to(&twice, BLOCK).iter().all(Option::is_none));
        // Also if the two places are in two files.
        assert_eq!(moves(&[BLOCK], &[BLOCK, BLOCK]), [vec![None; 3]]);
    }

    #[test]
    fn a_line_in_two_blocks_belongs_to_none() {
        // `shared();` follows both halves, and both are added with it.
        let removed = format!("{BLOCK}\nshared();\nfourthCall();\nfifthCall();\nsixthCall();");
        let first = format!("{BLOCK}\nshared();");
        let second = "shared();\nfourthCall();\nfifthCall();\nsixthCall();";

        let moved = moves(&[&removed], &[&first, second]);

        let to: Vec<_> = moved[0].iter().map(|to| to.map(|to| to.0)).collect();
        assert_eq!(
            to,
            [Some(0), Some(0), Some(0), None, Some(1), Some(1), Some(1)]
        );
    }

    #[test]
    fn only_changed_lines_are_in_a_block() {
        let before = format!("{BLOCK}\nstays();");
        let after = "stays();";
        let lines = Unchanged::between(&before, after);
        let removed = Changed::removed(&before, &lines);

        let blocks = MovedBlocks::between(&[removed], &[Changed::all(&before)]);

        assert!(blocks.after(0, 0..=2).is_some());
        assert!(blocks.after(0, 3..=3).is_none());
        assert!(blocks.after(0, 0..=3).is_none());
    }
}
