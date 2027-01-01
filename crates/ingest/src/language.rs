//! What differs between the languages: the grammar, how the locations of a report count, and the
//! names of the functions around the code. [`crate::locate`] does the rest for all of them.
//!
//! A new language needs a grammar, an implementation of [`Language`] and its extensions in
//! [`for_path`].

mod csharp;
mod javascript;

use std::fmt::Debug;

use tree_sitter::{Node, Tree};

use crate::locate::LocateError;

pub(crate) use csharp::CSharp;
pub(crate) use javascript::Ecmascript;

/// A language whose mutants can be located. All of this decides stored mutant IDs.
pub(crate) trait Language: Debug + Sync {
    fn grammar(&self) -> tree_sitter::Language;

    /// Whether `c` ends a line, as the locations of a report count lines. A `\r\n` is one end.
    fn is_line_terminator(&self, c: char) -> bool;

    /// Fails if the locations of a report can't be found in this source.
    fn check_locations(&self, _source: &str, _tree: &Tree) -> Result<(), LocateError> {
        Ok(())
    }

    /// Whether `node` is a function, or something else that encloses code like one.
    fn is_function(&self, node: Node) -> bool;

    /// The part that `node` adds to the qualified name of the code in it, if it has a name.
    fn name(&self, source: &str, node: Node) -> Option<String>;

    /// The name for a `function` without one, taken from the call it is passed to. Only asked
    /// outside named functions.
    fn call_assigned_name(&self, source: &str, function: Node) -> Option<String>;

    /// Whether the name of `node` is only one for the code inside it, not for `node` itself.
    fn names_only_its_content(&self, _node: Node) -> bool {
        false
    }
}

/// The language of the file at `path`, by its extension.
pub(crate) fn for_path(path: &str) -> Option<&'static dyn Language> {
    let (_, extension) = path.rsplit_once('.')?;
    Some(match extension.to_ascii_lowercase().as_str() {
        "js" | "jsx" | "mjs" | "cjs" => &Ecmascript::Js,
        "ts" | "mts" | "cts" => &Ecmascript::Ts,
        "tsx" => &Ecmascript::Tsx,
        "cs" => &CSharp,
        _ => return None,
    })
}

/// The code of `node` without the whitespace and comments between its tokens, so that
/// `module.exports\n  .f` is `module.exports.f`. Whitespace inside a token, as in a string, is
/// kept.
fn tokens(source: &str, node: Node) -> String {
    joined_tokens(source, node, false)
}

/// Like [`tokens`], but with one space between two words, such as those of `int a`.
fn spaced_tokens(source: &str, node: Node) -> String {
    joined_tokens(source, node, true)
}

fn joined_tokens(source: &str, node: Node, space_words: bool) -> String {
    let is_word = |c: char| c.is_alphanumeric() || c == '_';
    let mut text = String::new();
    let mut at = node.start_byte();
    // Whether whitespace or a comment was left out since the end of `text`. Tokens without any
    // between them, such as the parts of a string around an escape sequence, get no space.
    let mut left_out = false;
    // Code between the tokens that no child spans, such as the content of a string in some
    // grammars, is kept if it is more than whitespace.
    let push_gap = |text: &mut String, gap: &str| {
        if !gap.trim().is_empty() {
            text.push_str(gap);
        }
    };
    for leaf in leaves(node) {
        push_gap(&mut text, &source[at..leaf.start_byte()]);
        left_out |= at < leaf.start_byte() || leaf.is_extra();
        if !leaf.is_extra() {
            let token = &source[leaf.byte_range()];
            if space_words
                && left_out
                && text.ends_with(is_word)
                && token.starts_with(|c| is_word(c) || c == '@')
            {
                text.push(' ');
            }
            text.push_str(token);
            left_out = false;
        }
        at = leaf.end_byte();
    }
    push_gap(&mut text, &source[at..node.end_byte()]);
    text
}

/// The tokens of `node` in source order, comments included.
fn leaves(node: Node) -> Vec<Node> {
    if node.child_count() == 0 || node.is_extra() {
        return vec![node];
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).flat_map(leaves).collect()
}
