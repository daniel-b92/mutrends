//! Matches the mutants of two reports of the same project, as the stability test (task 5 of the
//! roadmap) needs.
//!
//! ```text
//! cargo run --release --example match_reports -- BEFORE.json AFTER.json [DIFF]
//! ```
//!
//! The reports' keys must be relative to the repository root. Mutants in a file that only one
//! report has (added, deleted, renamed or moved) cannot match, so they are counted apart. So are
//! those in a file of an unsupported type, such as `App.vue`. Each such file is listed. A mutant
//! outside its file's source is an error, since the report or `locate` must be wrong.
//!
//! `DIFF` is optional: the output of
//!
//! ```text
//! env -u GIT_DIFF_OPTS git diff --histogram --indent-heuristic -U1 --no-relative --src-prefix=a/ \
//!     --dst-prefix=b/ --no-renames --no-color --no-ext-diff --no-textconv --text BEFORE AFTER
//! ```
//!
//! With it, the mutants that stay unmatched are split into those inside a changed hunk, which are
//! expected, and those outside every hunk, which are listed one by one: each of them is worth a
//! look. Without `--histogram`, git can take other lines for unchanged than `match_files` does. With
//! it, that is rare, but still possible if many lines repeat. The same goes for `-U0`: git then cuts
//! off the common end of both files before it compares them, and can place a hunk near that cut on
//! other lines than `match_files` does. More unchanged lines than with `-U1` do no harm.
//! `GIT_DIFF_OPTS` would override the number.
//!
//! The other options override the user's git config and attributes: without the indent heuristic,
//! git can place a hunk on other lines, too, and paths need their prefixes and must be relative to
//! the repository root. With colors, an external diff, a text conversion or a file that git takes for
//! binary, the hunks would be missing or have other lines.
//!
//! A listed mutant has the line and column of the report. Git counts other lines if the file has a
//! carriage return without `\n`, U+2028 or U+2029.

use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::num::NonZeroU32;
use std::process::ExitCode;

use mutrends_ingest::fingerprint::{Fingerprint, fingerprint_file};
use mutrends_ingest::locate::{LocateError, line_starts};
use mutrends_ingest::matching::{Mutants, Source, match_files};
use mutrends_ingest::report::{FileResult, Mutant, Report};

/// Its git command is also in the module docs and in `tools/stability-test/measure.sh`. Keep
/// the three in sync.
const USAGE: &str = "usage: match_reports BEFORE.json AFTER.json [DIFF]
       DIFF: output of `env -u GIT_DIFF_OPTS git diff --histogram --indent-heuristic -U1 \
--no-relative --src-prefix=a/ --dst-prefix=b/ --no-renames --no-color --no-ext-diff --no-textconv \
--text BEFORE AFTER`";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (before, after, diff) = match args.as_slice() {
        [before, after] => (before, after, None),
        [before, after, diff] => (before, after, Some(diff)),
        _ => {
            eprintln!("{USAGE}");
            return ExitCode::from(2);
        }
    };
    let before = read_report(before);
    let after = read_report(after);
    let diff = diff.map(|path| std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}")));
    let hunks = diff.map(parse_diff);

    let comparison = compare(&before, &after, hunks.as_ref());
    comparison
        .totals
        .print(hunks.is_some(), comparison.outside.len());
    for line in comparison.skipped.iter().chain(&comparison.outside) {
        println!("{line}");
    }
    ExitCode::SUCCESS
}

struct Comparison {
    totals: Totals,
    /// One line per file of an unsupported type.
    skipped: Vec<String>,
    /// The unmatched mutants outside every hunk.
    outside: Vec<String>,
}

fn compare(
    before: &Report,
    after: &Report,
    hunks: Option<&BTreeMap<String, FileHunks>>,
) -> Comparison {
    let mut totals = Totals::default();
    let mut skipped = Vec::new();
    let mut misses_outside = Vec::new();
    let paths: BTreeSet<&String> = before.files.keys().chain(after.files.keys()).collect();
    for path in paths {
        let old = before.files.get(path);
        let new = after.files.get(path);
        let count = |file: Option<&FileResult>| file.map_or(0, |file| file.mutants.len());
        totals.before += count(old);
        totals.after += count(new);
        let fingerprints = |report: &str, file: Option<&FileResult>| {
            let fingerprints = file.map(|file| fingerprint_file(path, file)).transpose();
            match fingerprints {
                Ok(fingerprints) => Ok(fingerprints.unwrap_or_default()),
                Err(error @ LocateError::UnsupportedFileType(_)) => Err(error),
                // Skipping the file would hide a bug: the rates leave out skipped files.
                Err(error) => panic!("{path} in the {report} report: {error}"),
            }
        };
        let (old_fp, new_fp) = match (fingerprints("old", old), fingerprints("new", new)) {
            (Ok(old_fp), Ok(new_fp)) => (old_fp, new_fp),
            // The type only depends on the path, so the error is the same for both reports.
            (Err(error), _) | (_, Err(error)) => {
                totals.skipped_before += count(old);
                totals.skipped_after += count(new);
                skipped.push(format!("skipped {path}: {error}"));
                continue;
            }
        };
        if old.is_none() || new.is_none() {
            totals.only_before += old_fp.len();
            totals.only_after += new_fp.len();
            continue;
        }
        let (old, new) = (old.unwrap(), new.unwrap());

        let matches = matches(path, (old, &old_fp), (new, &new_fp));
        let mut taken = vec![false; old_fp.len()];
        for (j, matched) in matches.iter().enumerate() {
            match *matched {
                Some(i) => {
                    taken[i] = true;
                    if old_fp[i].id == new_fp[j].id {
                        totals.same_id += 1;
                    } else {
                        totals.other_id += 1;
                    }
                }
                None => totals.added += 1,
            }
        }
        totals.removed += taken.iter().filter(|&&t| !t).count();

        // How often would following the `id` alone disagree with the matches?
        let old_by_id: HashMap<_, _> = old_fp.iter().enumerate().map(|(i, f)| (f.id, i)).collect();
        for (j, f) in new_fp.iter().enumerate() {
            if old_by_id.get(&f.id).copied() != matches[j] && old_by_id.contains_key(&f.id) {
                totals.id_disagrees += 1;
            }
        }

        let Some(hunks) = hunks else { continue };
        let file_hunks = hunks.get(path.as_str());
        let lines = [old, new].map(|file| Lines::new(&file.source));
        let mut check = |side: Side, file: &FileResult, index: usize| {
            let mutant = &file.mutants[index];
            let ranges = file_hunks.map(|h| match side {
                Side::Removed => &h.old,
                Side::Added => &h.new,
            });
            let lines = &lines[side as usize];
            let first = lines.git_line(mutant.location.start.line);
            let last = lines.git_line(mutant.location.end.line);
            if ranges.is_some_and(|ranges| touches(ranges, first, last)) {
                match side {
                    Side::Removed => totals.removed_inside += 1,
                    Side::Added => totals.added_inside += 1,
                }
            } else {
                misses_outside.push(describe(side, path, lines, mutant));
            }
        };
        for (i, _) in taken.iter().enumerate().filter(|(_, t)| !**t) {
            check(Side::Removed, old, i);
        }
        for (j, _) in matches.iter().enumerate().filter(|(_, m)| m.is_none()) {
            check(Side::Added, new, j);
        }
    }

    Comparison {
        totals,
        skipped,
        outside: misses_outside,
    }
}

/// For each mutant of the new file, the position of its partner in the old one.
fn matches(
    path: &str,
    old: (&FileResult, &[Fingerprint]),
    new: (&FileResult, &[Fingerprint]),
) -> Vec<Option<usize>> {
    let sources = [old, new].map(|(file, _)| Source::new(&file.source));
    let mutants = |source, fingerprints| {
        let mutants = Mutants {
            source,
            fingerprints,
        };
        BTreeMap::from([(path, mutants)])
    };
    let (before, after) = (mutants(&sources[0], old.1), mutants(&sources[1], new.1));
    let found = match_files(&before, &after, None).remove(path);
    let found = found.expect("the partners of each file after").into_iter();
    found
        .map(|partner| partner.map(|partner| partner.position))
        .collect()
}

fn read_report(path: &str) -> Report {
    let json = std::fs::read(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    Report::from_json(&json).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[derive(Default)]
struct Totals {
    before: usize,
    after: usize,
    same_id: usize,
    other_id: usize,
    removed: usize,
    added: usize,
    /// Mutants in a file that only the old report has: deleted, renamed or moved. Without those in
    /// a skipped file.
    only_before: usize,
    /// Mutants in a file that only the new report has: added, renamed or moved. Without those in a
    /// skipped file.
    only_after: usize,
    /// Mutants of the old report in a file of an unsupported type.
    skipped_before: usize,
    /// Mutants of the new report in a file of an unsupported type.
    skipped_after: usize,
    id_disagrees: usize,
    removed_inside: usize,
    added_inside: usize,
}

impl Totals {
    fn print(&self, with_hunks: bool, outside: usize) {
        let matched = self.same_id + self.other_id;
        println!("mutants before:              {}", self.before);
        println!("mutants after:               {}", self.after);
        println!(
            "matched:                     {matched} ({} of before, {} of after)",
            percent(matched, self.before),
            percent(matched, self.after)
        );
        println!("  with the same id:          {}", self.same_id);
        println!("  with another id:           {}", self.other_id);
        println!("removed (in both files):     {}", self.removed);
        println!("added (in both files):       {}", self.added);
        // The path is part of the fingerprint, so only files at the same path can match: this
        // rate is the one that tells whether the fingerprints are good.
        println!(
            "matched at the same path:    {} of before, {} of after",
            percent(
                matched,
                self.before - self.only_before - self.skipped_before
            ),
            percent(matched, self.after - self.only_after - self.skipped_after)
        );
        println!("in a file only before:       {}", self.only_before);
        println!("in a file only after:        {}", self.only_after);
        println!("in a skipped file before:    {}", self.skipped_before);
        println!("in a skipped file after:     {}", self.skipped_after);
        println!("id alone would differ:       {}", self.id_disagrees);
        if with_hunks {
            println!("removed inside a hunk:       {}", self.removed_inside);
            println!("added inside a hunk:         {}", self.added_inside);
            println!("unmatched outside the hunks: {outside}");
        }
    }
}

/// `n` as a share of `of`, or `n/a` if there is nothing to compare: 100% would look like a perfect
/// result.
fn percent(n: usize, of: usize) -> String {
    if of == 0 {
        "n/a".to_owned()
    } else {
        format!("{:.2}%", 100.0 * n as f64 / of as f64)
    }
}

#[derive(Clone, Copy)]
enum Side {
    Removed,
    Added,
}

fn describe(side: Side, path: &str, lines: &Lines, mutant: &Mutant) -> String {
    let start = mutant.location.start;
    let line: String = lines.text(start.line).chars().take(100).collect();
    let side = match side {
        Side::Removed => "removed",
        Side::Added => "added",
    };
    format!(
        "{side} {path}:{}:{} {} -> {:?}\n    {line}",
        start.line,
        start.column,
        mutant.mutator_name,
        mutant.replacement.as_deref().unwrap_or("")
    )
}

/// The lines of a source, as the report counts them and as git does. A report also ends a line at
/// a carriage return without `\n` and at U+2028 and U+2029, also inside a string.
struct Lines<'a> {
    source: &'a str,
    /// Where each line of the report starts.
    report: Vec<usize>,
    /// Where each line of git starts.
    git: Vec<usize>,
}

impl<'a> Lines<'a> {
    fn new(source: &'a str) -> Self {
        let after_line_feeds = source.match_indices('\n').map(|(at, _)| at + 1);
        Self {
            source,
            report: line_starts(source),
            git: std::iter::once(0).chain(after_line_feeds).collect(),
        }
    }

    /// The number that git gives the line with line `line` of the report. The source must have
    /// that line, as it has for every mutant with a fingerprint.
    fn git_line(&self, line: NonZeroU32) -> u32 {
        let start = self.report[line.get() as usize - 1];
        self.git.partition_point(|&at| at <= start) as u32
    }

    /// The code on a line of the report, without the whitespace around it.
    fn text(&self, line: NonZeroU32) -> &'a str {
        let line = line.get() as usize - 1;
        let end = self.report.get(line + 1).copied();
        self.source[self.report[line]..end.unwrap_or(self.source.len())].trim()
    }
}

/// The changed line ranges of one file, as `(start, count)` on each side. As in a hunk header of
/// `git diff -U0`, a range without lines starts at the line before it.
#[derive(Default)]
struct FileHunks {
    old: Vec<(u32, u32)>,
    new: Vec<(u32, u32)>,
}

/// Parses the `git diff` in the docs of this example, keyed by path.
///
/// Lines count as changed by their `-` or `+`, not by the hunk header, which includes the unchanged
/// lines around them. So each block of changed lines is a hunk of its own here. The changed lines
/// can have any encoding, since git copies their bytes.
fn parse_diff(diff: impl AsRef<[u8]>) -> BTreeMap<String, FileHunks> {
    let diff = String::from_utf8_lossy(diff.as_ref());
    let mut files: BTreeMap<String, FileHunks> = BTreeMap::new();
    let mut old_path = None;
    let mut current = None;
    // How many old and new lines of the hunk are left. They can look like headers.
    let (mut old_left, mut new_left) = (0u32, 0u32);
    // The numbers of the next old and new line.
    let (mut old_line, mut new_line) = (0u32, 0u32);
    // Whether the line before is a changed one of the same hunk.
    let mut in_block = false;
    for line in diff.lines() {
        if old_left > 0 || new_left > 0 {
            let (old, new) = match line.bytes().next() {
                Some(b'-') => (1, 0),
                Some(b'+') => (0, 1),
                // `\ No newline at end of file` doesn't count.
                Some(b'\\') => continue,
                // Unchanged, so on both sides. An empty line has no space before it with
                // `diff.suppressBlankEmpty`.
                _ => (1, 1),
            };
            let changed = old != new;
            if changed && let Some(path) = &current {
                let hunks: &mut FileHunks = files.entry(String::clone(path)).or_default();
                if !in_block {
                    hunks.old.push((old_line - 1, 0));
                    hunks.new.push((new_line - 1, 0));
                }
                let (ranges, at) = if old == 1 {
                    (&mut hunks.old, old_line)
                } else {
                    (&mut hunks.new, new_line)
                };
                let range = ranges.last_mut().expect("the range of this block");
                if range.1 == 0 {
                    range.0 = at;
                }
                range.1 += 1;
            }
            in_block = changed;
            old_line += old;
            new_line += new;
            old_left = old_left.saturating_sub(old);
            new_left = new_left.saturating_sub(new);
        } else if let Some(path) = line.strip_prefix("--- ") {
            old_path = strip_side(path, "a/");
        } else if let Some(path) = line.strip_prefix("+++ ") {
            // A deleted file only has an old path, an added one only a new one.
            current = strip_side(path, "b/").or_else(|| old_path.take());
        } else if let Some(header) = line.strip_prefix("@@ ") {
            let Some((old, new)) = parse_hunk_header(header) else {
                continue;
            };
            (old_left, new_left) = (old.1, new.1);
            // A side without lines has the number of the line before it.
            let first = |(start, count): (u32, u32)| if count == 0 { start + 1 } else { start };
            (old_line, new_line) = (first(old), first(new));
            in_block = false;
        }
    }
    files
}

/// The path in a `---` or `+++` line without the prefix of its side, or `None` if the file doesn't
/// exist there.
///
/// Another prefix is an error (`diff.noprefix`, `diff.mnemonicPrefix`): without its hunks, all
/// unmatched mutants of the file would count as outside of them.
fn strip_side(path: &str, prefix: &str) -> Option<String> {
    let path = unquote(path);
    let stripped = path.strip_prefix(prefix);
    assert!(
        stripped.is_some() || path == "/dev/null",
        "the path {path:?} in the diff doesn't start with {prefix:?}\n{USAGE}"
    );
    stripped.map(str::to_owned)
}

/// The path that git means by the rest of a `---` or `+++` line.
///
/// Git puts a tab after a path with a space. It quotes a path with `"`, `\`, control characters
/// or, unless `core.quotePath` is off, non-ASCII bytes, and escapes them as C does, such as
/// `"b/\303\244.js"` for `b/ä.js`.
fn unquote(path: &str) -> Cow<'_, str> {
    // A path with a tab of its own is quoted.
    let path = path.strip_suffix('\t').unwrap_or(path);
    let Some(quoted) = path.strip_prefix('"').and_then(|p| p.strip_suffix('"')) else {
        return Cow::Borrowed(path);
    };
    let mut bytes = Vec::with_capacity(quoted.len());
    let mut rest = quoted.bytes();
    while let Some(byte) = rest.next() {
        if byte != b'\\' {
            bytes.push(byte);
            continue;
        }
        let octal = |byte: Option<u8>| byte.filter(|b| (b'0'..=b'7').contains(b)).map(|b| b - b'0');
        let escaped = match rest.next() {
            Some(b'a') => Some(0x07),
            Some(b'b') => Some(0x08),
            Some(b't') => Some(b'\t'),
            Some(b'n') => Some(b'\n'),
            Some(b'v') => Some(0x0B),
            Some(b'f') => Some(0x0C),
            Some(b'r') => Some(b'\r'),
            Some(byte @ (b'"' | b'\\')) => Some(byte),
            // A byte as three octal digits.
            first => (|| {
                let value = u16::from(octal(first)?) << 6
                    | u16::from(octal(rest.next())?) << 3
                    | u16::from(octal(rest.next())?);
                u8::try_from(value).ok()
            })(),
        };
        bytes.push(escaped.unwrap_or_else(|| panic!("invalid escape in the path {path}")));
    }
    // A report has U+FFFD for bytes that are no UTF-8, too.
    Cow::Owned(String::from_utf8_lossy(&bytes).into_owned())
}

/// Parses `-a,b +c,d @@ ...`, where a missing count means 1.
fn parse_hunk_header(header: &str) -> Option<((u32, u32), (u32, u32))> {
    let mut parts = header.split_whitespace();
    let range = |part: &str| -> Option<(u32, u32)> {
        let (start, count) = part.split_once(',').unwrap_or((part, "1"));
        Some((start.parse().ok()?, count.parse().ok()?))
    };
    let old = range(parts.next()?.strip_prefix('-')?)?;
    let new = range(parts.next()?.strip_prefix('+')?)?;
    Some((old, new))
}

/// Whether a hunk changes a line of a mutant from line `first` to line `last`, or inserts or deletes
/// lines inside it.
fn touches(ranges: &[(u32, u32)], first: u32, last: u32) -> bool {
    ranges.iter().any(|&(start, count)| {
        if count == 0 {
            // Lines were inserted or deleted right after line `start`.
            first <= start && start < last
        } else {
            start <= last && first < start + count
        }
    })
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn changed_lines_that_look_like_headers_are_no_headers() {
        let diff = "\
diff --git a/a.js b/a.js
index 1111111..2222222 100644
--- a/a.js
+++ b/a.js
@@ -2 +2 @@ function f() {
--- i;
+++ i;
@@ -5,2 +4,0 @@ function f() {
-@@ -1 +1 @@
--- a/c.js
@@ -9 +7 @@ function f() {
-old
\\ No newline at end of file
+++ b/c.js
\\ No newline at end of file
diff --git a/b.js b/b.js
deleted file mode 100644
index 3333333..0000000
--- a/b.js
+++ /dev/null
@@ -1 +0,0 @@
-b();
";

        let files = parse_diff(diff);

        let hunks: Vec<_> = files
            .iter()
            .map(|(path, hunks)| (path.as_str(), hunks.old.as_slice(), hunks.new.as_slice()))
            .collect();
        assert_eq!(
            hunks,
            [
                (
                    "a.js",
                    &[(2, 1), (5, 2), (9, 1)][..],
                    &[(2, 1), (4, 0), (7, 1)][..]
                ),
                ("b.js", &[(1, 1)][..], &[(0, 0)][..]),
            ]
        );
    }

    #[test]
    fn unchanged_lines_are_in_no_hunk() {
        // The second unchanged line is empty, with `diff.suppressBlankEmpty`.
        let diff = "\
--- a/a.js
+++ b/a.js
@@ -2,4 +2,4 @@
-a();
+b();
 same();

-c();
+d();
@@ -10 +10 @@
-e();
+f();
--- a/b.js
+++ b/b.js
@@ -1 +1 @@
-g();
+h();
";

        let files = parse_diff(diff);

        assert_eq!(files["a.js"].old, [(2, 1), (5, 1), (10, 1)]);
        assert_eq!(files["a.js"].new, [(2, 1), (5, 1), (10, 1)]);
        assert_eq!(files["b.js"].old, [(1, 1)]);
    }

    #[test]
    fn added_and_removed_lines_are_next_to_a_line_of_the_other_side() {
        let diff = "\
--- a/a.js
+++ b/a.js
@@ -4,2 +4,4 @@
 a();
+b();
+c();
 d();
@@ -8,4 +10,2 @@
 e();
-f();
-g();
 h();
";

        let files = parse_diff(diff);

        // The same as in the headers with `-U0`: `-4,0 +5,2` and `-9,2 +10,0`.
        assert_eq!(files["a.js"].old, [(4, 0), (9, 2)]);
        assert_eq!(files["a.js"].new, [(5, 2), (10, 0)]);
    }

    #[test]
    fn changed_lines_can_have_any_encoding() {
        // `// café` in Latin-1.
        let diff =
            b"--- a/a.js\n+++ b/a.js\n@@ -1 +1 @@\n-// caf\xE9\n+// tea\n@@ -5 +5 @@\n-a\n+b\n";

        let files = parse_diff(diff);

        assert_eq!(files["a.js"].old, [(1, 1), (5, 1)]);
        assert_eq!(files["a.js"].new, [(1, 1), (5, 1)]);
    }

    #[test]
    fn paths_with_spaces_or_escapes_are_found() {
        // As git writes them for `a b.js`, `ä.js`, `ä b.js` and `q"\<tab>.js`, and for a new file
        // `c d.js`.
        let diff = concat!(
            "--- a/a b.js\t\n+++ b/a b.js\t\n@@ -1 +1 @@\n-a\n+b\n",
            "--- \"a/\\303\\244.js\"\n+++ \"b/\\303\\244.js\"\n@@ -2 +2 @@\n-a\n+b\n",
            "--- \"a/\\303\\244 b.js\"\t\n+++ \"b/\\303\\244 b.js\"\t\n@@ -3 +3 @@\n-a\n+b\n",
            "--- \"a/q\\\"\\\\\\t.js\"\n+++ \"b/q\\\"\\\\\\t.js\"\n@@ -4 +4 @@\n-a\n+b\n",
            "--- /dev/null\n+++ b/c d.js\t\n@@ -0,0 +1 @@\n+a\n",
        );

        let files = parse_diff(diff);

        let hunks: Vec<_> = files
            .iter()
            .map(|(path, hunks)| (path.as_str(), hunks.new[0].0))
            .collect();
        assert_eq!(
            hunks,
            [
                ("a b.js", 1),
                ("c d.js", 1),
                ("q\"\\\t.js", 4),
                ("ä b.js", 3),
                ("ä.js", 2),
            ]
        );
    }

    /// A report with one mutant per `(path, source, line)`, which replaces the `1 > 0` there.
    fn report(files: &[(&str, &str, u32)]) -> Report {
        let files: serde_json::Map<_, _> = files
            .iter()
            .map(|&(path, source, line)| {
                let text = line_starts(source)[line as usize - 1];
                let column = source[text..].find("1 > 0").unwrap() + 1;
                let file = json!({
                    "language": "javascript",
                    "source": source,
                    "mutants": [{
                        "id": "1",
                        "mutatorName": "EqualityOperator",
                        "replacement": "1 < 0",
                        "location": {
                            "start": { "line": line, "column": column },
                            "end": { "line": line, "column": column + 5 }
                        },
                        "status": "Survived"
                    }]
                });
                (path.to_owned(), file)
            })
            .collect();
        let report = json!({ "schemaVersion": "2", "files": files });
        Report::from_json(report.to_string().as_bytes()).unwrap()
    }

    #[test]
    fn lines_are_compared_as_git_counts_them() {
        for end in ["\r", "\u{2028}", "\u{2029}"] {
            // Git has the `1 > 0` on line 2, the report on line 3.
            let before = format!("const s = 'x{end}y';\nt(1 > 0);\nu();\n");
            let after = before.replace("t(", "other(");
            let before = report(&[("a.js", &before, 3)]);
            let after = report(&[("a.js", &after, 3)]);
            let diff =
                |line| format!("--- a/a.js\n+++ b/a.js\n@@ -{line} +{line} @@\n-t\n+other\n");

            let changed = diff(2);
            let comparison = compare(&before, &after, Some(&parse_diff(&changed)));
            assert_eq!(comparison.totals.removed_inside, 1, "{end:?}");
            assert_eq!(comparison.totals.added_inside, 1, "{end:?}");
            assert!(comparison.outside.is_empty(), "{end:?}");

            // Line 3 of git is below the mutant, though the report's number of it is 3.
            let below = diff(3);
            let comparison = compare(&before, &after, Some(&parse_diff(&below)));
            assert_eq!(
                comparison.outside,
                [
                    "removed a.js:3:3 EqualityOperator -> \"1 < 0\"\n    t(1 > 0);",
                    "added a.js:3:7 EqualityOperator -> \"1 < 0\"\n    other(1 > 0);",
                ],
                "{end:?}"
            );
        }
    }

    #[test]
    fn files_of_an_unsupported_type_are_skipped() {
        let before = report(&[
            ("App.vue", "1 > 0", 1),
            ("a.js", "1 > 0", 1),
            ("gone.vue", "1 > 0", 1),
        ]);
        let after = report(&[("App.vue", "1 > 0", 1), ("a.js", "1 > 0", 1)]);

        let comparison = compare(&before, &after, None);

        let totals = comparison.totals;
        assert_eq!((totals.before, totals.after), (3, 2));
        assert_eq!((totals.skipped_before, totals.skipped_after), (2, 1));
        assert_eq!((totals.only_before, totals.only_after), (0, 0));
        assert_eq!(totals.same_id, 1);
        let skipped: Vec<_> = comparison
            .skipped
            .iter()
            .map(|line| line.split_once(" (").unwrap().0)
            .collect();
        assert_eq!(
            skipped,
            [
                r#"skipped App.vue: unsupported file type: "App.vue""#,
                r#"skipped gone.vue: unsupported file type: "gone.vue""#,
            ]
        );
    }

    #[test]
    fn a_share_of_nothing_is_no_perfect_result() {
        assert_eq!(percent(0, 0), "n/a");
        assert_eq!(percent(0, 3), "0.00%");
        assert_eq!(percent(2, 3), "66.67%");
        assert_eq!(percent(3, 3), "100.00%");
    }

    #[test]
    #[should_panic(expected = "a.js in the new report: ")]
    fn mutants_outside_the_source_are_an_error() {
        let before = report(&[("a.js", "\n1 > 0", 2)]);
        let mut after = report(&[("a.js", "\n1 > 0", 2)]);
        after.files.get_mut("a.js").unwrap().source = "1 > 0".to_owned();

        compare(&before, &after, None);
    }

    #[test]
    #[should_panic(expected = r#"the path "a.js" in the diff doesn't start with "a/""#)]
    fn paths_without_prefix_are_an_error() {
        parse_diff("--- a.js\n+++ a.js\n@@ -1 +1 @@\n-a();\n+b();\n");
    }
}
