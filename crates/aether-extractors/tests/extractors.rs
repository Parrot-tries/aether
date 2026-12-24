use std::path::Path;

use aether_extractors::{
    ExtractInput, Language, RelationshipKind, SymbolKind, Visibility, builtin_registry,
};

fn extract(language: Language, path: &str, source: &str) -> aether_extractors::ExtractedFile {
    let registry = builtin_registry();
    let extractor = registry.get(language).expect("built-in extractor");
    let hash = "a".repeat(64);
    let input = ExtractInput {
        relative_path: Path::new(path),
        language,
        source,
        content_hash: &hash,
        size_bytes: source.len() as u64,
        mtime_ns: 1,
        line_count: source.lines().count() as u32,
        is_generated: false,
    };
    extractor
        .extract(&input)
        .expect("extraction should succeed")
}

#[test]
fn builtin_registry_has_tier_one_extractors() {
    let registry = builtin_registry();
    assert_eq!(registry.len(), 3);
    assert_eq!(
        registry.languages(),
        vec![Language::Rust, Language::TypeScript, Language::Python]
    );
    assert!(registry.get(Language::JavaScript).is_none());
    assert!(registry.get(Language::Rust).is_some());
}

#[test]
fn rust_extracts_symbols_docs_imports_calls_and_traits() {
    let source = r#"use std::collections::HashMap;

/// Limits requests per client.
pub struct RateLimiter {
    pub limit: u32,
    window: u64,
}

pub trait Limiter {
    /// Check whether a request is allowed.
    fn check(&self, client: &str) -> bool;
}

impl Limiter for RateLimiter {
    fn check(&self, client: &str) -> bool {
        self.window > 0 && helper(client)
    }
}

impl RateLimiter {
    /// Create a limiter with a limit.
    pub fn new(limit: u32) -> Self {
        Self { limit, window: 60 }
    }

    pub(crate) fn reset(&mut self) {
        if self.limit == 0 {
            return;
        }
        self.window = 0;
    }
}

/// Helper used by the limiter.
fn helper(client: &str) -> bool {
    !client.is_empty()
}

const MAX_LIMIT: u32 = 100;
type ClientId = String;
"#;
    let extracted = extract(Language::Rust, "src/rate_limit.rs", source);
    let names: Vec<(&str, SymbolKind)> = extracted
        .symbols
        .iter()
        .map(|symbol| (symbol.name.as_str(), symbol.kind))
        .collect();

    assert!(
        names.contains(&("RateLimiter", SymbolKind::Struct)),
        "{names:?}"
    );
    assert!(names.contains(&("Limiter", SymbolKind::Trait)), "{names:?}");
    assert!(names.contains(&("check", SymbolKind::Method)), "{names:?}");
    assert!(names.contains(&("new", SymbolKind::Method)), "{names:?}");
    assert!(names.contains(&("reset", SymbolKind::Method)), "{names:?}");
    assert!(
        names.contains(&("helper", SymbolKind::Function)),
        "{names:?}"
    );
    assert!(names.contains(&("limit", SymbolKind::Field)), "{names:?}");
    assert!(names.contains(&("window", SymbolKind::Field)), "{names:?}");
    assert!(
        names.contains(&("MAX_LIMIT", SymbolKind::Constant)),
        "{names:?}"
    );
    assert!(
        names.contains(&("ClientId", SymbolKind::TypeAlias)),
        "{names:?}"
    );

    let rate_limiter = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "RateLimiter")
        .expect("struct");
    assert_eq!(
        rate_limiter.documentation.as_deref(),
        Some("Limits requests per client.")
    );
    assert_eq!(rate_limiter.visibility, Some(Visibility::Public));
    assert!(rate_limiter.is_exported);
    assert!(
        rate_limiter
            .signature
            .as_deref()
            .is_some_and(|value| value.contains("pub struct RateLimiter"))
    );

    let helper = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "helper" && symbol.kind == SymbolKind::Function)
        .expect("helper");
    assert_eq!(
        helper.signature.as_deref(),
        Some("fn helper(client: &str) -> bool")
    );
    assert!(helper.complexity >= 1);

    let new_method = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "new")
        .expect("new");
    assert_eq!(new_method.qualified_name, "RateLimiter::new");
    assert_eq!(new_method.visibility, Some(Visibility::Public));
    assert_eq!(
        new_method.documentation.as_deref(),
        Some("Create a limiter with a limit.")
    );

    let reset = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "reset")
        .expect("reset");
    assert_eq!(reset.visibility, Some(Visibility::Internal));
    assert!(
        reset.complexity >= 2,
        "if branch counted: {}",
        reset.complexity
    );

    let keys: std::collections::HashSet<&str> = extracted
        .symbols
        .iter()
        .map(|symbol| symbol.symbol_key.as_str())
        .collect();
    assert_eq!(
        keys.len(),
        extracted.symbols.len(),
        "symbol keys are unique"
    );
    for symbol in &extracted.symbols {
        assert!(symbol.start_line >= 1 && symbol.end_line >= symbol.start_line);
        assert!(symbol.end_byte >= symbol.start_byte);
    }

    let imports: Vec<&str> = extracted
        .relationships
        .iter()
        .filter(|relationship| relationship.kind == RelationshipKind::Imports)
        .map(|relationship| relationship.target_name.as_str())
        .collect();
    assert!(
        imports.contains(&"std::collections::HashMap"),
        "{imports:?}"
    );

    let calls: Vec<&str> = extracted
        .relationships
        .iter()
        .filter(|relationship| relationship.kind == RelationshipKind::Calls)
        .map(|relationship| relationship.target_name.as_str())
        .collect();
    assert!(calls.contains(&"helper"), "{calls:?}");

    assert!(
        extracted
            .relationships
            .iter()
            .any(
                |relationship| relationship.kind == RelationshipKind::Contains
                    && relationship.target_name == "limit"
            )
    );

    let implements = extracted
        .relationships
        .iter()
        .find(|relationship| relationship.kind == RelationshipKind::Implements)
        .expect("implements edge");
    assert_eq!(implements.target_name, "Limiter");
    assert_eq!(
        implements.source_symbol_key.as_deref(),
        Some(rate_limiter.symbol_key.as_str())
    );
}

#[test]
fn rust_rejects_syntax_errors() {
    let registry = builtin_registry();
    let extractor = registry.get(Language::Rust).expect("rust");
    let hash = "a".repeat(64);
    let input = ExtractInput {
        relative_path: Path::new("src/broken.rs"),
        language: Language::Rust,
        source: "pub fn broken( {",
        content_hash: &hash,
        size_bytes: 15,
        mtime_ns: 1,
        line_count: 1,
        is_generated: false,
    };
    let error = extractor
        .extract(&input)
        .expect_err("must reject broken syntax");
    assert!(error.to_string().contains("syntax errors"), "{error}");
}

#[test]
fn typescript_extracts_classes_functions_imports_inheritance_and_calls() {
    let source = r#"import { Request, Response, Router } from "express";
import { Logger } from "./logger";

export interface RateLimitOptions {
  limit: number;
  window: number;
}

/** Base limiter contract. */
export abstract class BaseLimiter {
  protected readonly name: string = "base";

  abstract check(client: string): boolean;
}

/**
 * Token bucket limiter.
 */
export class RateLimiter extends BaseLimiter implements RateLimitOptions {
  limit: number;
  window: number;
  private readonly logger: Logger;

  constructor(limit: number, logger: Logger) {
    super();
    this.limit = limit;
    this.window = 60;
    this.logger = logger;
  }

  check(client: string): boolean {
    this.logger.debug("checking");
    if (this.window <= 0) {
      return false;
    }
    return helper(client) && this.window > 0;
  }
}

/** Small helper. */
export function helper(client: string): boolean {
  return client.length > 0;
}

export const createLimiter = (limit: number): RateLimiter => {
  const logger = new Logger("rate");
  return new RateLimiter(limit, logger);
};

export type LimiterFactory = (limit: number) => RateLimiter;
export enum Mode {
  Strict,
  Loose,
}
"#;
    let extracted = extract(Language::TypeScript, "src/rate-limit.ts", source);
    let names: Vec<(&str, SymbolKind)> = extracted
        .symbols
        .iter()
        .map(|symbol| (symbol.name.as_str(), symbol.kind))
        .collect();

    assert!(
        names.contains(&("RateLimitOptions", SymbolKind::Interface)),
        "{names:?}"
    );
    assert!(
        names.contains(&("BaseLimiter", SymbolKind::Class)),
        "{names:?}"
    );
    assert!(
        names.contains(&("RateLimiter", SymbolKind::Class)),
        "{names:?}"
    );
    assert!(names.contains(&("check", SymbolKind::Method)), "{names:?}");
    assert!(
        names.contains(&("constructor", SymbolKind::Constructor)),
        "{names:?}"
    );
    assert!(
        names.contains(&("helper", SymbolKind::Function)),
        "{names:?}"
    );
    assert!(
        names.contains(&("createLimiter", SymbolKind::Function)),
        "{names:?}"
    );
    assert!(names.contains(&("limit", SymbolKind::Field)), "{names:?}");
    assert!(
        names.contains(&("LimiterFactory", SymbolKind::TypeAlias)),
        "{names:?}"
    );
    assert!(names.contains(&("Mode", SymbolKind::Enum)), "{names:?}");

    let limiter = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "RateLimiter" && symbol.kind == SymbolKind::Class)
        .expect("RateLimiter class");
    assert_eq!(
        limiter.documentation.as_deref(),
        Some("Token bucket limiter.")
    );
    assert!(limiter.is_exported);
    assert_eq!(limiter.visibility, Some(Visibility::Public));
    assert!(
        limiter
            .signature
            .as_deref()
            .is_some_and(
                |signature| signature.starts_with("export class RateLimiter")
                    || signature.starts_with("class RateLimiter")
            ),
        "{:?}",
        limiter.signature
    );

    let check = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.qualified_name == "RateLimiter.check")
        .expect("check method");
    assert_eq!(check.kind, SymbolKind::Method);
    assert!(check.qualified_name.ends_with(".check"));
    assert!(
        check.complexity >= 2,
        "branch complexity: {}",
        check.complexity
    );

    let interface = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "RateLimitOptions")
        .expect("interface");
    assert_eq!(interface.kind, SymbolKind::Interface);
    assert_eq!(interface.documentation, None);

    let helper = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "helper")
        .expect("helper");
    assert_eq!(helper.documentation.as_deref(), Some("Small helper."));

    let create = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "createLimiter")
        .expect("createLimiter");
    assert_eq!(create.kind, SymbolKind::Function);
    assert!(
        create
            .signature
            .as_deref()
            .is_some_and(|signature| signature.contains("createLimiter")),
        "{:?}",
        create.signature
    );

    let imports: Vec<&str> = extracted
        .relationships
        .iter()
        .filter(|relationship| relationship.kind == RelationshipKind::Imports)
        .map(|relationship| relationship.target_name.as_str())
        .collect();
    assert!(imports.contains(&"express"), "{imports:?}");
    assert!(imports.contains(&"./logger"), "{imports:?}");

    let inheritance: Vec<(&str, &str)> = extracted
        .relationships
        .iter()
        .filter(|relationship| {
            matches!(
                relationship.kind,
                RelationshipKind::Inherits | RelationshipKind::Implements
            )
        })
        .map(|relationship| {
            (
                relationship.kind.as_str(),
                relationship.target_name.as_str(),
            )
        })
        .collect();
    assert!(
        inheritance.contains(&("inherits", "BaseLimiter")),
        "{inheritance:?}"
    );
    assert!(
        inheritance.contains(&("implements", "RateLimitOptions")),
        "{inheritance:?}"
    );

    let calls: Vec<&str> = extracted
        .relationships
        .iter()
        .filter(|relationship| relationship.kind == RelationshipKind::Calls)
        .map(|relationship| relationship.target_name.as_str())
        .collect();
    assert!(calls.contains(&"helper"), "{calls:?}");
    assert!(calls.contains(&"debug"), "{calls:?}");

    let keys: std::collections::HashSet<&str> = extracted
        .symbols
        .iter()
        .map(|symbol| symbol.symbol_key.as_str())
        .collect();
    assert_eq!(
        keys.len(),
        extracted.symbols.len(),
        "symbol keys are unique"
    );
}

#[test]
fn typescript_extracts_tsx_components() {
    let source = r#"type Props = { limit: number };

export function Badge({ limit }: Props) {
  return <span>{limit}</span>;
}

export const App = () => {
  return <Badge limit={5} />;
};
"#;
    let extracted = extract(Language::TypeScript, "src/Badge.tsx", source);
    let names: Vec<&str> = extracted
        .symbols
        .iter()
        .map(|symbol| symbol.name.as_str())
        .collect();
    assert!(names.contains(&"Badge"), "{names:?}");
    assert!(names.contains(&"App"), "{names:?}");
    assert!(names.contains(&"Props"), "{names:?}");
}

#[test]
fn python_extracts_functions_classes_docs_imports_inheritance_and_calls() {
    let source = r#"import os
from collections import defaultdict
from .base import BaseLimiter

MAX_LIMIT = 100


class RateLimiter(BaseLimiter):
    """Token bucket limiter."""

    limit: int = 100

    def __init__(self, limit: int) -> None:
        """Create a limiter."""
        self.limit = limit

    def check(self, client: str) -> bool:
        """Check a client."""
        if self.limit <= 0:
            return False
        return helper(client)


def helper(client: str) -> bool:
    """Small helper."""
    return bool(client.strip())


create_limiter = lambda limit: RateLimiter(limit)


async def fetch_limit() -> int:
    return await load_limit()
"#;
    let extracted = extract(Language::Python, "rate_limit.py", source);
    let names: Vec<(&str, SymbolKind)> = extracted
        .symbols
        .iter()
        .map(|symbol| (symbol.name.as_str(), symbol.kind))
        .collect();

    assert!(
        names.contains(&("RateLimiter", SymbolKind::Class)),
        "{names:?}"
    );
    assert!(
        names.contains(&("__init__", SymbolKind::Constructor)),
        "{names:?}"
    );
    assert!(names.contains(&("check", SymbolKind::Method)), "{names:?}");
    assert!(
        names.contains(&("helper", SymbolKind::Function)),
        "{names:?}"
    );
    assert!(
        names.contains(&("create_limiter", SymbolKind::Function)),
        "{names:?}"
    );
    assert!(
        names.contains(&("fetch_limit", SymbolKind::Function)),
        "{names:?}"
    );
    assert!(
        names.contains(&("MAX_LIMIT", SymbolKind::Constant)),
        "{names:?}"
    );
    assert!(names.contains(&("limit", SymbolKind::Field)), "{names:?}");

    let limiter = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "RateLimiter" && symbol.kind == SymbolKind::Class)
        .expect("class");
    assert_eq!(
        limiter.documentation.as_deref(),
        Some("Token bucket limiter.")
    );
    assert!(limiter.is_exported);
    assert_eq!(limiter.visibility, Some(Visibility::Public));

    let check = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "check")
        .expect("check");
    assert_eq!(check.qualified_name, "RateLimiter.check");
    assert_eq!(check.documentation.as_deref(), Some("Check a client."));
    assert!(
        check.complexity >= 2,
        "branch complexity: {}",
        check.complexity
    );
    assert!(
        check
            .signature
            .as_deref()
            .is_some_and(|signature| signature.contains("def check")),
        "{:?}",
        check.signature
    );

    let init = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "__init__")
        .expect("init");
    assert_eq!(init.documentation.as_deref(), Some("Create a limiter."));

    let helper = extracted
        .symbols
        .iter()
        .find(|symbol| symbol.name == "helper")
        .expect("helper");
    assert_eq!(helper.documentation.as_deref(), Some("Small helper."));

    let imports: Vec<&str> = extracted
        .relationships
        .iter()
        .filter(|relationship| relationship.kind == RelationshipKind::Imports)
        .map(|relationship| relationship.target_name.as_str())
        .collect();
    assert!(imports.contains(&"os"), "{imports:?}");
    assert!(imports.contains(&"collections"), "{imports:?}");
    assert!(imports.contains(&".base"), "{imports:?}");

    assert!(
        extracted
            .relationships
            .iter()
            .any(
                |relationship| relationship.kind == RelationshipKind::Inherits
                    && relationship.target_name == "BaseLimiter"
            )
    );

    let calls: Vec<&str> = extracted
        .relationships
        .iter()
        .filter(|relationship| relationship.kind == RelationshipKind::Calls)
        .map(|relationship| relationship.target_name.as_str())
        .collect();
    assert!(calls.contains(&"helper"), "{calls:?}");
    assert!(calls.contains(&"RateLimiter"), "{calls:?}");
    assert!(calls.contains(&"load_limit"), "{calls:?}");

    let keys: std::collections::HashSet<&str> = extracted
        .symbols
        .iter()
        .map(|symbol| symbol.symbol_key.as_str())
        .collect();
    assert_eq!(
        keys.len(),
        extracted.symbols.len(),
        "symbol keys are unique"
    );
}

#[test]
fn extractors_reject_wrong_language_input() {
    let registry = builtin_registry();
    let hash = "a".repeat(64);
    let input = ExtractInput {
        relative_path: Path::new("src/lib.rs"),
        language: Language::Python,
        source: "def f():\n    pass\n",
        content_hash: &hash,
        size_bytes: 20,
        mtime_ns: 1,
        line_count: 2,
        is_generated: false,
    };
    let error = registry
        .get(Language::Rust)
        .expect("rust")
        .extract(&input)
        .expect_err("language mismatch");
    assert!(
        error.to_string().contains("cannot extract python"),
        "{error}"
    );
}
