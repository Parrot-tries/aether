//! Rust extractor backed by tree-sitter-rust.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Parser};

use crate::support::{
    compact, count_kinds, evidence, finish_extraction, first_line_signature, language_mismatch,
    next_symbol_key, parse_source, qualified, signature_before, text, truncate_chars,
};
use crate::{
    ExtractError, ExtractInput, ExtractedFile, ExtractedRelationship, ExtractedSymbol, Extractor,
    Language, RelationshipKind, SymbolKind, Visibility,
};

const RUST_BRANCH_KINDS: &[&str] = &[
    "if_expression",
    "match_expression",
    "while_expression",
    "loop_expression",
    "for_expression",
    "closure_expression",
];

/// Extractor for Rust source files.
#[derive(Debug, Default, Clone, Copy)]
pub struct RustExtractor;

impl Extractor for RustExtractor {
    fn language(&self) -> Language {
        Language::Rust
    }

    fn extract(&self, input: &ExtractInput<'_>) -> Result<ExtractedFile, ExtractError> {
        if input.language != Language::Rust {
            return Err(language_mismatch(Language::Rust, input.language));
        }
        let mut parser = Parser::new();
        let tree = parse_source(
            &mut parser,
            tree_sitter_rust::LANGUAGE.into(),
            input,
            Language::Rust,
        )?;
        let mut builder = RustBuilder::new(input);
        builder.visit(tree.root_node(), &Scope::root());
        builder.resolve_pending_impls();
        builder.collect_calls();
        Ok(finish_extraction(
            input,
            builder.symbols,
            builder.relationships,
        ))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Root,
    Namespace,
    Type,
    Trait,
    Impl,
    Callable,
    Other,
}

#[derive(Debug, Clone)]
struct Scope {
    kind: ScopeKind,
    key_path: String,
    qualified_path: String,
}

impl Scope {
    fn root() -> Self {
        Self {
            kind: ScopeKind::Root,
            key_path: String::new(),
            qualified_path: String::new(),
        }
    }

    fn container(&self, kind: ScopeKind, key: &str, qualified_name: &str) -> Self {
        Self {
            kind,
            key_path: key.to_owned(),
            qualified_path: qualified_name.to_owned(),
        }
    }
}

struct Declaration<'tree> {
    node: Node<'tree>,
    name: String,
    kind: SymbolKind,
    visibility: Option<Visibility>,
    is_exported: bool,
    documentation: Option<String>,
    complexity: u32,
    signature: Option<String>,
}

struct Callable<'tree> {
    key: String,
    body: Node<'tree>,
}

struct PendingImpl {
    type_name: String,
    trait_name: String,
    line: u32,
    evidence: String,
}

struct RustBuilder<'a, 'tree> {
    input: &'a ExtractInput<'a>,
    symbols: Vec<ExtractedSymbol>,
    relationships: Vec<ExtractedRelationship>,
    relation_seen: HashSet<(Option<String>, &'static str, String)>,
    ordinals: HashMap<String, usize>,
    callables: Vec<Callable<'tree>>,
    callable_ids: HashSet<usize>,
    pending_impls: Vec<PendingImpl>,
}

impl<'a, 'tree> RustBuilder<'a, 'tree> {
    fn new(input: &'a ExtractInput<'a>) -> Self {
        Self {
            input,
            symbols: Vec::new(),
            relationships: Vec::new(),
            relation_seen: HashSet::new(),
            ordinals: HashMap::new(),
            callables: Vec::new(),
            callable_ids: HashSet::new(),
            pending_impls: Vec::new(),
        }
    }

    fn source(&self) -> &'a str {
        self.input.source
    }

    fn add_symbol(&mut self, declaration: Declaration<'tree>, scope: &Scope) -> (String, String) {
        let key = next_symbol_key(
            &mut self.ordinals,
            &scope.key_path,
            declaration.kind,
            &declaration.name,
        );
        let qualified_name = qualified(&scope.qualified_path, "::", &declaration.name);
        let source = self.source();
        let signature = declaration.signature.or_else(|| {
            signature_before(declaration.node, source, &["body"]).or_else(|| {
                let raw = text(declaration.node, source);
                let line = raw.lines().map(str::trim).find(|line| !line.is_empty())?;
                Some(truncate_chars(&compact(line), 500))
            })
        });
        let node = declaration.node;
        self.symbols.push(ExtractedSymbol {
            symbol_key: key.clone(),
            name: declaration.name,
            qualified_name: qualified_name.clone(),
            kind: declaration.kind,
            start_line: node.start_position().row as u32 + 1,
            start_column: node.start_position().column as u32,
            end_line: node.end_position().row as u32 + 1,
            end_column: node.end_position().column as u32,
            start_byte: node.start_byte(),
            end_byte: node.end_byte(),
            signature,
            documentation: declaration.documentation,
            visibility: declaration.visibility,
            is_exported: declaration.is_exported,
            complexity: declaration.complexity,
        });
        (key, qualified_name)
    }

    #[allow(clippy::too_many_arguments)]
    fn add_relationship(
        &mut self,
        source: Option<String>,
        kind: RelationshipKind,
        target_name: String,
        target_symbol_key: Option<String>,
        source_line: Option<u32>,
        confidence: f32,
        evidence: Option<String>,
    ) {
        let target_name = target_name.trim().to_owned();
        if target_name.is_empty() {
            return;
        }
        let identity_target = target_symbol_key
            .clone()
            .unwrap_or_else(|| target_name.clone());
        let identity = (source.clone(), kind.as_str(), identity_target);
        if !self.relation_seen.insert(identity) {
            return;
        }
        self.relationships.push(ExtractedRelationship {
            source_symbol_key: source,
            kind,
            target_name,
            target_symbol_key,
            source_line,
            confidence,
            evidence,
        });
    }

    fn visit_children(&mut self, node: Node<'tree>, scope: &Scope) {
        let mut cursor = node.walk();
        let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
        for child in children {
            self.visit(child, scope);
        }
    }

    fn visit(&mut self, node: Node<'tree>, scope: &Scope) {
        match node.kind() {
            "function_item" | "function_signature_item" => self.handle_function(node, scope),
            "struct_item" => {
                self.handle_type(node, scope, SymbolKind::Struct, ScopeKind::Type);
            }
            "union_item" => {
                self.handle_type(node, scope, SymbolKind::Union, ScopeKind::Type);
            }
            "enum_item" => {
                self.handle_type(node, scope, SymbolKind::Enum, ScopeKind::Other);
            }
            "trait_item" => {
                self.handle_type(node, scope, SymbolKind::Trait, ScopeKind::Trait);
            }
            "impl_item" => self.handle_impl(node, scope),
            "mod_item" => self.handle_module(node, scope),
            "type_item" => self.handle_type_alias(node, scope),
            "const_item" => self.handle_value(node, scope, SymbolKind::Constant),
            "static_item" => self.handle_value(node, scope, SymbolKind::Static),
            "macro_definition" => self.handle_macro(node, scope),
            "use_declaration" => self.handle_use(node),
            "extern_crate_declaration" => self.handle_extern_crate(node),
            "field_declaration" if scope.kind == ScopeKind::Type => {
                self.handle_field(node, scope);
            }
            "line_comment" | "block_comment" | "attribute_item" | "ERROR" => {}
            _ => self.visit_children(node, scope),
        }
    }

    fn handle_function(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let kind = match scope.kind {
            ScopeKind::Type | ScopeKind::Trait | ScopeKind::Impl => SymbolKind::Method,
            _ => SymbolKind::Function,
        };
        let source = self.source();
        let mut visibility = rust_visibility(node, source);
        if visibility.is_none() && scope.kind == ScopeKind::Trait {
            visibility = Some(Visibility::Public);
        }
        let is_exported = matches!(visibility, Some(Visibility::Public))
            && node
                .children(&mut node.walk())
                .any(|child| child.kind() == "visibility_modifier");
        let body = node.child_by_field_name("body");
        let complexity = body
            .map(|body| 1 + count_kinds(body, RUST_BRANCH_KINDS))
            .unwrap_or(0);
        let declaration = Declaration {
            node,
            name,
            kind,
            visibility,
            is_exported,
            documentation: rust_documentation(source, node),
            complexity,
            signature: None,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if let Some(body_node) = body {
            self.callable_ids.insert(node.id());
            self.callables.push(Callable {
                key: key.clone(),
                body: body_node,
            });
            let child_scope = scope.container(ScopeKind::Callable, &key, &qualified_name);
            self.visit(body_node, &child_scope);
        }
    }

    fn handle_type(
        &mut self,
        node: Node<'tree>,
        scope: &Scope,
        kind: SymbolKind,
        child_kind: ScopeKind,
    ) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let visibility = rust_visibility(node, source);
        let is_exported = matches!(visibility, Some(Visibility::Public));
        let declaration = Declaration {
            node,
            name,
            kind,
            visibility,
            is_exported,
            documentation: rust_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if let Some(body) = node.child_by_field_name("body") {
            let child_scope = scope.container(child_kind, &key, &qualified_name);
            self.visit(body, &child_scope);
        }
    }

    fn handle_type_alias(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let visibility = rust_visibility(node, source);
        let signature = signature_before(node, source, &["type", "value"])
            .or_else(|| first_line_signature(node, source));
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::TypeAlias,
            visibility,
            is_exported: matches!(visibility, Some(Visibility::Public)),
            documentation: rust_documentation(source, node),
            complexity: 0,
            signature,
        };
        self.add_symbol(declaration, scope);
    }

    fn handle_value(&mut self, node: Node<'tree>, scope: &Scope, kind: SymbolKind) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let visibility = rust_visibility(node, source);
        let signature = signature_before(node, source, &["value"])
            .or_else(|| first_line_signature(node, source));
        let declaration = Declaration {
            node,
            name,
            kind,
            visibility,
            is_exported: matches!(visibility, Some(Visibility::Public)),
            documentation: rust_documentation(source, node),
            complexity: 0,
            signature,
        };
        self.add_symbol(declaration, scope);
    }

    fn handle_macro(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Macro,
            visibility: None,
            is_exported: false,
            documentation: rust_documentation(source, node),
            complexity: 0,
            signature: signature_before(node, source, &["body"])
                .or_else(|| first_line_signature(node, source)),
        };
        self.add_symbol(declaration, scope);
    }

    fn handle_module(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let visibility = rust_visibility(node, source);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Module,
            visibility,
            is_exported: matches!(visibility, Some(Visibility::Public)),
            documentation: rust_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if let Some(body) = node.child_by_field_name("body") {
            let child_scope = scope.container(ScopeKind::Namespace, &key, &qualified_name);
            self.visit(body, &child_scope);
        }
    }

    fn handle_field(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let visibility = rust_visibility(node, source);
        let line = node.start_position().row as u32 + 1;
        let declaration = Declaration {
            node,
            name: name.clone(),
            kind: SymbolKind::Field,
            visibility,
            is_exported: matches!(visibility, Some(Visibility::Public)),
            documentation: rust_documentation(source, node),
            complexity: 0,
            signature: first_line_signature(node, source),
        };
        let (key, _) = self.add_symbol(declaration, scope);
        self.add_relationship(
            Some(scope.key_path.clone()),
            RelationshipKind::Contains,
            name,
            Some(key),
            Some(line),
            1.0,
            Some(truncate_chars(&compact(text(node, source)), 160)),
        );
    }

    fn handle_impl(&mut self, node: Node<'tree>, scope: &Scope) {
        let source = self.source();
        let type_node = node.child_by_field_name("type");
        let type_name = type_node
            .map(|type_node| rust_type_name(type_node, source))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "impl".to_owned());
        let trait_name = node
            .child_by_field_name("trait")
            .map(|trait_node| rust_type_name(trait_node, source))
            .filter(|name| !name.is_empty());
        if let Some(trait_name) = trait_name {
            self.pending_impls.push(PendingImpl {
                type_name: type_name.clone(),
                trait_name,
                line: node.start_position().row as u32 + 1,
                evidence: truncate_chars(&compact(text(node, source)), 160),
            });
        }
        let type_key = type_name.replace(char::is_whitespace, "");
        let impl_key = if scope.key_path.is_empty() {
            format!("impl:{type_key}")
        } else {
            format!("{}:impl:{type_key}", scope.key_path)
        };
        let impl_scope = Scope {
            kind: ScopeKind::Impl,
            key_path: impl_key,
            qualified_path: qualified(&scope.qualified_path, "::", &type_name),
        };
        if let Some(body) = node.child_by_field_name("body") {
            self.visit(body, &impl_scope);
        }
    }

    fn handle_use(&mut self, node: Node<'tree>) {
        let source = self.source();
        let raw = node
            .child_by_field_name("argument")
            .map(|argument| text(argument, source))
            .unwrap_or_else(|| {
                text(node, source)
                    .trim_start_matches("use")
                    .trim_end_matches(';')
            });
        let target: String = raw
            .chars()
            .filter(|character| !character.is_whitespace())
            .collect();
        self.add_relationship(
            None,
            RelationshipKind::Imports,
            target,
            None,
            Some(node.start_position().row as u32 + 1),
            1.0,
            Some(truncate_chars(&compact(raw), 160)),
        );
    }

    fn handle_extern_crate(&mut self, node: Node<'tree>) {
        let source = self.source();
        let target = node
            .child_by_field_name("name")
            .map(|name| text(name, source).trim().to_owned())
            .unwrap_or_else(|| {
                text(node, source)
                    .trim_start_matches("extern crate")
                    .trim_end_matches(';')
                    .trim()
                    .to_owned()
            });
        self.add_relationship(
            None,
            RelationshipKind::Imports,
            target,
            None,
            Some(node.start_position().row as u32 + 1),
            1.0,
            Some(truncate_chars(&compact(text(node, source)), 160)),
        );
    }

    fn resolve_pending_impls(&mut self) {
        let pending = std::mem::take(&mut self.pending_impls);
        for entry in pending {
            let mut candidates = self.symbols.iter().filter(|symbol| {
                symbol.name == entry.type_name
                    && matches!(
                        symbol.kind,
                        SymbolKind::Struct
                            | SymbolKind::Enum
                            | SymbolKind::Union
                            | SymbolKind::TypeAlias
                    )
            });
            let Some(symbol) = candidates.next() else {
                continue;
            };
            if candidates.next().is_some() {
                continue;
            }
            let source_key = symbol.symbol_key.clone();
            self.add_relationship(
                Some(source_key),
                RelationshipKind::Implements,
                entry.trait_name,
                None,
                Some(entry.line),
                0.9,
                Some(entry.evidence),
            );
        }
    }

    fn collect_calls(&mut self) {
        let callables = std::mem::take(&mut self.callables);
        let source = self.source();
        for callable in &callables {
            let mut stack = vec![callable.body];
            while let Some(node) = stack.pop() {
                if node.id() != callable.body.id() && self.callable_ids.contains(&node.id()) {
                    continue;
                }
                if node.kind() == "call_expression"
                    && let Some(function) = node.child_by_field_name("function")
                    && let Some(target) = call_target_name(function, source)
                {
                    self.add_relationship(
                        Some(callable.key.clone()),
                        RelationshipKind::Calls,
                        target,
                        None,
                        Some(node.start_position().row as u32 + 1),
                        1.0,
                        Some(evidence(node, source)),
                    );
                }
                let mut cursor = node.walk();
                let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
                stack.extend(children);
            }
        }
    }
}

fn rust_visibility(node: Node<'_>, source: &str) -> Option<Visibility> {
    let mut cursor = node.walk();
    for child in node.children(&mut cursor) {
        if child.kind() == "visibility_modifier" {
            let raw = text(child, source);
            if raw.starts_with("pub(") {
                return Some(Visibility::Internal);
            }
            return Some(Visibility::Public);
        }
    }
    None
}

fn rust_documentation(source: &str, node: Node<'_>) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let mut index = node.start_position().row as isize - 1;
    let mut docs: Vec<String> = Vec::new();
    while index >= 0 {
        let Some(line) = lines.get(index as usize) else {
            break;
        };
        let trimmed = line.trim();
        if let Some(rest) = trimmed
            .strip_prefix("///")
            .or_else(|| trimmed.strip_prefix("//!"))
        {
            docs.push(rest.strip_prefix(' ').unwrap_or(rest).to_owned());
            index -= 1;
        } else if trimmed.starts_with("#[") || trimmed.starts_with("#![") {
            index -= 1;
        } else {
            break;
        }
    }
    if docs.is_empty() {
        return None;
    }
    docs.reverse();
    let joined = docs.join("\n");
    let trimmed = joined.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn rust_type_name(node: Node<'_>, source: &str) -> String {
    match node.kind() {
        "type_identifier" | "identifier" => text(node, source).trim().to_owned(),
        "scoped_type_identifier" | "scoped_identifier" => node
            .child_by_field_name("name")
            .map(|name| text(name, source).trim().to_owned())
            .unwrap_or_default(),
        "generic_type" => node
            .named_child(0)
            .map(|inner| rust_type_name(inner, source))
            .unwrap_or_default(),
        "reference_type" | "pointer_type" => node
            .child_by_field_name("type")
            .map(|inner| rust_type_name(inner, source))
            .unwrap_or_default(),
        _ => {
            let mut stack = vec![node];
            let mut last = String::new();
            while let Some(current) = stack.pop() {
                if matches!(current.kind(), "type_identifier" | "identifier") {
                    let value = text(current, source).trim();
                    if !value.is_empty() {
                        last = value.to_owned();
                    }
                } else {
                    let mut cursor = current.walk();
                    let children: Vec<Node<'_>> = current.named_children(&mut cursor).collect();
                    for child in children.into_iter().rev() {
                        stack.push(child);
                    }
                }
            }
            last
        }
    }
}

fn call_target_name(node: Node<'_>, source: &str) -> Option<String> {
    let name = match node.kind() {
        "identifier" => text(node, source).trim().to_owned(),
        "field_expression" => node
            .child_by_field_name("field")
            .map(|field| text(field, source).trim().to_owned())
            .unwrap_or_default(),
        "scoped_identifier" => node
            .child_by_field_name("name")
            .map(|name| text(name, source).trim().to_owned())
            .unwrap_or_default(),
        "generic_function" => {
            let function = node.child_by_field_name("function")?;
            return call_target_name(function, source);
        }
        "parenthesized_expression" => {
            let inner = node.named_child(0)?;
            return call_target_name(inner, source);
        }
        _ => String::new(),
    };
    (!name.is_empty()).then_some(name)
}
