//! Python extractor backed by tree-sitter-python.

use std::collections::{HashMap, HashSet};

use tree_sitter::{Node, Parser};

use crate::support::{
    compact, count_kinds, evidence, finish_extraction, first_line_signature, language_mismatch,
    next_symbol_key, parse_source, qualified, signature_before, text, trim_signature,
    truncate_chars,
};
use crate::{
    ExtractError, ExtractInput, ExtractedFile, ExtractedRelationship, ExtractedSymbol, Extractor,
    Language, RelationshipKind, SymbolKind, Visibility,
};

const PYTHON_BRANCH_KINDS: &[&str] = &[
    "if_statement",
    "for_statement",
    "while_statement",
    "except_clause",
    "conditional_expression",
    "boolean_operator",
    "case_clause",
];

/// Extractor for Python source files.
#[derive(Debug, Default, Clone, Copy)]
pub struct PythonExtractor;

impl Extractor for PythonExtractor {
    fn language(&self) -> Language {
        Language::Python
    }

    fn extract(&self, input: &ExtractInput<'_>) -> Result<ExtractedFile, ExtractError> {
        if input.language != Language::Python {
            return Err(language_mismatch(Language::Python, input.language));
        }
        let mut parser = Parser::new();
        let tree = parse_source(
            &mut parser,
            tree_sitter_python::LANGUAGE.into(),
            input,
            Language::Python,
        )?;
        let mut builder = PythonBuilder::new(input);
        builder.visit(tree.root_node(), &Scope::root());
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

struct PythonBuilder<'a, 'tree> {
    input: &'a ExtractInput<'a>,
    symbols: Vec<ExtractedSymbol>,
    relationships: Vec<ExtractedRelationship>,
    relation_seen: HashSet<(Option<String>, &'static str, String)>,
    ordinals: HashMap<String, usize>,
    callables: Vec<Callable<'tree>>,
    callable_ids: HashSet<usize>,
}

impl<'a, 'tree> PythonBuilder<'a, 'tree> {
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
            "function_definition" => self.handle_function(node, scope),
            "class_definition" => self.handle_class(node, scope),
            "decorated_definition" => self.handle_decorated(node, scope),
            "import_statement" => self.handle_import(node),
            "import_from_statement" => self.handle_import_from(node),
            "expression_statement" if scope.kind != ScopeKind::Callable => {
                self.handle_expression_statement(node, scope);
            }
            "comment" | "ERROR" => {}
            _ => self.visit_children(node, scope),
        }
    }

    fn handle_decorated(&mut self, node: Node<'tree>, scope: &Scope) {
        let mut cursor = node.walk();
        let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
        let mut handled = false;
        for child in children {
            match child.kind() {
                "function_definition" => {
                    self.handle_function(child, scope);
                    handled = true;
                }
                "class_definition" => {
                    self.handle_class(child, scope);
                    handled = true;
                }
                _ => {}
            }
        }
        if !handled {
            self.visit_children(node, scope);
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
        let kind = if scope.kind == ScopeKind::Type {
            if name == "__init__" {
                SymbolKind::Constructor
            } else {
                SymbolKind::Method
            }
        } else {
            SymbolKind::Function
        };
        let visibility = python_visibility(&name);
        let is_exported =
            scope.kind == ScopeKind::Root && matches!(visibility, Some(Visibility::Public));
        let body = node.child_by_field_name("body");
        let complexity = body
            .map(|body| 1 + count_kinds(body, PYTHON_BRANCH_KINDS))
            .unwrap_or(0);
        let signature = body
            .and_then(|body| source.get(node.start_byte()..body.start_byte()))
            .map(trim_signature)
            .filter(|signature| !signature.is_empty())
            .map(|signature| truncate_chars(&compact(signature), 500))
            .or_else(|| first_line_signature(node, source));
        let declaration = Declaration {
            node,
            name,
            kind,
            visibility,
            is_exported,
            documentation: python_docstring(node, source),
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

    fn handle_class(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(name_node) = node.child_by_field_name("name") else {
            return;
        };
        let name = text(name_node, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let visibility = python_visibility(&name);
        let is_exported =
            scope.kind == ScopeKind::Root && matches!(visibility, Some(Visibility::Public));
        let body = node.child_by_field_name("body");
        let signature = body
            .and_then(|body| source.get(node.start_byte()..body.start_byte()))
            .map(trim_signature)
            .filter(|signature| !signature.is_empty())
            .map(|signature| truncate_chars(&compact(signature), 500))
            .or_else(|| first_line_signature(node, source));
        let declaration = Declaration {
            node,
            name,
            kind: SymbolKind::Class,
            visibility,
            is_exported,
            documentation: python_docstring(node, source),
            complexity: 0,
            signature,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if let Some(superclasses) = node.child_by_field_name("superclasses") {
            let mut cursor = superclasses.walk();
            let bases: Vec<Node<'tree>> = superclasses.named_children(&mut cursor).collect();
            for base in bases {
                if let Some(target) = python_type_name(base, source) {
                    self.add_relationship(
                        Some(key.clone()),
                        RelationshipKind::Inherits,
                        target,
                        None,
                        Some(base.start_position().row as u32 + 1),
                        1.0,
                        Some(truncate_chars(&compact(text(base, source)), 160)),
                    );
                }
            }
        }
        if let Some(body_node) = body {
            let child_scope = scope.container(ScopeKind::Type, &key, &qualified_name);
            self.visit(body_node, &child_scope);
        }
    }

    fn handle_expression_statement(&mut self, node: Node<'tree>, scope: &Scope) {
        let Some(assignment) = node.named_child(0) else {
            return;
        };
        if assignment.kind() != "assignment" {
            return;
        }
        let Some(left) = assignment.child_by_field_name("left") else {
            return;
        };
        if left.kind() != "identifier" {
            return;
        }
        let name = text(left, self.source()).to_owned();
        if name.is_empty() {
            return;
        }
        let source = self.source();
        let right = assignment.child_by_field_name("right");
        let is_lambda = right.is_some_and(|right| right.kind() == "lambda");
        let visibility = python_visibility(&name);
        let is_exported =
            scope.kind == ScopeKind::Root && matches!(visibility, Some(Visibility::Public));
        let (kind, declaration_node, complexity, signature) = if is_lambda {
            let lambda_body = right.and_then(|right| right.child_by_field_name("body"));
            let kind = if scope.kind == ScopeKind::Type {
                SymbolKind::Property
            } else {
                SymbolKind::Function
            };
            let signature = lambda_body
                .and_then(|body| source.get(node.start_byte()..body.start_byte()))
                .map(trim_signature)
                .filter(|signature| !signature.is_empty())
                .map(|signature| truncate_chars(&compact(signature), 500));
            let complexity = lambda_body
                .map(|body| 1 + count_kinds(body, PYTHON_BRANCH_KINDS))
                .unwrap_or(0);
            (kind, node, complexity, signature)
        } else if scope.kind == ScopeKind::Type {
            (
                SymbolKind::Field,
                node,
                0,
                signature_before_assignment(node, assignment, right, source),
            )
        } else if is_constant_name(&name) {
            (
                SymbolKind::Constant,
                node,
                0,
                signature_before_assignment(node, assignment, right, source),
            )
        } else {
            (
                SymbolKind::Variable,
                node,
                0,
                signature_before_assignment(node, assignment, right, source),
            )
        };
        let declaration = Declaration {
            node: declaration_node,
            name,
            kind,
            visibility,
            is_exported,
            documentation: None,
            complexity,
            signature,
        };
        let (key, qualified_name) = self.add_symbol(declaration, scope);
        if is_lambda
            && let Some(value) = right
            && let Some(body_node) = value.child_by_field_name("body")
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

    fn handle_import(&mut self, node: Node<'tree>) {
        let source = self.source();
        let line = node.start_position().row as u32 + 1;
        let mut cursor = node.walk();
        let children: Vec<Node<'tree>> = node.named_children(&mut cursor).collect();
        for child in children {
            let target = match child.kind() {
                "aliased_import" => child
                    .child_by_field_name("name")
                    .map(|name| compact_import_name(text(name, source))),
                "dotted_name" => Some(compact_import_name(text(child, source))),
                _ => None,
            };
            if let Some(target) = target {
                self.add_relationship(
                    None,
                    RelationshipKind::Imports,
                    target,
                    None,
                    Some(line),
                    1.0,
                    Some(truncate_chars(&compact(text(node, source)), 160)),
                );
            }
        }
    }

    fn handle_import_from(&mut self, node: Node<'tree>) {
        let source = self.source();
        let raw = text(node, source);
        let target = node
            .child_by_field_name("module_name")
            .map(|module| compact_import_name(text(module, source)))
            .unwrap_or_else(|| {
                let stripped = raw.trim_start_matches("from");
                stripped
                    .split_once("import")
                    .map(|(module, _)| compact_import_name(module))
                    .unwrap_or_default()
            });
        if target.is_empty() {
            return;
        }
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

    fn collect_calls(&mut self) {
        let callables = std::mem::take(&mut self.callables);
        let source = self.source();
        for callable in &callables {
            let mut stack = vec![callable.body];
            while let Some(node) = stack.pop() {
                if node.id() != callable.body.id() && self.callable_ids.contains(&node.id()) {
                    continue;
                }
                if node.kind() == "call"
                    && let Some(function) = node.child_by_field_name("function")
                    && let Some(target) = python_call_target(function, source)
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

fn python_visibility(name: &str) -> Option<Visibility> {
    let public = !name.starts_with('_') || (name.starts_with("__") && name.ends_with("__"));
    Some(if public {
        Visibility::Public
    } else {
        Visibility::Private
    })
}

fn is_constant_name(name: &str) -> bool {
    name.chars().any(|character| character.is_ascii_uppercase())
        && !name.chars().any(|character| character.is_ascii_lowercase())
}

fn signature_before_assignment(
    statement: Node<'_>,
    assignment: Node<'_>,
    right: Option<Node<'_>>,
    source: &str,
) -> Option<String> {
    let end = right
        .map(|right| right.start_byte())
        .or_else(|| {
            assignment
                .child_by_field_name("type")
                .map(|type_node| type_node.end_byte())
        })
        .unwrap_or(assignment.end_byte());
    let raw = source.get(statement.start_byte()..end).unwrap_or("");
    let cleaned = raw
        .trim()
        .trim_end_matches(|character: char| {
            character.is_whitespace() || character == '=' || character == ':'
        })
        .trim();
    if cleaned.is_empty() {
        first_line_signature(statement, source)
    } else {
        Some(truncate_chars(&compact(cleaned), 500))
    }
}

fn compact_import_name(raw: &str) -> String {
    raw.chars()
        .filter(|character| !character.is_whitespace() && *character != '\\')
        .collect()
}

fn python_type_name(node: Node<'_>, source: &str) -> Option<String> {
    let name = match node.kind() {
        "identifier" => text(node, source).trim().to_owned(),
        "attribute" => node
            .child_by_field_name("attribute")
            .map(|attribute| text(attribute, source).trim().to_owned())
            .unwrap_or_default(),
        "subscript" => node
            .child_by_field_name("value")
            .and_then(|value| python_type_name(value, source))
            .unwrap_or_default(),
        "keyword_argument" => return None,
        _ => String::new(),
    };
    (!name.is_empty()).then_some(name)
}

fn python_docstring(node: Node<'_>, source: &str) -> Option<String> {
    let body = node.child_by_field_name("body")?;
    let first = body.named_child(0)?;
    if first.kind() != "expression_statement" {
        return None;
    }
    let literal = first.named_child(0)?;
    if literal.kind() != "string" {
        return None;
    }
    let raw = text(literal, source).trim();
    let quote_index = raw.find(['"', '\''])?;
    let prefix = &raw[..quote_index];
    if prefix
        .chars()
        .any(|character| matches!(character, 'f' | 'F'))
    {
        return None;
    }
    let rest = &raw[quote_index..];
    let quote = if rest.starts_with("\"\"\"") {
        "\"\"\""
    } else if rest.starts_with("'''") {
        "'''"
    } else if rest.starts_with('"') {
        "\""
    } else if rest.starts_with('\'') {
        "'"
    } else {
        return None;
    };
    let inner = rest.strip_prefix(quote)?;
    let inner = inner.strip_suffix(quote).unwrap_or(inner);
    let trimmed = inner.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_owned())
    }
}

fn python_call_target(node: Node<'_>, source: &str) -> Option<String> {
    let name = match node.kind() {
        "identifier" => text(node, source).trim().to_owned(),
        "attribute" => node
            .child_by_field_name("attribute")
            .map(|attribute| text(attribute, source).trim().to_owned())
            .unwrap_or_default(),
        "call" => node
            .child_by_field_name("function")
            .and_then(|function| python_call_target(function, source))
            .unwrap_or_default(),
        _ => String::new(),
    };
    (!name.is_empty()).then_some(name)
}
