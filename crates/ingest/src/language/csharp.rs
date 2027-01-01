//! C#.
//!
//! Locations are counted the way Roslyn, Stryker.NET's parser, counts them: a line also ends at
//! `U+0085`. The source must come without a byte order mark, as in Stryker.NET's reports, whose
//! columns don't count it: one in the source would count as a column here.
//!
//! # Names
//!
//! The qualified name of code has the types and functions around it, such as `Cart.Add`:
//!
//! - Namespaces are left out. The path tells files apart, and so converting a namespace to the
//!   file-scoped form changes no name.
//! - Overloads share their name, as parameters and type parameters are not part of it.
//! - A constructor is `Cart.Cart`, a destructor `Cart.~Cart`, an operator `Cart.operator +` or
//!   `Cart.operator int`, and an indexer `Cart.this[]`.
//! - The `checked` form of an operator has that in its name, as in `Cart.operator checked +`.
//! - A member that implements an interface explicitly has its name in front, as in
//!   `Cart.IList.Add`.
//! - Whitespace and comments in a name don't count, except that two words keep a space between them,
//!   as in `Cart.operator (int a,int b)`.
//! - Accessors add no part: the property or event is enough.
//! - A lambda or anonymous method is named after the variable, field or member it is assigned to.
//!   Outside named functions, one that is an argument of a call or constructor takes the name of
//!   what that is assigned to, such as `_cart` in `static Lazy<Cart> _cart = new(() => …);`.
//!
//! # Known limitations
//!
//! - A `#line` directive that renumbers lines makes the whole file fail: Stryker.NET reports the
//!   renumbered lines, and the report doesn't say which lines of the source they are. That goes
//!   for every branch of an `#if`, also one that isn't compiled.
//! - Some members of a type share their name, so a new one above another can take over the `id` of
//!   its mutant, see `crate::fingerprint`:
//!   - Overloads.
//!   - A static constructor and the instance constructors.
//!   - Members of the same name in different `extension(…)` blocks of a class.
//!   - Members of the same name in types that differ only in their type parameters, such as `Result`
//!     and `Result<T>`.
//!   - The accessors of a property, indexer or event.
//! - The grammar parses the first branch of an `#if` as code, even one that isn't compiled, such as
//!   after `#if false`. If that branch has an unclosed brace or text that isn't C#, the code after
//!   it can get wrong names: after a `void Old() {` there, a method `M` of `class C` can be `Old.M`.
//!   So adding such a branch can change the `id` of mutants in unchanged code below it.
//! - The grammar doesn't parse the code from an `#else` or `#elif` to the `#endif`. There:
//!   - A line that looks like such a directive counts as one, even inside a comment or string of
//!     several lines.
//!   - A mutant has the node type `preproc_else`.
//!   - Its function is the one around the whole `#if`, or the class. A function declared in that
//!     code adds no name: in `class C`, a mutant of an `N` declared after the `#else` is in `C`,
//!     not in `C.N`.
//!   - Every place with its text in such code of the same function or class counts for its
//!     occurrence index, also one in a comment or string. So a new function there can change its
//!     `id`.
//!   - Code that a commit moves into such a branch, or out of one, loses its history, also on
//!     unchanged lines, since its node type changes.

use tree_sitter::{Node, Tree};

use super::{Language, spaced_tokens};
use crate::locate::LocateError;

#[derive(Debug)]
pub(crate) struct CSharp;

impl Language for CSharp {
    fn grammar(&self) -> tree_sitter::Language {
        tree_sitter_c_sharp::LANGUAGE.into()
    }

    fn is_line_terminator(&self, c: char) -> bool {
        matches!(c, '\n' | '\r' | '\u{85}' | '\u{2028}' | '\u{2029}')
    }

    fn check_locations(&self, source: &str, tree: &Tree) -> Result<(), LocateError> {
        // Spares the walk for nearly all files.
        if source.contains('#') && renumbers_lines(source, tree) {
            return Err(LocateError::RenumberedLines);
        }
        Ok(())
    }

    fn is_function(&self, node: Node) -> bool {
        matches!(
            node.kind(),
            "method_declaration"
                | "constructor_declaration"
                | "destructor_declaration"
                | "operator_declaration"
                | "conversion_operator_declaration"
                | "property_declaration"
                | "indexer_declaration"
                | "event_declaration"
                | "local_function_statement"
                | "lambda_expression"
                | "anonymous_method_expression"
        )
    }

    fn name(&self, source: &str, node: Node) -> Option<String> {
        let field = |field: &str| Some(spaced_tokens(source, node.child_by_field_name(field)?));
        let name = match node.kind() {
            "class_declaration"
            | "struct_declaration"
            | "record_declaration"
            | "union_declaration"
            | "interface_declaration"
            | "enum_declaration"
            | "constructor_declaration"
            | "local_function_statement" => field("name"),
            "method_declaration" | "property_declaration" | "event_declaration" => {
                field("name").map(|name| explicit_interface(source, node) + &name)
            }
            "destructor_declaration" => field("name").map(|name| format!("~{name}")),
            "operator_declaration" => {
                field("operator").map(|symbol| operator(source, node, &symbol))
            }
            "conversion_operator_declaration" => {
                field("type").map(|to| operator(source, node, &to))
            }
            "indexer_declaration" => Some(explicit_interface(source, node) + "this[]"),
            "lambda_expression" | "anonymous_method_expression" => {
                assigned_name(node).map(|name| spaced_tokens(source, name))
            }
            _ => None,
        };
        // Error recovery can leave a name empty.
        name.filter(|name| !name.is_empty())
    }

    fn call_assigned_name(&self, source: &str, function: Node) -> Option<String> {
        let mut value = function;
        loop {
            let Some(call) = call_of(with_wrappers(value)) else {
                // `value` is no argument. That is the end, unless it is a call itself.
                return (value != function)
                    .then(|| assigned_name(value))
                    .flatten()
                    .map(|name| spaced_tokens(source, name));
            };
            value = call;
        }
    }
}

/// Whether a `#line` directive gives lines other numbers. `#line hidden` and `#line default`
/// don't.
fn renumbers_lines(source: &str, tree: &Tree) -> bool {
    // Not recursive, since a long chain of operators is nested deep enough to overflow the stack.
    let mut cursor = tree.walk();
    loop {
        let node = cursor.node();
        let renumbers = match node.kind() {
            "preproc_line" => node
                .children(&mut node.walk())
                .any(|child| child.kind() == "integer_literal"),
            // One token for everything from an `#else` or `#elif` to the `#endif`.
            "preproc_else" => source[node.byte_range()]
                .split(|c| CSharp.is_line_terminator(c))
                .any(is_renumbering_directive),
            _ => false,
        };
        if renumbers {
            return true;
        }
        if cursor.goto_first_child() {
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return false;
            }
        }
    }
}

/// Whether `line` is a directive such as `#line 200` or `#line (1, 1) - (2, 3) "a.razor"`.
fn is_renumbering_directive(line: &str) -> bool {
    let Some(argument) = line
        .trim_start()
        .strip_prefix('#')
        .and_then(|directive| directive.trim_start().strip_prefix("line"))
    else {
        return false;
    };
    let number = argument.trim_start();
    number.starts_with('(')
        || (number.len() < argument.len() && number.starts_with(|c: char| c.is_ascii_digit()))
}

/// The interface that `member` implements explicitly, with its dot, such as `IList.`. Empty for
/// other members.
fn explicit_interface(source: &str, member: Node) -> String {
    let mut cursor = member.walk();
    member
        .children(&mut cursor)
        .find(|child| child.kind() == "explicit_interface_specifier")
        .map(|interface| spaced_tokens(source, interface))
        .unwrap_or_default()
}

/// The name of the operator that `declaration` declares, for its symbol or the type it converts
/// to. The `checked` form is another operator than the one without.
fn operator(source: &str, declaration: Node, symbol: &str) -> String {
    let checked = declaration
        .children(&mut declaration.walk())
        .any(|child| child.kind() == "checked");
    let checked = if checked { "checked " } else { "" };
    explicit_interface(source, declaration) + &format!("operator {checked}{symbol}")
}

/// The name of the variable, field or member that `value` is assigned to.
fn assigned_name(value: Node) -> Option<Node> {
    let value = with_wrappers(value);
    let parent = value.parent()?;
    match parent.kind() {
        // The value has no field of its own, but it can't be taken for the name.
        "variable_declarator" => parent.child_by_field_name("name"),
        // Deconstruction takes the value apart, so what is on the left does not name it.
        "assignment_expression" if parent.child_by_field_name("right") == Some(value) => parent
            .child_by_field_name("left")
            .filter(|left| !matches!(left.kind(), "tuple_expression" | "declaration_expression")),
        // `H = value` in `cart with { H = value }`. It has no fields, but its name comes first.
        "with_initializer" => parent.named_child(0),
        // `new { H = value }`. All members are its direct children, so the name is the one before.
        "anonymous_object_creation_expression" => {
            let mut before = std::iter::successors(value.prev_sibling(), Node::prev_sibling)
                .filter(|node| !node.is_extra());
            before.next().filter(|node| node.kind() == "=")?;
            before.next()
        }
        _ => None,
    }
}

/// The call or constructor that `value` is an argument of.
fn call_of(value: Node) -> Option<Node> {
    let argument = value.parent().filter(|p| p.kind() == "argument")?;
    let list = argument.parent().filter(|p| p.kind() == "argument_list")?;
    list.parent().filter(|call| {
        matches!(
            call.kind(),
            "invocation_expression"
                | "object_creation_expression"
                | "implicit_object_creation_expression"
        )
    })
}

/// The outermost node around `value` that still evaluates to it, such as `(Func<int>)(value)`.
fn with_wrappers(mut value: Node) -> Node {
    while let Some(parent) = value.parent()
        && match parent.kind() {
            "parenthesized_expression"
            | "as_expression"
            | "checked_expression"
            | "unsafe_expression" => true,
            // Not the condition: `value?.Count` evaluates to `Count`.
            "conditional_access_expression" => {
                parent.child_by_field_name("condition") != Some(value)
            }
            // The type is a child too, but never what is asked about.
            "cast_expression" => parent.child_by_field_name("value") == Some(value),
            // Only `value!`, not `value++`.
            "postfix_unary_expression" => parent
                .child(parent.child_count().saturating_sub(1))
                .is_some_and(|operator| operator.kind() == "!"),
            _ => false,
        }
    {
        value = parent;
    }
    value
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use crate::locate::{LocateError, MutatedNode, SourceFile};
    use crate::report::{Location, Position};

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

    fn parse(source: &str) -> SourceFile<'_> {
        SourceFile::parse("A.cs", source).unwrap()
    }

    /// The first place of `x > 0`.
    fn find(source: &str) -> MutatedNode<'_> {
        parse(source).occurrences("x > 0").swap_remove(0)
    }

    /// The code and names, checked for syntax errors so that a case is not about recovery.
    fn assert_names(cases: &[(&str, Option<&str>)]) {
        for &(source, expected) in cases {
            assert!(!parse(source).has_errors(), "{source}");
            assert_eq!(find(source).function.as_deref(), expected, "{source}");
        }
    }

    #[test]
    fn counts_lines_and_columns_like_stryker_net() {
        for (source, start, end) in [
            // UTF-16: `é` is one code unit and two bytes, `👕` two code units and four bytes.
            ("var é = \"👕\" + (x > 0);", (1, 17), (1, 22)),
            ("a();\r\nb();\r\nvar t = x > 0;", (3, 9), (3, 14)),
            ("a();\rb();\nvar t = x > 0;", (3, 9), (3, 14)),
            // These end a line even inside a string or a comment.
            ("var s = \"\"; // c\u{85}var t = x > 0;", (2, 9), (2, 14)),
            ("// c\u{2028}var t = x > 0;", (2, 9), (2, 14)),
            ("// c\u{2029}var t = x > 0;", (2, 9), (2, 14)),
        ] {
            let node = parse(source).locate(location(start, end)).unwrap();

            assert_eq!(node.text, "x > 0", "{source:?}");
            assert_eq!(node.node_type, "binary_expression", "{source:?}");
            assert_eq!(node.node_range, node.range, "{source:?}");
        }
    }

    #[test]
    fn locates_the_nodes_stryker_net_mutates() {
        let source = "class C { void M() { if (!ok) { Run(a, \"\"); } i++; } }";
        for (text, node_type) in [
            // An argument spans the same bytes as its value.
            ("\"\"", "string_literal"),
            ("!ok", "prefix_unary_expression"),
            ("i++", "postfix_unary_expression"),
            ("Run(a, \"\");", "expression_statement"),
            ("{ Run(a, \"\"); }", "block"),
            ("if (!ok) { Run(a, \"\"); }", "if_statement"),
        ] {
            let node = parse(source).occurrences(text).swap_remove(0);

            assert_eq!(node.node_type, node_type, "{text}");
            assert_eq!(node.node_range, node.range, "{text}");
        }
    }

    #[test]
    fn names_the_enclosing_member() {
        assert_names(&[
            ("var y = x > 0;", None),
            ("class C { void M() { var y = x > 0; } }", Some("C.M")),
            ("class C { bool M() => x > 0; }", Some("C.M")),
            ("class C { bool M<T>(T t) => x > 0; }", Some("C.M")),
            ("class C<T> { bool y = x > 0; }", Some("C")),
            ("struct S { bool M() => x > 0; }", Some("S.M")),
            ("record R(int A) { bool M() => x > 0; }", Some("R.M")),
            ("record struct R { bool M() => x > 0; }", Some("R.M")),
            ("union U(A, B) { bool M() => x > 0; }", Some("U.M")),
            ("interface I { bool M() => x > 0; }", Some("I.M")),
            ("enum E { A = x > 0 ? 1 : 0 }", Some("E")),
            ("class O { class C { bool M() => x > 0; } }", Some("O.C.M")),
            (
                "namespace N { class C { bool M() => x > 0; } }",
                Some("C.M"),
            ),
            ("namespace N; class C { bool M() => x > 0; }", Some("C.M")),
            ("class C { C() { var y = x > 0; } }", Some("C.C")),
            ("class C { C() : base(x > 0) { } }", Some("C.C")),
            ("class C { ~C() { var y = x > 0; } }", Some("C.~C")),
            (
                "class C { public static C operator +(C a, C b) => F(x > 0); }",
                Some("C.operator +"),
            ),
            (
                "class C { public static implicit operator int(C c) => x > 0 ? 1 : 0; }",
                Some("C.operator int"),
            ),
            (
                "class C { public static implicit operator (int a, N.T<U> @b)(C c) => F(x > 0); }",
                Some("C.operator (int a,N.T<U>@b)"),
            ),
            (
                "class C { public static implicit operator ( int/* c */a,\n  int\n b )(C c) => F(x > 0); }",
                Some("C.operator (int a,int b)"),
            ),
            (
                "class C { public static C operator checked -(C a) => F(x > 0); }",
                Some("C.operator checked -"),
            ),
            (
                "class C { public static explicit operator checked int(C c) => x > 0 ? 1 : 0; }",
                Some("C.operator checked int"),
            ),
            (
                "class C { static C I.operator checked +(C a, C b) => F(x > 0); }",
                Some("C.I.operator checked +"),
            ),
            ("class C { bool P => x > 0; }", Some("C.P")),
            ("class C { bool P { get { return x > 0; } } }", Some("C.P")),
            ("class C { bool P { set => y = x > 0; } }", Some("C.P")),
            ("class C { bool P { get; } = x > 0; }", Some("C.P")),
            ("class C { bool this[int x] => x > 0; }", Some("C.this[]")),
            (
                "class C { event H E { add { var y = x > 0; } remove { } } }",
                Some("C.E"),
            ),
            ("class C { void M() { bool L() => x > 0; } }", Some("C.M.L")),
            ("bool L() => x > 0;", Some("L")),
            ("class C { void I.M() { var y = x > 0; } }", Some("C.I.M")),
            ("class C { bool I<T>.P => x > 0; }", Some("C.I<T>.P")),
            (
                "class C { bool I<(int a, int b)>.P => x > 0; }",
                Some("C.I<(int a,int b)>.P"),
            ),
            (
                "class C { bool I.this[int x] => x > 0; }",
                Some("C.I.this[]"),
            ),
        ]);
    }

    #[test]
    fn names_a_lambda_after_what_it_is_assigned_to() {
        assert_names(&[
            ("Func<int, bool> f = x => x > 0;", Some("f")),
            ("class C { Func<int, bool> f = x => x > 0; }", Some("C.f")),
            (
                "class C { F f = delegate (int x) { return x > 0; }; }",
                Some("C.f"),
            ),
            ("class C { void M() { f = x => x > 0; } }", Some("C.M.f")),
            (
                "class C { void M() { e.Changed += x => x > 0; } }",
                Some("C.M.e.Changed"),
            ),
            (
                "class C { object o = new Foo { H = x => x > 0 }; }",
                Some("C.H"),
            ),
            ("class C { R r = b with { H = x => x > 0 }; }", Some("C.H")),
            (
                "class C { object o = new { H = (F)(x => x > 0) }; }",
                Some("C.H"),
            ),
            (
                "class C { object o = new { G = 1, a.B, H /* c */ = /* c */ (F)(x => x > 0) }; }",
                Some("C.H"),
            ),
            (
                "class C { R r = b with { G = 1, H = (F)(x => x > 0) }; }",
                Some("C.H"),
            ),
            // No space inside a string, also where an escape sequence splits it.
            (
                "class C { void M() { d[\"a\\tb c\"] = x => x > 0; } }",
                Some("C.M.d[\"a\\tb c\"]"),
            ),
            (
                "class C { void M() { d[new K()] = x => x > 0; } }",
                Some("C.M.d[new K()]"),
            ),
            ("var f = (Func<int, bool>)((x) => x > 0);", Some("f")),
            ("Func<int, bool> f = (x => x > 0)!;", Some("f")),
            // Calling the lambda does not name it, and neither does another one around it.
            ("var y = ((Func<bool>)(() => x > 0))();", None),
            (
                "class C { void M() { list.Any(x => x > 0); } }",
                Some("C.M"),
            ),
        ]);
    }

    #[test]
    fn names_a_lambda_after_the_call_it_is_passed_to() {
        assert_names(&[
            (
                "class C { static Lazy<bool> a = new Lazy<bool>(() => x > 0); }",
                Some("C.a"),
            ),
            (
                "class C { static Lazy<bool> a = new(() => x > 0); }",
                Some("C.a"),
            ),
            (
                "class C { static F a = Memo(Wrap(x => x > 0)); }",
                Some("C.a"),
            ),
            (
                "class C { static F a = (F)Memo(1, x => x > 0)!; }",
                Some("C.a"),
            ),
            ("var a = items.Where(x => x > 0);", Some("a")),
            // `?.`, `checked` and `unsafe` around the call are part of the assigned value.
            ("var a = items?.Where(x => x > 0);", Some("a")),
            ("var a = o?.items?.Where(x => x > 0);", Some("a")),
            ("var a = o?.items.Where(x => x > 0)!;", Some("a")),
            ("var a = o?[0]?.Where(x => x > 0);", Some("a")),
            ("var a = checked(Sum(x => x > 0));", Some("a")),
            ("var a = unsafe(Sum(x => x > 0));", Some("a")),
            ("var a = unchecked((int)items?.Sum(x => x > 0));", Some("a")),
            (
                "class C { R r = b with { H = Memo(x => x > 0) }; }",
                Some("C.H"),
            ),
            (
                "class C { object o = new { H = Memo(x => x > 0) }; }",
                Some("C.H"),
            ),
            // A property names what is in it already.
            ("class C { F P { get; } = Memo(x => x > 0); }", Some("C.P")),
            // Local variables are not names: the method around them is enough.
            (
                "class C { void M() { var a = items.Where(x => x > 0); } }",
                Some("C.M"),
            ),
            // Only a direct argument of the assigned call is named after it.
            ("var a = items.Where(x => x > 0).ToList();", None),
            ("var a = items?.Where(x => x > 0).ToList();", None),
            ("var a = items?.Where(x => x > 0)?.Count;", None),
            ("var a = Get(x => x > 0)?.Count;", None),
            ("var a = Get(x => x > 0)?.Run();", None),
            (
                "class C { object o = new { G = 1, Memo(x => x > 0).H }; }",
                Some("C"),
            ),
            ("var a = Memo(new[] { (F)(x => x > 0) });", None),
            ("app.MapGet(\"/\", x => x > 0);", None),
            // Deconstruction takes the value apart, so what is on the left does not name it.
            ("var (a, b) = Memo(x => x > 0);", None),
            ("(a, b) = Memo(x => x > 0);", None),
        ]);
    }

    #[test]
    fn a_line_directive_that_renumbers_fails_the_file() {
        for source in [
            "#line 200\nvar y = x > 0;",
            "class C\n{\n    # line 200 \"a.cs\"\n    bool y = x > 0;\n}",
            "#line (1, 1) - (2, 3) \"a.razor\"\nvar y = x > 0;",
            "#if A\n#line 200\n#endif\nvar y = x > 0;",
            "#if A\n#else\n#line 200\nvar y = x > 0;\n#endif",
            "#if A\r\n#elif B\r\n  # line 200 \"a.cs\"\r\nvar y = x > 0;\r\n#endif",
            "#if A\n#else\n#line(1, 1) - (2, 3) \"a.razor\"\nvar y = x > 0;\n#endif",
            "#if A\n#else\n#if B\n#else\n#line 200\n#endif\n#endif\nvar y = x > 0;",
            // A known limitation: this is only a string.
            "#if A\n#else\nvar s = @\"\n#line 200\n\";\n#endif",
        ] {
            let error = SourceFile::parse("A.cs", source).unwrap_err();

            assert!(matches!(error, LocateError::RenumberedLines), "{source}");
        }
        for source in [
            "#line hidden\nvar y = x > 0;\n#line default",
            "// #line 200\nvar s = \"#line 200\";",
            "var s = @\"\n#line 200\n\";",
            "#if A\n#else\n#line hidden\nvar y = x > 0;\n#line default\n#endif",
            "#if A\n#else\n// #line 200\nvar s = \"#line 200\";\n#endif",
        ] {
            assert!(SourceFile::parse("A.cs", source).is_ok(), "{source}");
        }
    }

    #[test]
    fn deeply_nested_code_does_not_overflow_the_stack() {
        let sum = format!("var y = 1{};\n", " + 1".repeat(100_000));

        let hidden = format!("#line hidden\n{sum}");
        assert!(SourceFile::parse("A.cs", &hidden).is_ok());

        let renumbered = format!("{sum}#line 200\n");
        let error = SourceFile::parse("A.cs", &renumbered).unwrap_err();
        assert!(matches!(error, LocateError::RenumberedLines));
    }
}
