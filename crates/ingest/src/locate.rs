//! Finds the syntax node a mutant changed, and the function around it.
//!
//! Report locations are counted the way Babel, StrykerJS's parser, counts them: a line ends at
//! any JavaScript line terminator, also one inside a string, and columns are UTF-16 code units.
//! Tree-sitter counts bytes and only knows `\n`, so locations are turned into byte offsets here.

use std::cell::OnceCell;
use std::ops::Range;

use tree_sitter::{Language, Node, Parser, Tree};

use crate::report::{Location, Position};

/// Why a mutant could not be located.
#[derive(Debug, thiserror::Error)]
pub enum LocateError {
    #[error("unsupported file type: {0:?} (supported: JavaScript and TypeScript)")]
    UnsupportedFileType(String),
    #[error("location {0:?} is not inside the source")]
    OutOfBounds(Location),
}

/// A parsed source file of a report.
#[derive(Debug)]
pub struct SourceFile<'a> {
    source: &'a str,
    tree: Tree,
    /// Byte offset of the start of each line.
    line_starts: Vec<usize>,
    /// Byte ranges of the tokens without comments, in source order. Found when first needed.
    tokens: OnceCell<Vec<Range<usize>>>,
}

/// The code a mutant replaced.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MutatedNode<'a> {
    /// Tree-sitter's type of the node, such as `binary_expression`. If several nodes span
    /// exactly the mutated code, this is the innermost named one. If none does, it is the
    /// smallest named node around it.
    pub node_type: String,
    /// The original code at the mutant's location.
    pub text: &'a str,
    /// Byte range of `text` in the source.
    pub range: Range<usize>,
    /// Byte range of the node. Differs from `range` if no node spans exactly the mutated code.
    pub node_range: Range<usize>,
    /// Name of the enclosing function or method, qualified by the functions, classes and
    /// objects around it, such as `Cart.add`. A function counts as enclosing itself, and
    /// anonymous functions are left out, with one exception: outside named functions, an
    /// anonymous function that is an argument of a call takes the name of what the call is
    /// assigned to, such as `B` in `const B = memo(() => …)`. Outside any named function this
    /// is the name of the surrounding class, such as `Cart` for a field initializer, and `None`
    /// outside classes. A name of several tokens, such as `module.exports.f`, is written without
    /// the whitespace and comments between them, so line breaks and formatting do not change it.
    pub function: Option<String>,
    /// Whether the code starts or ends inside a token, such as `x > 0` in `max > 0` or in a
    /// comment. An engine mutates whole nodes, so no mutant is expected there.
    pub splits_token: bool,
}

impl<'a> SourceFile<'a> {
    /// Parses `source`. The extension of `path` selects the grammar.
    ///
    /// Tree-sitter recovers from syntax errors, so invalid code is not rejected.
    pub fn parse(path: &str, source: &'a str) -> Result<Self, LocateError> {
        let language =
            language(path).ok_or_else(|| LocateError::UnsupportedFileType(path.to_owned()))?;
        let mut parser = Parser::new();
        parser
            .set_language(&language)
            .expect("the grammars are built for this version of tree-sitter");
        let tree = parser
            .parse(source, None)
            .expect("parsing is never cancelled");

        Ok(Self {
            source,
            tree,
            line_starts: line_starts(source),
            tokens: OnceCell::new(),
        })
    }

    /// Finds the node at a mutant's location.
    pub fn locate(&self, location: Location) -> Result<MutatedNode<'a>, LocateError> {
        let out_of_bounds = || LocateError::OutOfBounds(location);
        let start = self.offset(location.start).ok_or_else(out_of_bounds)?;
        let end = self.offset(location.end).ok_or_else(out_of_bounds)?;
        self.locate_bytes(start, end).ok_or_else(out_of_bounds)
    }

    /// Finds the node at every place in the source where `text` occurs, in source order. The
    /// places may overlap. Nothing is found for empty text.
    ///
    /// Line endings do not matter: a place matches if it equals `text` once `\r\n` is turned
    /// into `\n` in both, so in a file with mixed line endings a block with `\r\n` is a place of
    /// the same block with `\n`.
    ///
    /// Places that start or end inside a token, such as `x > 0` in `max > 0` or in a comment,
    /// are found too, marked by [`MutatedNode::splits_token`]. Each place is located the way a
    /// mutant with that text would be, so a mutant is always among the places of its own text.
    pub fn occurrences(&self, text: &str) -> Vec<MutatedNode<'a>> {
        let text = text.replace("\r\n", "\n");
        if text.is_empty() {
            return Vec::new();
        }
        // A place starts with the part of `text` before its first line feed, byte for byte.
        let prefix = text.split('\n').next().unwrap_or_default();
        let starts: Vec<usize> = if prefix.is_empty() {
            // `text` starts with a line feed, which a `\r\n` matches too.
            self.source
                .match_indices('\n')
                .flat_map(|(p, _)| {
                    let crlf = self.source[..p].ends_with('\r');
                    crlf.then(|| p - 1).into_iter().chain([p])
                })
                .collect()
        } else {
            let mut starts = Vec::new();
            let mut from = 0;
            while let Some(offset) = self.source[from..].find(prefix) {
                let start = from + offset;
                starts.push(start);
                // The next place may start inside this one, but not inside a character.
                from = start
                    + self.source[start..]
                        .chars()
                        .next()
                        .map_or(1, char::len_utf8);
            }
            starts
        };
        starts
            .into_iter()
            .filter_map(|start| {
                let end = start + matched_len(&self.source[start..], &text)?;
                self.locate_bytes(start, end)
            })
            .collect()
    }

    /// Up to `count` tokens right before and up to `count` right after `range`, nearest last
    /// and nearest first. Comments are left out, and so is a token that `range` splits.
    ///
    /// Only tokens in the body of the innermost function or class around `range` count, so its
    /// name and parameters are never among them: renaming a function does not change the tokens
    /// around the code in it.
    pub fn tokens_around(&self, range: Range<usize>, count: usize) -> [Vec<&'a str>; 2] {
        let root = self.tree.root_node();
        let node = root
            .named_descendant_for_byte_range(range.start, range.end)
            .unwrap_or(root);
        let bounds = std::iter::successors(Some(node), Node::parent)
            .filter(|&node| is_function(node) || name_of(node).is_some())
            .filter_map(|node| node.child_by_field_name("body"))
            .map(|body| body.byte_range())
            .find(|body| body.start <= range.start && range.end <= body.end)
            .unwrap_or(0..self.source.len());

        let tokens = self.tokens.get_or_init(|| token_ranges(root));
        let text = |token: &Range<usize>| &self.source[token.clone()];
        let before_end = tokens.partition_point(|token| token.end <= range.start);
        let after_start = tokens.partition_point(|token| token.start < range.end);
        let mut before: Vec<&str> = tokens[..before_end]
            .iter()
            .rev()
            .take_while(|token| token.start >= bounds.start)
            .take(count)
            .map(text)
            .collect();
        before.reverse();
        let after = tokens[after_start..]
            .iter()
            .take_while(|token| token.end <= bounds.end)
            .take(count)
            .map(text)
            .collect();
        [before, after]
    }

    /// Whether a token, such as an identifier, a string fragment or a comment, starts before
    /// `offset` and ends after it.
    fn inside_token(&self, offset: usize) -> bool {
        self.tree
            .root_node()
            .descendant_for_byte_range(offset, offset)
            .is_some_and(|node| {
                node.child_count() == 0 && node.start_byte() < offset && offset < node.end_byte()
            })
    }

    fn locate_bytes(&self, start: usize, end: usize) -> Option<MutatedNode<'a>> {
        let text = self.source.get(start..end)?;

        let root = self.tree.root_node();
        let node = root
            .named_descendant_for_byte_range(start, end)
            .unwrap_or(root);

        Some(MutatedNode {
            node_type: node.kind().to_owned(),
            text,
            range: start..end,
            node_range: node.byte_range(),
            function: self.qualified_name(node),
            splits_token: self.inside_token(start) || self.inside_token(end),
        })
    }

    /// The byte offset of a position, if the source has it.
    fn offset(&self, position: Position) -> Option<usize> {
        let line = usize::try_from(position.line.get() - 1).ok()?;
        let start = *self.line_starts.get(line)?;
        let mut units = position.column.get() - 1;
        for (i, c) in self.source[start..].char_indices() {
            if units == 0 {
                return Some(start + i);
            }
            if is_line_terminator(c) {
                return None;
            }
            // Fails for a column in the middle of a surrogate pair.
            units = units.checked_sub(c.len_utf16() as u32)?;
        }
        (units == 0).then_some(self.source.len())
    }

    /// The names of `node` and its ancestors, outermost first, joined with dots.
    fn qualified_name(&self, node: Node) -> Option<String> {
        let ancestors: Vec<Node> = std::iter::successors(Some(node), Node::parent).collect();

        // Outermost first, because a function named after a call only counts outside of
        // named functions. Inside one, the function around it already tells mutants apart,
        // and the name would depend on the name of a local variable.
        let mut in_named_function = false;
        let mut name_nodes: Vec<Option<Node>> = ancestors
            .iter()
            .rev()
            .map(|&node| {
                let name = name_of(node).or_else(|| {
                    (!in_named_function && is_function(node))
                        .then(|| call_assigned_name(node))
                        .flatten()
                });
                in_named_function |= name.is_some() && is_function(node);
                name
            })
            .collect();
        name_nodes.reverse();

        let mut names = Vec::new();
        for (node, name) in ancestors.into_iter().zip(name_nodes) {
            // An object only qualifies what is inside it: a value in `const o = { a: 1 }`
            // belongs to the function around `o`.
            if node.kind() == "object" && names.is_empty() {
                continue;
            }
            if let Some(name) = name {
                names.push(unquoted(&self.tokens(name)).to_owned());
            }
        }
        names.reverse();
        (!names.is_empty()).then(|| names.join("."))
    }

    /// The code of `node` without the whitespace and comments between its tokens, so that
    /// `module.exports\n  .f` is `module.exports.f`. Whitespace inside a token, as in a string,
    /// is kept.
    fn tokens(&self, node: Node) -> String {
        let mut text = String::new();
        let mut at = node.start_byte();
        // Code between the tokens that no child spans, such as the content of a string in some
        // grammars, is kept if it is more than whitespace.
        let push_gap = |text: &mut String, gap: &str| {
            if !gap.trim().is_empty() {
                text.push_str(gap);
            }
        };
        for leaf in leaves(node) {
            push_gap(&mut text, &self.source[at..leaf.start_byte()]);
            if !leaf.is_extra() {
                text.push_str(&self.source[leaf.byte_range()]);
            }
            at = leaf.end_byte();
        }
        push_gap(&mut text, &self.source[at..node.end_byte()]);
        text
    }
}

/// The tokens of `node` in source order, comments included.
fn leaves(node: Node) -> Vec<Node> {
    if node.child_count() == 0 || node.is_extra() {
        return vec![node];
    }
    let mut cursor = node.walk();
    node.children(&mut cursor).flat_map(leaves).collect()
}

/// The byte ranges of the tokens of the tree, comments and empty tokens left out, in source
/// order. Walks the tree without recursion, so deeply nested code cannot overflow the stack.
fn token_ranges(root: Node) -> Vec<Range<usize>> {
    let mut tokens = Vec::new();
    let mut cursor = root.walk();
    loop {
        let node = cursor.node();
        if node.child_count() == 0 || node.is_extra() {
            // Tree-sitter inserts empty tokens where it recovers from a syntax error.
            if !node.is_extra() && !node.byte_range().is_empty() {
                tokens.push(node.byte_range());
            }
        } else if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return tokens;
            }
        }
    }
}

fn language(path: &str) -> Option<Language> {
    let (_, extension) = path.rsplit_once('.')?;
    let language = match extension.to_ascii_lowercase().as_str() {
        "js" | "jsx" | "mjs" | "cjs" => tree_sitter_javascript::LANGUAGE,
        "ts" | "mts" | "cts" => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
        "tsx" => tree_sitter_typescript::LANGUAGE_TSX,
        _ => return None,
    };
    Some(language.into())
}

pub(crate) fn is_line_terminator(c: char) -> bool {
    matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
}

/// The length of the start of `source` that equals `text` once its `\r\n` are turned into `\n`,
/// if it does. A `\n` of `text` matches a `\r\n` or a `\n`. A `\r` of `source` before a `\n` is
/// part of that line ending, so it only matches a `\r` of `text` at the very end of the match:
/// `a\r` in `a\r\n` is no line ending yet. At each step at most one rule applies, so the first
/// match is the only one.
fn matched_len(source: &str, text: &str) -> Option<usize> {
    let (source, text) = (source.as_bytes(), text.as_bytes());
    let mut i = 0;
    for (j, &byte) in text.iter().enumerate() {
        let crlf = source[i..].starts_with(b"\r\n");
        if byte == b'\n' && crlf {
            i += 2;
        } else if crlf && j + 1 < text.len() {
            return None;
        } else if source.get(i) == Some(&byte) {
            i += 1;
        } else {
            return None;
        }
    }
    Some(i)
}

pub(crate) fn line_starts(source: &str) -> Vec<usize> {
    let ends = source.char_indices().filter_map(|(i, c)| {
        let end = i + c.len_utf8();
        // `\r\n` is one terminator, which ends after the `\n`.
        let inside_crlf = c == '\r' && source[end..].starts_with('\n');
        (is_line_terminator(c) && !inside_crlf).then_some(end)
    });
    std::iter::once(0).chain(ends).collect()
}

/// The node holding the name of `node`, if it is a named function, class or object.
fn name_of(node: Node) -> Option<Node> {
    match node.kind() {
        "function_declaration"
        | "generator_function_declaration"
        | "method_definition"
        | "class_declaration"
        | "abstract_class_declaration" => node.child_by_field_name("name"),
        // These are usually anonymous and named after what they are assigned to.
        "function_expression" | "generator_function" | "arrow_function" | "class" | "object" => {
            node.child_by_field_name("name")
                .or_else(|| assigned_name(node))
        }
        _ => None,
    }
}

fn is_function(node: Node) -> bool {
    matches!(
        node.kind(),
        "function_declaration"
            | "generator_function_declaration"
            | "method_definition"
            | "function_expression"
            | "generator_function"
            | "arrow_function"
    )
}

/// `name` without the quotes of a key such as `'add'`.
fn unquoted(name: &str) -> &str {
    let quotes = ['"', '\''];
    name.strip_prefix(quotes)
        .and_then(|name| name.strip_suffix(quotes))
        .unwrap_or(name)
}

/// The name of the variable, property or field that `value` is assigned to.
fn assigned_name(value: Node) -> Option<Node> {
    let value = with_wrappers(value);
    let parent = value.parent()?;
    let (name_field, value_field) = match parent.kind() {
        "variable_declarator" | "public_field_definition" => ("name", "value"),
        "field_definition" => ("property", "value"),
        "pair" => ("key", "value"),
        // The augmented one is for `f ??= () => {}`.
        "assignment_expression" | "augmented_assignment_expression" => ("left", "right"),
        _ => return None,
    };
    if parent.child_by_field_name(value_field) != Some(value) {
        return None;
    }
    // Destructuring takes the value apart, so the pattern does not name it.
    parent
        .child_by_field_name(name_field)
        .filter(|name| !matches!(name.kind(), "object_pattern" | "array_pattern"))
}

/// The name of the variable, property or field that a call is assigned to, if `function` is an
/// argument of that call, as in `const B = memo(() => …)`. The call may be an argument of
/// another call, as in `memo(forwardRef(() => …))`.
fn call_assigned_name(function: Node) -> Option<Node> {
    let mut value = function;
    loop {
        let arguments = with_wrappers(value).parent()?;
        let call = arguments.parent()?;
        if arguments.kind() != "arguments"
            || call.kind() != "call_expression"
            || call.child_by_field_name("arguments") != Some(arguments)
        {
            // `value` is no argument. That is the end, unless it is a call itself.
            return (value != function).then(|| assigned_name(value)).flatten();
        }
        value = call;
    }
}

/// The outermost node around `value` that still evaluates to it, such as `(value) as T`.
fn with_wrappers(mut value: Node) -> Node {
    while let Some(parent) = value.parent()
        && matches!(
            parent.kind(),
            "parenthesized_expression"
                | "as_expression"
                | "satisfies_expression"
                | "type_assertion"
                | "non_null_expression"
        )
    {
        value = parent;
    }
    value
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use super::*;

    fn location(start: (u32, u32), end: (u32, u32)) -> Location {
        let position = |(line, column)| Position {
            line: NonZeroU32::new(line).unwrap(),
            column: NonZeroU32::new(column).unwrap(),
        };
        Location {
            start: position(start),
            end: position(end),
        }
    }

    fn parse<'a>(path: &str, source: &'a str) -> SourceFile<'a> {
        SourceFile::parse(path, source).unwrap()
    }

    /// Locates the first occurrence of `text` in an ASCII source on one line.
    fn find<'a>(file: &SourceFile<'a>, text: &str) -> MutatedNode<'a> {
        let column = u32::try_from(file.source.find(text).unwrap()).unwrap() + 1;
        let end = column + u32::try_from(text.len()).unwrap();
        file.locate(location((1, column), (1, end))).unwrap()
    }

    /// The expected positions in this test are those StrykerJS 10.2.0 reports.
    #[test]
    fn counts_lines_and_columns_like_stryker() {
        for (source, start, end) in [
            // UTF-16: `é` is one code unit and two bytes, `👕` two code units and four bytes.
            ("const é = \"👕\" + (a > 1);", (1, 19), (1, 24)),
            // A byte order mark takes up a column.
            ("\u{feff}const k = a > 1;", (1, 12), (1, 17)),
            ("x();\r\ny();\r\nconst t = a > 1;", (3, 11), (3, 16)),
            ("x();\ry();\nconst t = a > 1;", (3, 11), (3, 16)),
            // These two end a line even inside a string or a comment.
            ("const s = \"x\u{2028}y\"; t(a > 1);", (2, 7), (2, 12)),
            ("// c\u{2029}const z = a > 1;", (2, 11), (2, 16)),
        ] {
            let file = SourceFile::parse("a.js", source).unwrap();

            let node = file.locate(location(start, end)).unwrap();

            assert_eq!(node.text, "a > 1", "{source:?}");
            assert_eq!(node.node_type, "binary_expression", "{source:?}");
            assert_eq!(node.node_range, node.range, "{source:?}");
        }
    }

    #[test]
    fn a_location_may_end_at_the_end_of_a_line_or_of_the_source() {
        let file = SourceFile::parse("a.js", "a()\r\nb()").unwrap();

        for line in [1, 2] {
            let node = file.locate(location((line, 1), (line, 4))).unwrap();

            assert_eq!(node.node_type, "call_expression");
        }
    }

    #[test]
    fn rejects_locations_outside_the_source() {
        let file = SourceFile::parse("a.js", "a(\"👕\");\nb();").unwrap();

        for (start, end) in [
            // No such line.
            ((3, 1), (3, 2)),
            // Past the end of the first line, and of the source.
            ((1, 1), (1, 10)),
            ((2, 1), (2, 6)),
            // Between the two halves of the emoji.
            ((1, 5), (1, 7)),
            // Ends before it starts.
            ((2, 1), (1, 1)),
        ] {
            let error = file.locate(location(start, end)).unwrap_err();

            assert!(matches!(error, LocateError::OutOfBounds(_)), "{error}");
        }
    }

    #[test]
    fn takes_the_innermost_of_the_nodes_with_the_same_range() {
        // Without a semicolon the statement and the expression span the same bytes.
        for source in ["a && b", "a && b;"] {
            let file = parse("a.js", source);

            let node = find(&file, "a && b");

            assert_eq!(node.node_type, "binary_expression", "{source}");
        }
        // StrykerJS removes whole statements, semicolon included.
        let file = parse("a.js", "f(a);");
        let node = find(&file, "f(a);");
        assert_eq!(node.node_type, "expression_statement");
    }

    #[test]
    fn falls_back_to_the_node_around_the_location() {
        let file = parse("a.js", "f(first + second + third);");

        let node = find(&file, "second + third");

        assert_eq!(node.node_type, "binary_expression");
        assert_eq!(node.text, "second + third");
        assert_eq!(node.node_range, 2..24);
    }

    #[test]
    fn names_the_enclosing_function() {
        for (source, expected) in [
            ("x > 0;", None),
            ("function f() { x > 0; }", Some("f")),
            ("function* f() { x > 0; }", Some("f")),
            ("const f = () => x > 0;", Some("f")),
            ("const f = function () { x > 0; };", Some("f")),
            ("const f = function g() { x > 0; };", Some("g")),
            ("f = () => x > 0;", Some("f")),
            ("module.exports.f = () => x > 0;", Some("module.exports.f")),
            ("class A { m() { x > 0; } }", Some("A.m")),
            ("class A { get m() { return x > 0; } }", Some("A.m")),
            ("class A { m = () => x > 0; }", Some("A.m")),
            ("class A { m = x > 0; }", Some("A")),
            ("const A = class { m() { x > 0; } };", Some("A.m")),
            ("const o = { m() { x > 0; } };", Some("o.m")),
            ("const o = { p: { m: () => x > 0 } };", Some("o.p.m")),
            ("const o = { a: x > 0 };", None),
            ("function f() { const o = { p: { a: x > 0 } }; }", Some("f")),
            ("function f() { function g() { x > 0; } }", Some("f.g")),
            ("f ??= () => x > 0;", Some("f")),
            // Parentheses do not hide the name, but calling the function does.
            ("const f = ((() => x > 0));", Some("f")),
            ("const f = (() => x > 0)();", None),
            // Quotes are not part of the name.
            ("const o = { 'm': () => x > 0 };", Some("o.m")),
            ("const o = { \"m\"() { x > 0; } };", Some("o.m")),
            ("const o = { '': () => x > 0 };", Some("o.")),
            ("class A { 'm' = () => x > 0; }", Some("A.m")),
            // A destructuring pattern is not a name.
            ("const { m } = { m() { x > 0; } };", Some("m")),
            ("const [f] = (() => x > 0);", None),
            ("({ m } = { m() { x > 0; } });", Some("m")),
            // Anonymous functions do not add a part.
            ("function f() { a.map((x) => x > 0); }", Some("f")),
            ("export default function () { x > 0; }", None),
            ("a.map((x) => x > 0);", None),
        ] {
            for path in ["a.js", "a.ts", "a.tsx"] {
                let file = parse(path, source);

                let node = find(&file, "x > 0");

                assert_eq!(node.function.as_deref(), expected, "{path}: {source}");
            }
        }
    }

    #[test]
    fn names_a_function_after_the_call_it_is_passed_to() {
        for (source, expected) in [
            ("const B = memo(() => x > 0);", Some("B")),
            ("const B = memo(function () { x > 0; });", Some("B")),
            ("const B = memo(forwardRef(() => x > 0));", Some("B")),
            ("const B = a(b(c(() => x > 0)));", Some("B")),
            ("const B = a(1, () => x > 0, 2);", Some("B")),
            ("B = memo(() => x > 0);", Some("B")),
            (
                "module.exports.B = memo(() => x > 0);",
                Some("module.exports.B"),
            ),
            ("class A { m = debounce(() => x > 0); }", Some("A.m")),
            ("const o = { p: memo(() => x > 0) };", Some("o.p")),
            (
                "const A = class { m = debounce(() => x > 0); };",
                Some("A.m"),
            ),
            // Parentheses do not hide the name.
            ("const B = (memo((() => x > 0)));", Some("B")),
            // A function's own name still wins.
            ("const B = memo(function g() { x > 0; });", Some("g")),
            // Local variables are not names: the function around them is enough.
            (
                "function f() { const xs = items.filter((x) => x > 0); }",
                Some("f"),
            ),
            (
                "class A { m() { const f = memo(() => x > 0); } }",
                Some("A.m"),
            ),
            (
                "const B = memo(() => { const C = memo(() => x > 0); });",
                Some("B"),
            ),
            (
                "const f = () => { const C = memo(() => x > 0); };",
                Some("f"),
            ),
            // Outside named functions, a call is not different from anywhere else.
            ("const xs = items.filter((x) => x > 0);", Some("xs")),
            // Only a direct argument of the assigned call is named after it.
            ("const B = memo(() => 1)(() => x > 0);", Some("B")),
            ("const B = a.memo(() => x > 0).bind(1);", None),
            ("const B = memo(x, [() => x > 0]);", None),
            ("const B = memo({ f: () => x > 0 });", Some("f")),
            ("const B = (() => x > 0)();", None),
            ("const B = memo(() => x > 0)();", None),
            ("const { B } = memo(() => x > 0);", None),
            ("export default memo(() => x > 0);", None),
            ("memo(() => x > 0);", None),
            ("f(() => x > 0);", None),
        ] {
            for path in ["a.js", "a.ts", "a.tsx"] {
                let file = parse(path, source);

                let node = find(&file, "x > 0");

                assert_eq!(node.function.as_deref(), expected, "{path}: {source}");
            }
        }
    }

    #[test]
    fn whitespace_and_comments_are_not_part_of_a_name() {
        for (source, expected) in [
            (
                "module.exports\n  .B = memo(() => x > 0);",
                "module.exports.B",
            ),
            (
                "module.exports\r\n  .B = memo(() => x > 0);",
                "module.exports.B",
            ),
            (
                "module /* c */ . exports.f = () => x > 0;",
                "module.exports.f",
            ),
            (
                "module.exports // c\n  .f = () => x > 0;",
                "module.exports.f",
            ),
            ("a [ 'b' ] = () => x > 0;", "a['b']"),
            (
                "class A { [Symbol\n.iterator]() { x > 0; } }",
                "A.[Symbol.iterator]",
            ),
            // Whitespace inside a token stays.
            ("const o = { 'a  b': () => x > 0 };", "o.a  b"),
            ("a[`b  c`] = () => x > 0;", "a[`b  c`]"),
        ] {
            for path in ["a.js", "a.ts"] {
                let file = parse(path, source);

                let found = file.occurrences("x > 0");

                assert_eq!(
                    found[0].function.as_deref(),
                    Some(expected),
                    "{path}: {source:?}"
                );
            }
        }
    }

    #[test]
    fn a_call_does_not_hide_type_annotations() {
        for source in [
            "const B = memo<Props>(() => x > 0);",
            "const B = (memo(() => x > 0) as F);",
            "const B = memo((() => x > 0) as F);",
            "const B = memo(forwardRef<T, P>(() => x > 0))!;",
        ] {
            let file = parse("a.ts", source);

            let node = find(&file, "x > 0");

            assert_eq!(node.function.as_deref(), Some("B"), "{source}");
        }
    }

    #[test]
    fn type_annotations_do_not_hide_the_name() {
        for (source, expected) in [
            ("const o = { m() { x > 0; } } as const;", "o.m"),
            ("const o = { m() { x > 0; } } satisfies T;", "o.m"),
            ("const o = { p: { m() { x > 0; } } as T };", "o.p.m"),
            ("const f = (() => x > 0) as F;", "f"),
            ("const f = (() => x > 0)!;", "f"),
            ("const f = <F>(() => x > 0);", "f"),
            ("const f = <F>(<unknown>(() => x > 0));", "f"),
            ("const f = (() => x > 0) as unknown as F;", "f"),
            ("class A { m = (() => x > 0) as F; }", "A.m"),
        ] {
            let file = parse("a.ts", source);

            let node = find(&file, "x > 0");

            assert_eq!(node.function.as_deref(), Some(expected), "{source}");
        }
    }

    #[test]
    fn finds_all_occurrences_of_a_text_in_source_order() {
        // The places are in two functions, and one is not a node of its own.
        let file = parse(
            "a.js",
            "function f() { x > 0; }\nconst g = () => x > 0;\ny + x > 0;",
        );

        let found = file.occurrences("x > 0");

        let places: Vec<_> = found
            .iter()
            .map(|n| (n.node_type.as_str(), n.function.as_deref()))
            .collect();
        assert_eq!(
            places,
            [
                ("binary_expression", Some("f")),
                ("binary_expression", Some("g")),
                ("binary_expression", None)
            ]
        );
        assert!(
            found
                .windows(2)
                .all(|w| w[0].range.start < w[1].range.start)
        );

        let overlapping = parse("a.js", "é + é + é;").occurrences("é + é");
        assert_eq!(overlapping.len(), 2);
        assert!(file.occurrences("").is_empty());
    }

    #[test]
    fn occurrences_ignore_line_endings() {
        let source = "f(a,\nb); f(a,\r\nb); f(a,\rb);";
        let file = parse("a.js", source);

        for text in ["a,\nb", "a,\r\nb"] {
            let texts: Vec<_> = file.occurrences(text).iter().map(|n| n.text).collect();
            assert_eq!(texts, ["a,\nb", "a,\r\nb"], "{text:?}");
        }
        // A text that starts with a line ending finds both kinds.
        let texts: Vec<_> = file.occurrences("\nb").iter().map(|n| n.text).collect();
        assert_eq!(texts, ["\nb", "\r\nb", "\nb"]);
    }

    #[test]
    fn a_carriage_return_before_a_line_feed_only_matches_at_the_end() {
        assert_eq!(matched_len("a\r\nb", "a\nb"), Some(4));
        assert_eq!(matched_len("a\r\nb", "a\r"), Some(2));
        // `\r\r\n` is `\r\n` with LF line endings, but `\r\n` is `\n`.
        assert_eq!(matched_len("\r\r\n", "\r\n"), Some(3));
        assert_eq!(matched_len("\r\n", "\r\n"), None);
        assert_eq!(matched_len("a\nb", "a\r\nb"), None);
        assert_eq!(matched_len("a", "ab"), None);
    }

    #[test]
    fn marks_occurrences_that_start_or_end_inside_a_token() {
        for source in [
            "max > 0;",
            "x > 01;",
            "f('(x > 0)');",
            "f(`x > 0 `);",
            "f(/x > 0+/);",
            "// x > 0",
            "/* x > 0 */",
        ] {
            let file = parse("a.js", source);

            let found = file.occurrences("x > 0");

            assert_eq!(found.len(), 1, "{source}");
            assert!(found[0].splits_token, "{source}");
        }
        // Tokens may touch each other, or the ends of the source. A string that is just the
        // text is a token of its own, but a node of another type.
        for source in ["x > 0", "(x > 0)", "!x > 0;", "f(x > 0)", "f('x > 0');"] {
            let file = parse("a.js", source);

            let found = file.occurrences("x > 0");

            assert_eq!(found.len(), 1, "{source}");
            assert!(!found[0].splits_token, "{source}");
        }
    }

    #[test]
    fn a_node_outlives_the_parsed_file() {
        let source = "x > 0;";

        let node = find(&parse("a.js", source), "x > 0");

        assert_eq!(node.text, "x > 0");
    }

    #[test]
    fn a_mutated_function_is_named_itself() {
        let file = parse("a.js", "const f = () => 1;");

        let node = find(&file, "() => 1");

        assert_eq!(node.node_type, "arrow_function");
        assert_eq!(node.function.as_deref(), Some("f"));
    }

    #[test]
    fn the_extension_selects_the_grammar() {
        for (path, source, text) in [
            ("a.ts", "const y = <number>x > 0;", "<number>x > 0"),
            ("a.tsx", "const y = <a>{x > 0}</a>;", "x > 0"),
            ("a.jsx", "const y = <a>{x > 0}</a>;", "x > 0"),
            ("src.v2/A.MTS", "let y: number = x > 0;", "x > 0"),
        ] {
            let file = parse(path, source);

            let node = find(&file, text);

            assert_eq!(node.node_type, "binary_expression", "{path}");
        }

        for path in ["a.vue", "a.py", "Makefile"] {
            let error = SourceFile::parse(path, "").unwrap_err();

            assert!(
                matches!(&error, LocateError::UnsupportedFileType(p) if p == path),
                "{error}"
            );
        }
    }

    /// The tokens around the first occurrence of `text`.
    fn around<'a>(file: &SourceFile<'a>, text: &str, count: usize) -> [Vec<&'a str>; 2] {
        let start = file.source.find(text).unwrap();
        file.tokens_around(start..start + text.len(), count)
    }

    #[test]
    fn finds_the_tokens_around_code_without_comments() {
        let file = parse("a.js", "a(); /* x */ if (v > 0) { b(); } c();");

        assert_eq!(
            around(&file, "v > 0", 3),
            [vec![";", "if", "("], vec![")", "{", "b"]]
        );
        // At the start and end of the file there are fewer.
        assert_eq!(around(&file, "a()", 2), [vec![], vec![";", "if"]]);
        assert_eq!(around(&file, "c()", 9)[1], [";"]);
    }

    #[test]
    fn a_split_token_is_not_around_the_code() {
        let file = parse("a.js", "if (max > 0) a();");

        assert_eq!(around(&file, "x > 0", 2), [vec!["if", "("], vec![")", "a"]]);
    }

    #[test]
    fn the_tokens_around_code_stay_in_its_function_or_class() {
        for (source, text, expected) in [
            // The name and the parameters are left out.
            (
                "function f(v) { v > 0; }",
                "v > 0",
                [vec!["{"], vec![";", "}"]],
            ),
            ("const f = (v) => v > 0;", "v > 0", [vec![], vec![]]),
            (
                "class A { m(v) { return v; } }",
                "return v;",
                [vec!["{"], vec!["}"]],
            ),
            (
                "class A { x = 1; }",
                "1",
                [vec!["{", "x", "="], vec![";", "}"]],
            ),
            // The whole body of a function.
            (
                "a(); function f() { b(); } c();",
                "{ b(); }",
                [vec![], vec![]],
            ),
            // A whole function is bounded by the code around it.
            (
                "a(); function f() {} c();",
                "function f() {}",
                [vec!["a", "(", ")", ";"], vec!["c", "(", ")", ";"]],
            ),
        ] {
            let file = parse("a.js", source);

            assert_eq!(around(&file, text, 4), expected, "{source}");
        }
    }

    #[test]
    fn finds_the_tokens_of_deeply_nested_code() {
        let source = format!("{}x{};", "(".repeat(2000), ")".repeat(2000));
        let file = parse("a.js", &source);

        assert_eq!(around(&file, "x", 1), [vec!["("], vec![")"]]);
    }
}
