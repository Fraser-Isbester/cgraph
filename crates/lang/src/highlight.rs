//! Which part of a source text is what, for display.

use crate::outline::{Language, is_comment, parse};
use serde::Serialize;
use tree_sitter::Node;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Class {
    /// Punctuation, spaces, and names that are nothing in particular.
    Plain,
    Comment,
    Keyword,
    String,
    /// Numbers, and constants such as `true` and `None`.
    Literal,
    Type,
    /// The name of a function where it is defined or called.
    Function,
}

/// The whole text as consecutive runs, with lengths in UTF-16 units as in JavaScript. `None`
/// when the text is too large to parse.
pub fn highlight(language: Language, source: &[u8]) -> Option<Vec<(u32, Class)>> {
    let (text, tree) = parse(language, source)?;
    let mut runs: Vec<(u32, Class)> = Vec::new();
    let mut push = |part: &str, class: Class| {
        let length = part.encode_utf16().count() as u32;
        match runs.last_mut() {
            _ if length == 0 => {}
            Some(last) if last.1 == class => last.0 += length,
            _ => runs.push((length, class)),
        }
    };
    let mut done = 0;
    let mut cursor = tree.walk();
    'walk: loop {
        let node = cursor.node();
        let class = classify(node);
        if class.is_none() && cursor.goto_first_child() {
            continue;
        }
        let range = node.byte_range();
        if range.start >= done {
            push(&text[done..range.start], Class::Plain);
            push(&text[range.clone()], class.unwrap_or(Class::Plain));
            done = range.end;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                break 'walk;
            }
        }
    }
    push(&text[done..], Class::Plain);
    Some(runs)
}

/// What a node is as a whole, or `None` to look at its parts.
fn classify(node: Node) -> Option<Class> {
    let kind = node.kind();
    if is_comment(kind) {
        return Some(Class::Comment);
    }
    if !node.is_named() {
        let word = kind.starts_with(|c: char| c.is_ascii_alphabetic());
        // Strings that code is embedded in come in parts: `f"`, the text, and `"`.
        let quote =
            node.parent().is_some_and(|p| p.kind() == "string") && kind.contains(['"', '\'']);
        let quote = quote || kind == "`";
        let word = word || kind == "#!";
        return match (word, quote) {
            (_, true) => Some(Class::String),
            (true, _) => Some(Class::Keyword),
            _ => None,
        };
    }
    match kind {
        "string" => {
            let mut cursor = node.walk();
            let embeds = node.named_children(&mut cursor).any(|c| c.kind() == "interpolation");
            (!embeds).then_some(Class::String)
        }
        "string_start"
        | "string_content"
        | "string_end"
        | "string_literal"
        | "char_literal"
        | "raw_string_literal"
        | "interpreted_string_literal"
        | "string_fragment"
        | "escape_sequence"
        | "regex"
        | "rune_literal" => Some(Class::String),
        "integer" | "float" | "integer_literal" | "float_literal" | "int_literal"
        | "imaginary_literal" | "boolean_literal" | "true" | "false" | "none" | "nil" | "iota"
        | "number" | "null" | "undefined" => Some(Class::Literal),
        "type_identifier" | "primitive_type" | "predefined_type" => Some(Class::Type),
        "self" | "super" | "crate" | "mutable_specifier" | "this" => Some(Class::Keyword),
        "identifier"
        | "field_identifier"
        | "property_identifier"
        | "private_property_identifier" => name(node),
        _ => None,
    }
}

fn name(node: Node) -> Option<Class> {
    let parent = node.parent()?;
    let is = |of: Node, field: &str| of.child_by_field_name(field).is_some_and(|c| c == node);
    match parent.kind() {
        "function_definition"
        | "function_item"
        | "function_declaration"
        | "method_declaration"
        | "function_signature_item"
        | "macro_definition"
        | "generator_function_declaration"
        | "method_definition"
        | "method_signature"
        | "abstract_method_signature"
        | "function_signature"
            if is(parent, "name") =>
        {
            Some(Class::Function)
        }
        "class_definition" if is(parent, "name") => Some(Class::Type),
        "type" => Some(Class::Type),
        // `const run = () => ..`
        "variable_declarator" | "public_field_definition"
            if ["name", "property"].iter().any(|f| is(parent, f)) =>
        {
            let value = parent.child_by_field_name("value")?;
            matches!(value.kind(), "arrow_function" | "function_expression")
                .then_some(Class::Function)
        }
        // `<Widget />`
        "jsx_opening_element" | "jsx_closing_element" | "jsx_self_closing_element"
            if is(parent, "name") =>
        {
            Some(Class::Type)
        }
        "macro_invocation" if is(parent, "macro") => Some(Class::Function),
        "call" | "call_expression" if is(parent, "function") => Some(Class::Function),
        "new_expression" if is(parent, "constructor") => Some(Class::Type),
        // The last part of `a.b.c()` or `a::b::c()`.
        "attribute"
        | "selector_expression"
        | "field_expression"
        | "scoped_identifier"
        | "member_expression"
            if ["attribute", "field", "name", "property"].iter().any(|f| is(parent, f)) =>
        {
            let call = parent.parent()?;
            let called = matches!(call.kind(), "call" | "call_expression")
                && call.child_by_field_name("function") == Some(parent);
            called.then_some(Class::Function)
        }
        _ => None,
    }
}
