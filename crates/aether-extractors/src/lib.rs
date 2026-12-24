//! Pluggable language extractor contract and intermediate representation (IR).
//!
//! Phase 1 provides tree-sitter backed extractors for Rust, TypeScript/TSX,
//! and Python through [`builtin_registry`]. JavaScript is detected as a
//! language but has no Phase 1 extractor; Tier 2 languages (Ruby, Lua, Go)
//! follow later.
//!
//! [`ExtractorRegistry::new`] stays empty so custom builds and tests can
//! register their own set. Indexing must treat a missing extractor as "not
//! indexed", never as "indexed with no symbols".

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use thiserror::Error;

mod python;
mod rust;
mod support;
mod typescript;

pub use python::PythonExtractor;
pub use rust::RustExtractor;
pub use typescript::TypeScriptExtractor;

/// Registry with the extractors that ship in this build.
///
/// Phase 1 registers Rust, TypeScript, and Python. The function cannot fail:
/// each built-in extractor declares a different language.
pub fn builtin_registry() -> ExtractorRegistry {
    let mut registry = ExtractorRegistry::new();
    let result = registry
        .register(Box::new(RustExtractor))
        .and_then(|()| registry.register(Box::new(TypeScriptExtractor)))
        .and_then(|()| registry.register(Box::new(PythonExtractor)));
    if let Err(error) = result {
        // Built-in languages are distinct constants in this crate. This branch
        // is unreachable unless two built-ins are edited to collide.
        panic!("built-in extractor registration failed: {error}");
    }
    registry
}

/// Languages Aether can recognise from file names.
///
/// Tier 1 (deep support): Rust, TypeScript, JavaScript, Python.
/// Tier 2 (solid support): Ruby, Lua, Go.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    /// Rust (`.rs`).
    Rust,
    /// TypeScript (`.ts`, `.tsx`, `.mts`, `.cts`).
    TypeScript,
    /// JavaScript (`.js`, `.jsx`, `.mjs`, `.cjs`).
    JavaScript,
    /// Python (`.py`, `.pyi`).
    Python,
    /// Ruby (`.rb`, `Gemfile`, `Rakefile`, `Guardfile`, `Vagrantfile`).
    Ruby,
    /// Lua (`.lua`).
    Lua,
    /// Go (`.go`).
    Go,
}

impl Language {
    /// Lowercase name used in configuration, database rows, and JSON.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::JavaScript => "javascript",
            Self::Python => "python",
            Self::Ruby => "ruby",
            Self::Lua => "lua",
            Self::Go => "go",
        }
    }
}

impl fmt::Display for Language {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(self.as_str())
    }
}

/// Detect a supported language from a file path.
///
/// Matching is case-insensitive for extensions. A file with an unknown
/// extension returns `None`; callers must skip it rather than guess.
pub fn detect_language(path: &Path) -> Option<Language> {
    if matches!(
        path.file_name().and_then(|value| value.to_str()),
        Some("Gemfile" | "Rakefile" | "Guardfile" | "Vagrantfile")
    ) {
        return Some(Language::Ruby);
    }

    let extension = path.extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "rs" => Some(Language::Rust),
        "ts" | "tsx" | "mts" | "cts" => Some(Language::TypeScript),
        "js" | "jsx" | "mjs" | "cjs" => Some(Language::JavaScript),
        "py" | "pyi" => Some(Language::Python),
        "rb" => Some(Language::Ruby),
        "lua" => Some(Language::Lua),
        "go" => Some(Language::Go),
        _ => None,
    }
}

/// Kind of a declared symbol. Values match the `symbols.kind` schema check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    /// Free function.
    Function,
    /// Function or method attached to a type.
    Method,
    /// Class.
    Class,
    /// Struct.
    Struct,
    /// Enum.
    Enum,
    /// Trait.
    Trait,
    /// Interface.
    Interface,
    /// Type alias.
    TypeAlias,
    /// Module declaration.
    Module,
    /// Namespace.
    Namespace,
    /// Constant.
    Constant,
    /// Static item.
    Static,
    /// Variable (for example a module-level binding).
    Variable,
    /// Macro definition.
    Macro,
    /// Union type.
    Union,
    /// Protocol (for example a Python Protocol).
    Protocol,
    /// Field of a struct, class, or interface.
    Field,
    /// Property.
    Property,
    /// Constructor.
    Constructor,
    /// A declaration that does not fit another kind.
    Other,
}

impl SymbolKind {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Method => "method",
            Self::Class => "class",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Interface => "interface",
            Self::TypeAlias => "type_alias",
            Self::Module => "module",
            Self::Namespace => "namespace",
            Self::Constant => "constant",
            Self::Static => "static",
            Self::Variable => "variable",
            Self::Macro => "macro",
            Self::Union => "union",
            Self::Protocol => "protocol",
            Self::Field => "field",
            Self::Property => "property",
            Self::Constructor => "constructor",
            Self::Other => "other",
        }
    }
}

/// Kind of directed edge. Values match the `relationships.kind` schema check.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RelationshipKind {
    /// Lexical containment (for example class to method).
    Contains,
    /// A call expression that targets another symbol.
    Calls,
    /// Import of a module or file.
    Imports,
    /// Export or re-export of a symbol.
    Exports,
    /// Type inheritance.
    Inherits,
    /// Interface or trait implementation.
    Implements,
    /// A type or value is used in a signature or body.
    Uses,
    /// A name references another symbol without being a call.
    References,
    /// A method overrides an inherited method.
    Overrides,
    /// A declaration introduces another symbol.
    Declares,
}

impl RelationshipKind {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Contains => "contains",
            Self::Calls => "calls",
            Self::Imports => "imports",
            Self::Exports => "exports",
            Self::Inherits => "inherits",
            Self::Implements => "implements",
            Self::Uses => "uses",
            Self::References => "references",
            Self::Overrides => "overrides",
            Self::Declares => "declares",
        }
    }
}

/// Symbol visibility normalized across languages.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Visibility {
    /// Visible to all consumers.
    Public,
    /// Visible to subclasses or the same package family.
    Protected,
    /// Visible only inside the declaring scope.
    Private,
    /// Visible inside the crate, module, or package.
    Internal,
}

impl Visibility {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Public => "public",
            Self::Protected => "protected",
            Self::Private => "private",
            Self::Internal => "internal",
        }
    }
}

/// Input supplied to an extractor for one file.
#[derive(Debug, Clone, Copy)]
pub struct ExtractInput<'a> {
    /// Repository-relative path using `/` separators.
    pub relative_path: &'a Path,
    /// Language selected by the indexer.
    pub language: Language,
    /// Complete UTF-8 source text.
    pub source: &'a str,
    /// SHA-256 of the source bytes as lowercase hex.
    pub content_hash: &'a str,
    /// File size in bytes.
    pub size_bytes: u64,
    /// File modification time in Unix epoch nanoseconds.
    pub mtime_ns: i64,
    /// Number of lines in the source.
    pub line_count: u32,
    /// Whether the indexer classified the file as generated.
    pub is_generated: bool,
}

/// One symbol produced by an extractor.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExtractedSymbol {
    /// Stable key within the file: lexical scope, kind, name, and ordinal.
    pub symbol_key: String,
    /// Unqualified source name.
    pub name: String,
    /// Human-readable qualified name.
    pub qualified_name: String,
    /// Symbol kind.
    pub kind: SymbolKind,
    /// One-based first line.
    pub start_line: u32,
    /// Zero-based first column.
    pub start_column: u32,
    /// One-based last line (inclusive).
    pub end_line: u32,
    /// Zero-based last column.
    pub end_column: u32,
    /// Zero-based first byte offset.
    pub start_byte: usize,
    /// Zero-based one-past-last byte offset.
    pub end_byte: usize,
    /// Declaration signature without the body, when available.
    pub signature: Option<String>,
    /// Doc comment text with comment markers removed, when available.
    pub documentation: Option<String>,
    /// Normalized visibility.
    pub visibility: Option<Visibility>,
    /// Whether the symbol is exported from its module or package.
    pub is_exported: bool,
    /// Extractor-provided complexity proxy. Zero means "not measured".
    pub complexity: u32,
}

/// One relationship produced by an extractor.
///
/// Targets are names or symbol keys, not database IDs. A later resolution pass
/// links them to symbols or files and records confidence. An unresolved edge is
/// still useful evidence and is never silently dropped.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedRelationship {
    /// Key of the containing symbol, or `None` for a file-level edge.
    pub source_symbol_key: Option<String>,
    /// Edge kind.
    pub kind: RelationshipKind,
    /// Target name as written in source or resolved locally.
    pub target_name: String,
    /// Target key when the extractor can resolve it inside the same file.
    pub target_symbol_key: Option<String>,
    /// One-based source line of the reference.
    pub source_line: Option<u32>,
    /// Confidence from 0.0 (guess) to 1.0 (syntactically certain).
    pub confidence: f32,
    /// Short source evidence, such as the call expression text.
    pub evidence: Option<String>,
}

/// Complete intermediate representation for one extracted file.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ExtractedFile {
    /// Repository-relative path using `/` separators.
    pub path: PathBuf,
    /// Language used for extraction.
    pub language: Language,
    /// SHA-256 of the source bytes as lowercase hex.
    pub content_hash: String,
    /// File size in bytes.
    pub size_bytes: u64,
    /// File modification time in Unix epoch nanoseconds.
    pub mtime_ns: i64,
    /// Number of lines in the source.
    pub line_count: u32,
    /// Whether the indexer classified the file as generated.
    pub is_generated: bool,
    /// Symbols in source order.
    pub symbols: Vec<ExtractedSymbol>,
    /// Relationships emitted by this extractor.
    pub relationships: Vec<ExtractedRelationship>,
}

/// Errors from an extractor.
#[derive(Debug, Error)]
pub enum ExtractError {
    /// The extractor could not parse or translate the file.
    #[error("extractor for {language} failed on `{path}`: {message}")]
    ExtractionFailed {
        /// Language being extracted.
        language: Language,
        /// File path for diagnostics.
        path: PathBuf,
        /// What failed.
        message: String,
    },

    /// A file was offered to an extractor that handles another language.
    #[error("extractor for {expected} cannot extract {actual}")]
    LanguageMismatch {
        /// Language the extractor declares.
        expected: Language,
        /// Language of the offered input.
        actual: Language,
    },
}

/// A language extractor. Implementations must be pure: no network, no writes.
pub trait Extractor: Send + Sync {
    /// Language this extractor handles.
    fn language(&self) -> Language;

    /// Extract symbols and relationships from one file.
    ///
    /// The implementation must return an error rather than partial or guessed
    /// data when it cannot parse the input reliably.
    fn extract(&self, input: &ExtractInput<'_>) -> Result<ExtractedFile, ExtractError>;
}

/// Error from registering an extractor.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum RegistryError {
    /// An extractor for this language is already registered.
    #[error("an extractor for {language} is already registered")]
    DuplicateLanguage {
        /// Language that already has an extractor.
        language: Language,
    },
}

/// Registry of available extractors, keyed by language.
#[derive(Default)]
pub struct ExtractorRegistry {
    extractors: HashMap<Language, Box<dyn Extractor>>,
}

impl ExtractorRegistry {
    /// Create an empty registry.
    pub fn new() -> Self {
        Self::default()
    }

    /// Register an extractor. Returns an error instead of replacing an existing one.
    pub fn register(&mut self, extractor: Box<dyn Extractor>) -> Result<(), RegistryError> {
        let language = extractor.language();
        if self.extractors.contains_key(&language) {
            return Err(RegistryError::DuplicateLanguage { language });
        }
        self.extractors.insert(language, extractor);
        Ok(())
    }

    /// Look up the extractor for a language.
    pub fn get(&self, language: Language) -> Option<&dyn Extractor> {
        self.extractors.get(&language).map(Box::as_ref)
    }

    /// Languages with a registered extractor, sorted for stable output.
    pub fn languages(&self) -> Vec<Language> {
        let mut languages: Vec<Language> = self.extractors.keys().copied().collect();
        languages.sort_unstable();
        languages
    }

    /// Number of registered extractors.
    pub fn len(&self) -> usize {
        self.extractors.len()
    }

    /// Whether no extractors are registered.
    pub fn is_empty(&self) -> bool {
        self.extractors.is_empty()
    }
}

impl fmt::Debug for ExtractorRegistry {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("ExtractorRegistry")
            .field("languages", &self.languages())
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct DummyExtractor(Language);

    impl Extractor for DummyExtractor {
        fn language(&self) -> Language {
            self.0
        }

        fn extract(&self, input: &ExtractInput<'_>) -> Result<ExtractedFile, ExtractError> {
            if input.language != self.0 {
                return Err(ExtractError::LanguageMismatch {
                    expected: self.0,
                    actual: input.language,
                });
            }
            Ok(ExtractedFile {
                path: input.relative_path.to_path_buf(),
                language: input.language,
                content_hash: input.content_hash.to_owned(),
                size_bytes: input.size_bytes,
                mtime_ns: input.mtime_ns,
                line_count: input.line_count,
                is_generated: input.is_generated,
                symbols: Vec::new(),
                relationships: Vec::new(),
            })
        }
    }

    #[test]
    fn detects_tier_one_and_two_languages() {
        let cases = [
            ("src/lib.rs", Some(Language::Rust)),
            ("app.ts", Some(Language::TypeScript)),
            ("Component.TSX", Some(Language::TypeScript)),
            ("index.mjs", Some(Language::JavaScript)),
            ("service.py", Some(Language::Python)),
            ("worker.rb", Some(Language::Ruby)),
            ("Gemfile", Some(Language::Ruby)),
            ("module.lua", Some(Language::Lua)),
            ("main.go", Some(Language::Go)),
            ("README.md", None),
            ("Makefile", None),
            ("no_extension", None),
        ];
        for (path, expected) in cases {
            assert_eq!(detect_language(Path::new(path)), expected, "path {path}");
        }
    }

    #[test]
    fn registry_starts_empty_and_rejects_duplicates() {
        let mut registry = ExtractorRegistry::new();
        assert!(registry.is_empty());
        assert!(registry.get(Language::Rust).is_none());

        registry
            .register(Box::new(DummyExtractor(Language::Rust)))
            .expect("first registration");
        registry
            .register(Box::new(DummyExtractor(Language::Python)))
            .expect("second registration");
        assert_eq!(registry.len(), 2);
        assert_eq!(registry.languages(), vec![Language::Rust, Language::Python]);

        let error = registry
            .register(Box::new(DummyExtractor(Language::Rust)))
            .expect_err("duplicate must fail");
        assert_eq!(
            error,
            RegistryError::DuplicateLanguage {
                language: Language::Rust
            }
        );
    }

    #[test]
    fn extractor_contract_returns_metadata_and_rejects_mismatch() {
        let mut registry = ExtractorRegistry::new();
        registry
            .register(Box::new(DummyExtractor(Language::Rust)))
            .expect("register");
        let extractor = registry.get(Language::Rust).expect("rust extractor");

        let input = ExtractInput {
            relative_path: Path::new("src/lib.rs"),
            language: Language::Rust,
            source: "pub fn answer() -> u32 { 42 }\n",
            content_hash: &"a".repeat(64),
            size_bytes: 30,
            mtime_ns: 7,
            line_count: 1,
            is_generated: false,
        };
        let extracted = extractor.extract(&input).expect("extract");
        assert_eq!(extracted.path, PathBuf::from("src/lib.rs"));
        assert_eq!(extracted.language, Language::Rust);
        assert!(extracted.symbols.is_empty());

        let wrong = ExtractInput {
            language: Language::Python,
            ..input
        };
        match extractor.extract(&wrong) {
            Err(ExtractError::LanguageMismatch { expected, actual }) => {
                assert_eq!(expected, Language::Rust);
                assert_eq!(actual, Language::Python);
            }
            other => panic!("unexpected result: {other:?}"),
        }
    }

    #[test]
    fn ir_kind_names_match_database_contract() {
        assert_eq!(SymbolKind::TypeAlias.as_str(), "type_alias");
        assert_eq!(SymbolKind::Other.as_str(), "other");
        assert_eq!(RelationshipKind::Implements.as_str(), "implements");
        assert_eq!(Language::TypeScript.as_str(), "typescript");
    }
}
