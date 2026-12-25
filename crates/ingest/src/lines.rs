//! Which lines two sources of a file have in common.

use std::ops::RangeInclusive;

use gix::diff::blob::{Algorithm, Diff, InternedInput};

/// The lines of two sources that a line diff leaves unchanged.
///
/// Lines end at `\n` and are counted from 0. LF and CRLF are the same.
pub(crate) struct Unchanged {
    /// For each line before, which one it is after.
    after: Vec<Option<usize>>,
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
        Self { after: unchanged }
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
}
