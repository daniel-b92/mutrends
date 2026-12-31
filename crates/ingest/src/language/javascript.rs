//! JavaScript and TypeScript.
//!
//! Locations are counted the way Babel, StrykerJS's parser, counts them: a line ends at any
//! JavaScript line terminator, also one inside a string.

use tree_sitter::Node;

use super::{Language, tokens};

/// One of the grammars, which share their node types and so their rules.
#[derive(Debug)]
pub(crate) enum Ecmascript {
    Js,
    Ts,
    Tsx,
}

impl Language for Ecmascript {
    fn grammar(&self) -> tree_sitter::Language {
        match self {
            Self::Js => tree_sitter_javascript::LANGUAGE,
            Self::Ts => tree_sitter_typescript::LANGUAGE_TYPESCRIPT,
            Self::Tsx => tree_sitter_typescript::LANGUAGE_TSX,
        }
        .into()
    }

    fn is_line_terminator(&self, c: char) -> bool {
        matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
    }

    fn is_function(&self, node: Node) -> bool {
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

    fn name(&self, source: &str, node: Node) -> Option<String> {
        name_node(node).map(|name| unquoted(&tokens(source, name)).to_owned())
    }

    /// The name of the variable, property or field that a call is assigned to, if `function` is an
    /// argument of that call, as in `const B = memo(() => …)`. The call may be an argument of
    /// another call, as in `memo(forwardRef(() => …))`.
    fn call_assigned_name(&self, source: &str, function: Node) -> Option<String> {
        let mut value = function;
        let name = loop {
            let arguments = with_wrappers(value).parent()?;
            let call = arguments.parent()?;
            if arguments.kind() != "arguments"
                || call.kind() != "call_expression"
                || call.child_by_field_name("arguments") != Some(arguments)
            {
                // `value` is no argument. That is the end, unless it is a call itself.
                break (value != function)
                    .then(|| assigned_name(value))
                    .flatten()?;
            }
            value = call;
        };
        Some(unquoted(&tokens(source, name)).to_owned())
    }

    /// An object only qualifies what is inside it: a value in `const o = { a: 1 }` belongs to the
    /// function around `o`.
    fn names_only_its_content(&self, node: Node) -> bool {
        node.kind() == "object"
    }
}

/// The node holding the name of `node`, if it is a named function, class or object.
fn name_node(node: Node) -> Option<Node> {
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
