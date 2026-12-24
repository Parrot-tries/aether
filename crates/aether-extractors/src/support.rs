//! Shared helpers for the tree-sitter extractors.
//!
//! These helpers deliberately do no language-specific guessing. They give each
//! extractor the same safe primitives for slicing source text, building symbol
//! keys, trimming signatures, counting branch nodes, and reporting parse errors.

use std::collections::HashMap;

use tree_sitter::{Node, Parser, Tree};

use crate::{
    ExtractError, ExtractInput, ExtractedFile, ExtractedRelationship, Language, SymbolKind,
};

/// Parse `source` and reject any tree that contains syntax errors or missing nodes.
///
/// Returning an error is preferable to publishing partial symbols from a file
/// that the grammar could not understand reliably. The caller records the file
/// as skipped and keeps any previous good rows.
pub(crate) fn parse_source(
    parser: &mut Parser,
    language: tree_sitter::Language,
    input: &ExtractInput<'_>,
    expected: Language,
) -> Result<Tree, ExtractError> {
    parser.set_language(&language).map_err(|error| {
        extraction_error(
            expected,
            input,
            format!("grammar could not be loaded: {error}"),
        )
    })?;
    let tree = parser
        .parse(input.source, None)
        .ok_or_else(|| extraction_error(expected, input, "parser returned no syntax tree"))?;
    if tree.root_node().has_error() {
        return Err(extraction_error(
            expected,
            input,
            "source contains syntax errors or missing nodes for this grammar; the file was skipped",
        ));
    }
    Ok(tree)
}

/// Build the extractor error type for a failed parse or translation.
pub(crate) fn extraction_error(
    language: Language,
    input: &ExtractInput<'_>,
    message: impl Into<String>,
) -> ExtractError {
    ExtractError::ExtractionFailed {
        language,
        path: input.relative_path.to_path_buf(),
        message: message.into(),
    }
}

/// Finish an extraction with the file metadata copied from the input.
pub(crate) fn finish_extraction(
    input: &ExtractInput<'_>,
    symbols: Vec<crate::ExtractedSymbol>,
    relationships: Vec<ExtractedRelationship>,
) -> ExtractedFile {
    ExtractedFile {
        path: input.relative_path.to_path_buf(),
        language: input.language,
        content_hash: input.content_hash.to_owned(),
        size_bytes: input.size_bytes,
        mtime_ns: input.mtime_ns,
        line_count: input.line_count,
        is_generated: input.is_generated,
        symbols,
        relationships,
    }
}

/// Borrow the source text covered by a node, or an empty string if the range is invalid.
pub(crate) fn text<'a>(node: Node<'_>, source: &'a str) -> &'a str {
    source.get(node.byte_range()).unwrap_or("")
}

/// Collapse all whitespace runs into single spaces and trim the ends.
pub(crate) fn compact(value: &str) -> String {
    value.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Truncate by characters, appending an ellipsis when text is cut.
pub(crate) fn truncate_chars(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_owned()
    } else {
        let mut result: String = value.chars().take(max_chars).collect();
        result.push('…');
        result
    }
}

/// Build a stable symbol key and advance its per-file ordinal.
///
/// The key is `<scope>:<kind>:<name>:<ordinal>`. `scope` is empty for
/// file-level declarations. Ordinals distinguish same-named declarations in
/// the same scope without depending on line numbers.
pub(crate) fn next_symbol_key(
    ordinals: &mut HashMap<String, usize>,
    scope: &str,
    kind: SymbolKind,
    name: &str,
) -> String {
    let base = if scope.is_empty() {
        format!("{}:{name}", kind.as_str())
    } else {
        format!("{scope}:{}:{name}", kind.as_str())
    };
    let ordinal = ordinals.entry(base.clone()).or_insert(0);
    let key = format!("{base}:{ordinal}");
    *ordinal += 1;
    key
}

/// Join a qualified scope with a name using the language's separator.
pub(crate) fn qualified(scope: &str, separator: &str, name: &str) -> String {
    if scope.is_empty() {
        name.to_owned()
    } else {
        format!("{scope}{separator}{name}")
    }
}

/// Take the declaration text before the first present body/value field.
///
/// Trailing braces, equals signs, colons, semicolons, and commas are removed.
/// When none of the fields exist, the first non-empty line of the node is used
/// instead. The result is always single-line and bounded in length.
pub(crate) fn signature_before(node: Node<'_>, source: &str, fields: &[&str]) -> Option<String> {
    for field in fields {
        if let Some(marker) = node.child_by_field_name(field) {
            let start = node.start_byte();
            let Some(raw) = source.get(start..marker.start_byte()) else {
                continue;
            };
            let signature = trim_signature(raw);
            if !signature.is_empty() {
                return Some(truncate_chars(&compact(signature), 500));
            }
        }
    }
    first_line_signature(node, source)
}

/// Trim whitespace and declaration punctuation from the end of a signature.
pub(crate) fn trim_signature(raw: &str) -> &str {
    raw.trim().trim_end_matches(|character: char| {
        character.is_whitespace() || matches!(character, '{' | '=' | ':' | ';' | ',')
    })
}

/// Use the first non-empty line of a node as a fallback signature.
pub(crate) fn first_line_signature(node: Node<'_>, source: &str) -> Option<String> {
    let raw = text(node, source);
    let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = trim_signature(line);
    if line.is_empty() {
        None
    } else {
        Some(truncate_chars(&compact(line), 500))
    }
}

/// Count nodes of the given kinds inside `root`, including `root` itself.
///
/// Traversal is iterative so deeply nested expressions cannot overflow the
/// stack. The result is used only as a documented complexity proxy.
pub(crate) fn count_kinds(root: Node<'_>, kinds: &[&str]) -> u32 {
    let mut count = 0_u32;
    let mut stack = vec![root];
    while let Some(node) = stack.pop() {
        if kinds.contains(&node.kind()) {
            count = count.saturating_add(1);
        }
        let mut cursor = node.walk();
        for child in node.named_children(&mut cursor) {
            stack.push(child);
        }
    }
    count
}

/// Shorten a source snippet for relationship evidence.
pub(crate) fn evidence(node: Node<'_>, source: &str) -> String {
    truncate_chars(&compact(text(node, source)), 160)
}

/// Path-specific extraction error for a grammar mismatch.
pub(crate) fn language_mismatch(expected: Language, actual: Language) -> ExtractError {
    ExtractError::LanguageMismatch { expected, actual }
}
