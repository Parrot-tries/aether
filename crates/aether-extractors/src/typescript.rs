//! TypeScript and TSX extractor backed by tree-sitter-typescript.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use tree_sitter::{Node, Parser};

use crate::support::{
    compact, count_kinds, evidence, finish_extraction, language_mismatch, next_symbol_key,
    parse_source, qualified, signature_before, text, truncate_chars,
};
use crate::{
    ExtractError, ExtractInput, ExtractedFile, ExtractedRelationship, ExtractedSymbol, Extractor,
    Language, RelationshipKind, SymbolKind, Visibility,
};

const TYPESCRIPT_BRANCH_KINDS: &[&str] = &[
    "if_statement",
    "for_statement",
    "for_in_statement",
    "while_statement",
    "do_statement",
    "switch_statement",
    "catch_clause",
    "ternary_expression",
];

/// Extractor for TypeScript and TSX source files.
#[derive(Debug, Default, Clone, Copy)]
pub struct TypeScriptExtractor;

impl Extractor for TypeScriptExtractor {
    fn language(&self) -> Language {
        Language::TypeScript
    }

    fn extract(&self, input: &ExtractInput<'_>) -> Result<ExtractedFile, ExtractError> {
        if input.language != Language::TypeScript {
            return Err(language_mismatch(Language::TypeScript, input.language));
        }
        let grammar = if has_extension(input.relative_path, "tsx") {
            tree_sitter_typescript::LANGUAGE_TSX.into()
        } else {
            tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()
        };
        let mut parser = Parser::new();
        let tree = parse_source(&mut parser, grammar, input, Language::TypeScript)?;
        let mut builder = TypeScriptBuilder::new(input);
        builder.visit(tree.root_node(), &Scope::root());
        builder.collect_calls();
        Ok(finish_extraction(
            input,
            builder.symbols,
            builder.relationships,
        ))
    }
}

fn has_extension(path: &Path, extension: &str) -> bool {
    path.extension()
        .and_then(|value| value.to_str())
        .is_some_and(|value| value.eq_ignore_ascii_case(extension))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ScopeKind {
    Root,
    Namespace,
    Type,
    Callable,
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

struct TypeScriptBuilder<'a, 'tree> {
    input: &'a ExtractInput<'a>,
    symbols: Vec<ExtractedSymbol>,
    relationships: Vec<ExtractedRelationship>,
    relation_seen: HashSet<(Option<String>, &'static str, String)>,
    ordinals: HashMap<String, usize>,
    callables: Vec<Callable<'tree>>,
    callable_ids: HashSet<usize>,
}

impl<'a, 'tree> TypeScriptBuilder<'a, 'tree> {
    fn new(input: &'a ExtractInput<'a>) -> Self {
        Self {
            input,
            symbols: Vec::new(),
            relationships: Vec::new(),
            relation_seen: HashSet::new(),
            ordinals: HashMap::new(),
            callables: Vec::new(),
            callable_ids: HashSet::new(),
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
        let qualified_name = qualified(&scope.qualified_path, ".", &declaration.name);
        let source = self.source();
        let signature = declaration.signature.or_else(|| {
            signature_before(declaration.node, source, &["body", "value"]).or_else(|| {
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
            "function_declaration" | "generator_function_declaration" | "function_signature" => {
                self.handle_function(node, scope)
            }
            "method_definition" => self.handle_method(node, scope),
            "method_signature" | "abstract_method_signature" => {
                self.handle_member_signature(node, scope, SymbolKind::Method);
            }
            "class_declaration" | "abstract_class_declaration" => self.handle_class(node, scope),
            "interface_declaration" => self.handle_interface(node, scope),
            "type_alias_declaration" => self.handle_type_alias(node, scope),
            "enum_declaration" => self.handle_enum(node, scope),
            "internal_module" | "module" | "namespace" => self.handle_namespace(node, scope),
            "import_statement" => self.handle_import(node),
            "export_statement" => self.handle_export(node, scope),
            "lexical_declaration" | "variable_declaration" => self.handle_variables(node, scope),
            "public_field_definition" => self.handle_class_field(node, scope),
            "property_signature" => self.handle_member_signature(node, scope, SymbolKind::Field),
            "comment" | "ERROR" => {}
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
        let source = self.source();
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let visibility = Some(if is_exported {
            Visibility::Public
        } else {
            Visibility::Private
        });
        let body = node.child_by_field_name("body");
        let complexity = body
            .map(|body| 1 + count_kinds(body, TYPESCRIPT_BRANCH_KINDS))
            .unwrap_or(0);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Function,
            visibility,
            is_exported,
            documentation: ts_documentation(source, node),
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

    fn handle_method(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = member_name_node(node) else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let kind = if name == "constructor" {
            SymbolKind::Constructor
        } else {
            SymbolKind::Method
        };
        let body = node.child_by_field_name("body");
        let complexity = body
            .map(|body| 1 + count_kinds(body, TYPESCRIPT_BRANCH_KINDS))
            .unwrap_or(0);
        let signature = ts_signature(node, source, body);
        let declaration = Declaration {
            node,
            name,
            kind,
            visibility: member_visibility(node, source),
            is_exported: false,
            documentation: ts_documentation(source, node),
            complexity,
            signature,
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

    fn handle_member_signature(&mut self, node: Node<'tree>, scope: &Scope, kind: SymbolKind) {
        if scope.kind != ScopeKind::Type {
            return;
        }
        let Some(name_node) = member_name_node(node) else {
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
            kind,
            visibility: member_visibility(node, source),
            is_exported: false,
            documentation: ts_documentation(source, node),
            complexity: 0,
            signature: signature_before(node, source, &["body"]),
        };
        self.add_symbol(declaration, scope);
    }

    fn handle_class(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Class,
            visibility: Some(if is_exported {
                Visibility::Public
            } else {
                Visibility::Private
            }),
            is_exported,
            documentation: ts_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        self.handle_heritage(node, &key, source);
        if let Some(body) = node.child_by_field_name("body") {
            let child_scope = scope.container(ScopeKind::Type, &key, &qualified_name);
            self.visit(body, &child_scope);
        }
    }

    fn handle_interface(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Interface,
            visibility: Some(if is_exported {
                Visibility::Public
            } else {
                Visibility::Private
            }),
            is_exported,
            documentation: ts_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        self.handle_heritage(node, &key, source);
        let body = node.child_by_field_name("body").or_else(|| {
            let mut cursor = node.walk();
            let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
            children
                .into_iter()
                .find(|child| child.kind() == "object_type")
        });
        if let Some(body) = body {
            let child_scope = scope.container(ScopeKind::Type, &key, &qualified_name);
            self.visit(body, &child_scope);
        }
    }

    fn handle_heritage(&mut self, node: Node<'tree>, source_key: &str, source: &str) {
        let mut cursor = node.walk();
        let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
        for child in children {
            if matches!(
                child.kind(),
                "class_heritage" | "extends_type_clause" | "interface_heritage"
            ) {
                self.visit_heritage_clause(child, source_key, source);
                continue;
            }
            let kind = match child.kind() {
                "extends_clause" => RelationshipKind::Inherits,
                "implements_clause" => RelationshipKind::Implements,
                _ => continue,
            };
            for target in clause_names(child, source) {
                self.add_relationship(
                    Some(source_key.to_owned()),
                    kind,
                    target,
                    None,
                    Some(child.start_position().row as u32 + 1),
                    1.0,
                    Some(truncate_chars(&compact(text(child, source)), 160)),
                );
            }
        }
    }

    fn visit_heritage_clause(&mut self, node: Node<'tree>, source_key: &str, source: &str) {
        let mut cursor = node.walk();
        let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
        for child in children {
            let kind = match child.kind() {
                "extends_clause" | "extends_type_clause" => RelationshipKind::Inherits,
                "implements_clause" => RelationshipKind::Implements,
                "class_heritage" | "interface_heritage" => {
                    self.visit_heritage_clause(child, source_key, source);
                    continue;
                }
                _ => continue,
            };
            for target in clause_names(child, source) {
                self.add_relationship(
                    Some(source_key.to_owned()),
                    kind,
                    target,
                    None,
                    Some(child.start_position().row as u32 + 1),
                    1.0,
                    Some(truncate_chars(&compact(text(child, source)), 160)),
                );
            }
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
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::TypeAlias,
            visibility: Some(if is_exported {
                Visibility::Public
            } else {
                Visibility::Private
            }),
            is_exported,
            documentation: ts_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        self.add_symbol(declaration, scope);
    }

    fn handle_enum(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Enum,
            visibility: Some(if is_exported {
                Visibility::Public
            } else {
                Visibility::Private
            }),
            is_exported,
            documentation: ts_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        self.add_symbol(declaration, scope);
    }

    fn handle_namespace(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source())
            .trim_matches(|character| character == '"' || character == '\'')
            .to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Namespace,
            visibility: Some(if is_exported {
                Visibility::Public
            } else {
                Visibility::Private
            }),
            is_exported,
            documentation: ts_documentation(source, node),
            complexity: 0,
            signature: None,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if let Some(body) = node.child_by_field_name("body") {
            let child_scope = scope.container(ScopeKind::Namespace, &key, &qualified_name);
            self.visit(body, &child_scope);
        }
    }

    fn handle_import(&mut self, node: Node<'tree>) {
        let source = self.source();
        let Some(target) = node
            .child_by_field_name("source")
            .map(|source_node| strip_quotes(text(source_node, source)))
        else {
            return;
        };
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

    fn handle_export(&mut self, node: Node<'tree>, scope: &Scope) {
        let source = self.source();
        if let Some(target) = node
            .child_by_field_name("source")
            .map(|source_node| strip_quotes(text(source_node, source)))
        {
            self.add_relationship(
                None,
                RelationshipKind::Exports,
                target,
                None,
                Some(node.start_position().row as u32 + 1),
                1.0,
                Some(truncate_chars(&compact(text(node, source)), 160)),
            );
        }
        self.visit_children(node, scope);
    }

    fn handle_variables(&mut self, node: Node<'tree>, scope: &Scope) {
        if scope.kind == ScopeKind::Callable {
            return;
        }
        let source = self.source();
        let exported = is_exported_node(node);
        let is_exported = exported && matches!(scope.kind, ScopeKind::Root | ScopeKind::Namespace);
        let visibility = Some(if is_exported {
            Visibility::Public
        } else {
            Visibility::Private
        });
        let is_const = node.kind() == "lexical_declaration"
            && text(node, source).trim_start().starts_with("const");
        let mut cursor = node.walk();
        let declarators: Vec<Node<'tree>> = node
            .named_children(&mut cursor)
            .filter(|child| child.kind() == "variable_declarator")
            .collect();
        for declarator in declarators {
            let Some(name_node) = declarator.child_by_field_name("name") else {
                continue;
            };
            if name_node.kind() != "identifier" {
                continue;
            }
            let name = text(name_node, source).to_owned();
            if name.is_empty() {
                continue;
            }
            let value = declarator.child_by_field_name("value");
            let function_like = value.filter(|value| {
                matches!(
                    value.kind(),
                    "arrow_function" | "function_expression" | "function" | "generator_function"
                )
            });
            let kind = if function_like.is_some() {
                SymbolKind::Function
            } else if is_const {
                SymbolKind::Constant
            } else {
                SymbolKind::Variable
            };
            let body = function_like.and_then(|value| value.child_by_field_name("body"));
            let complexity = body
                .map(|body| 1 + count_kinds(body, TYPESCRIPT_BRANCH_KINDS))
                .unwrap_or(0);
            let signature = if function_like.is_some() {
                Some(ts_variable_function_signature(node, source, body))
            } else {
                signature_before(node, source, &["value"])
            };
            let declaration = Declaration {
                node,
                name,
                kind,
                visibility,
                is_exported,
                documentation: ts_documentation(source, node),
                complexity,
                signature,
            };
            let (key, qualified_name) = self.add_symbol(declaration, scope);
            if let Some(value) = function_like
                && let Some(body_node) = body
            {
                self.callable_ids.insert(value.id());
                self.callables.push(Callable {
                    key: key.clone(),
                    body: body_node,
                });
                let child_scope = scope.container(ScopeKind::Callable, &key, &qualified_name);
                self.visit(body_node, &child_scope);
            }
        }
    }

    fn handle_class_field(&mut self, node: Node<'tree>, scope: &Scope) {
        if scope.kind != ScopeKind::Type {
            return;
        }
        let Some(name_node) = member_name_node(node) else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let value = node.child_by_field_name("value");
        let function_like = value.filter(|value| {
            matches!(
                value.kind(),
                "arrow_function" | "function_expression" | "function" | "generator_function"
            )
        });
        let body = function_like.and_then(|value| value.child_by_field_name("body"));
        let signature = if function_like.is_some() {
            Some(ts_variable_function_signature(node, source, body))
        } else {
            signature_before(node, source, &["value"])
        };
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Field,
            visibility: member_visibility(node, source),
            is_exported: false,
            documentation: ts_documentation(source, node),
            complexity: body
                .map(|body| 1 + count_kinds(body, TYPESCRIPT_BRANCH_KINDS))
                .unwrap_or(0),
            signature,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if let Some(value) = function_like
            && let Some(body_node) = body
        {
            self.callable_ids.insert(value.id());
            self.callables.push(Callable {
                key: key.clone(),
                body: body_node,
            });
            let child_scope = scope.container(ScopeKind::Callable, &key, &qualified_name);
            self.visit(body_node, &child_scope);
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
                    && let Some(target) = ts_call_target(function, source)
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

fn member_name_node<'tree>(node: Node<'tree>) -> Option<Node<'tree>> {
    node.child_by_field_name("name")
        .or_else(|| node.child_by_field_name("property"))
}

fn member_visibility(node: Node<'_>, source: &str) -> Option<Visibility> {
    let mut cursor = node.walk();
    let children: Vec<Node<'_>> = node.children(&mut cursor).collect();
    for child in children {
        if child.kind() == "accessibility_modifier" {
            return Some(match text(child, source).trim() {
                "private" => Visibility::Private,
                "protected" => Visibility::Protected,
                "public" => Visibility::Public,
                _ => Visibility::Public,
            });
        }
    }
    Some(Visibility::Public)
}

fn is_exported_node(node: Node<'_>) -> bool {
    let mut current = node.parent();
    while let Some(parent) = current {
        match parent.kind() {
            "export_statement" => return true,
            "program" | "internal_module" | "module" | "statement_block" | "class_body" => {
                return false;
            }
            _ => current = parent.parent(),
        }
    }
    false
}

fn strip_quotes(value: &str) -> String {
    value
        .trim()
        .trim_matches(|character| character == '"' || character == '\'')
        .to_owned()
}

fn ts_signature(node: Node<'_>, source: &str, body: Option<Node<'_>>) -> Option<String> {
    let marker = body.map(|body| body.start_byte()).or_else(|| {
        node.child_by_field_name("return_type")
            .map(|return_type| return_type.end_byte())
    });
    if let Some(end) = marker {
        let raw = source.get(node.start_byte()..end).unwrap_or("");
        let cleaned = trim_ts_tail(raw);
        if !cleaned.is_empty() {
            return Some(truncate_chars(&compact(cleaned), 500));
        }
    }
    signature_before(node, source, &["body"])
}

fn ts_variable_function_signature(node: Node<'_>, source: &str, body: Option<Node<'_>>) -> String {
    if let Some(body) = body
        && let Some(raw) = source.get(node.start_byte()..body.start_byte())
    {
        let cleaned = trim_ts_tail(raw);
        if !cleaned.is_empty() {
            return truncate_chars(&compact(cleaned), 500);
        }
    }
    signature_before(node, source, &["body"])
        .unwrap_or_else(|| truncate_chars(&compact(text(node, source)), 500))
}

fn trim_ts_tail(raw: &str) -> &str {
    let mut value = raw.trim();
    loop {
        let before = value;
        value = value.trim_end_matches(|character: char| {
            character.is_whitespace() || matches!(character, '{' | ';' | ',')
        });
        if let Some(stripped) = value.strip_suffix("=>") {
            value = stripped.trim_end();
        }
        value = value.trim_end_matches('=').trim_end();
        if value == before {
            break;
        }
    }
    value
}

fn clause_names(clause: Node<'_>, source: &str) -> Vec<String> {
    let mut names = Vec::new();
    let mut cursor = clause.walk();
    let children: Vec<Node<'_>> = clause.named_children(&mut cursor).collect();
    for child in children {
        if let Some(name) = head_type_name(child, source) {
            names.push(name);
        }
    }
    names
}

fn head_type_name(node: Node<'_>, source: &str) -> Option<String> {
    let name = match node.kind() {
        "type_identifier" | "identifier" => text(node, source).trim().to_owned(),
        "nested_type_identifier" | "nested_identifier" | "member_expression" => node
            .child_by_field_name("name")
            .or_else(|| node.child_by_field_name("property"))
            .map(|name| text(name, source).trim().to_owned())
            .unwrap_or_default(),
        "generic_type" => node
            .named_child(0)
            .and_then(|inner| head_type_name(inner, source))
            .unwrap_or_default(),
        _ => String::new(),
    };
    (!name.is_empty()).then_some(name)
}

fn ts_documentation(source: &str, node: Node<'_>) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let start = node.start_position().row;
    let mut index = start.checked_sub(1)?;
    while index > 0 {
        let trimmed = lines.get(index)?.trim();
        if trimmed.starts_with('@') {
            index -= 1;
        } else {
            break;
        }
    }
    let last = lines.get(index)?.trim();
    if !last.ends_with("*/") {
        return None;
    }
    let mut block: Vec<&str> = Vec::new();
    let mut cursor = index;
    loop {
        let line = lines.get(cursor)?.trim();
        block.push(line);
        if line.starts_with("/**") {
            break;
        }
        if line.starts_with("/*") || cursor == 0 {
            return None;
        }
        cursor -= 1;
    }
    block.reverse();
    let mut text = String::new();
    for line in block {
        let mut cleaned = line.trim();
        cleaned = cleaned.strip_prefix("/**").unwrap_or(cleaned);
        cleaned = cleaned.strip_suffix("*/").unwrap_or(cleaned);
        cleaned = cleaned.trim_start_matches('*').trim();
        if cleaned.is_empty() {
            continue;
        }
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str(cleaned);
    }
    (!text.is_empty()).then_some(text)
}

fn ts_call_target(node: Node<'_>, source: &str) -> Option<String> {
    let name = match node.kind() {
        "identifier" | "type_identifier" => text(node, source).trim().to_owned(),
        "member_expression" => node
            .child_by_field_name("property")
            .map(|property| text(property, source).trim().to_owned())
            .unwrap_or_default(),
        "non_null_expression" | "parenthesized_expression" => {
            let inner = node.named_child(0)?;
            return ts_call_target(inner, source);
        }
        "call_expression" => {
            let function = node.child_by_field_name("function")?;
            return ts_call_target(function, source);
        }
        _ => String::new(),
    };
    (!name.is_empty()).then_some(name)
}
