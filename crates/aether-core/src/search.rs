//! Basic keyword search over the FTS5 symbol index.
//!
//! Query text is reduced to alphanumeric/underscore tokens, lowercased, and
//! turned into quoted prefix terms joined with `OR`. FTS5 syntax characters
//! from user input never reach `MATCH`. Results are ordered by BM25 relevance
//! with deterministic tie-breaking and filtered to active repositories, files,
//! and symbols. Reported scores are scaled so the best hit for a query is 1.0.

use rusqlite::params_from_iter;
use rusqlite::types::Value;
use serde::Serialize;
use thiserror::Error;

use crate::config::Config;
use crate::storage::{Database, StorageError};

const MAX_QUERY_TERMS: usize = 12;
const MAX_QUERY_TERM_CHARS: usize = 64;
const MAX_DOCUMENTATION_CHARS: usize = 400;

const ALLOWED_LANGUAGES: &[&str] = &[
    "rust",
    "typescript",
    "javascript",
    "python",
    "ruby",
    "lua",
    "go",
];

const ALLOWED_KINDS: &[&str] = &[
    "function",
    "method",
    "class",
    "struct",
    "enum",
    "trait",
    "interface",
    "type_alias",
    "module",
    "namespace",
    "constant",
    "static",
    "variable",
    "macro",
    "union",
    "protocol",
    "field",
    "property",
    "constructor",
    "other",
];

/// Optional filters for a search.
#[derive(Debug, Clone, Default)]
pub struct SearchFilters {
    /// Maximum results. `None` uses `search.default_limit` from configuration.
    pub limit: Option<usize>,
    /// Restrict to one language name, such as `rust`.
    pub language: Option<String>,
    /// Restrict to a repository stable ID or name.
    pub repo: Option<String>,
    /// Restrict to a symbol kind, such as `function`.
    pub kind: Option<String>,
}

/// One search hit.
#[derive(Debug, Clone, Serialize)]
pub struct SearchResult {
    /// Relative BM25 relevance within this result set; the best hit is `1.0`.
    pub score: f64,
    /// Repository stable ID.
    pub repo_id: String,
    /// Repository display name.
    pub repo_name: String,
    /// File row ID.
    pub file_id: i64,
    /// Repository-relative path using `/` separators.
    pub path: String,
    /// File language.
    pub language: String,
    /// Symbol row ID.
    pub symbol_id: i64,
    /// Stable symbol key within the file.
    pub symbol_key: String,
    /// Unqualified symbol name.
    pub name: String,
    /// Qualified symbol name.
    pub qualified_name: String,
    /// Symbol kind.
    pub kind: String,
    /// Declaration signature, when available.
    pub signature: Option<String>,
    /// Documentation snippet, when available.
    pub documentation: Option<String>,
    /// Normalized visibility.
    pub visibility: Option<String>,
    /// Whether the symbol is exported.
    pub is_exported: bool,
    /// Complexity proxy reported by the extractor.
    pub complexity: u32,
    /// One-based first line.
    pub start_line: u32,
    /// Zero-based first column.
    pub start_column: u32,
    /// One-based last line.
    pub end_line: u32,
    /// Zero-based last column.
    pub end_column: u32,
}

/// Search response.
#[derive(Debug, Clone, Serialize)]
pub struct SearchResults {
    /// Original query text, trimmed.
    pub query: String,
    /// Effective result limit.
    pub limit: usize,
    /// Hits ordered by descending relevance.
    pub results: Vec<SearchResult>,
}

/// Errors from searching.
#[derive(Debug, Error)]
pub enum SearchError {
    /// The query contains no alphanumeric tokens.
    #[error("query must contain at least one word with letters, digits, or underscores")]
    InvalidQuery,

    /// A symbol-kind filter is not in the schema vocabulary.
    #[error("unknown symbol kind `{kind}`; expected one of: {allowed}")]
    InvalidKind {
        /// Provided kind.
        kind: String,
        /// Comma-separated allowed kinds.
        allowed: String,
    },

    /// A language filter is not a known language name.
    #[error("unknown language `{language}`; expected one of: {allowed}")]
    InvalidLanguage {
        /// Provided language.
        language: String,
        /// Comma-separated allowed languages.
        allowed: String,
    },

    /// Limit is zero or above `search.max_limit`.
    #[error("limit {value} is outside the accepted range 1..={max}")]
    InvalidLimit {
        /// Provided limit.
        value: usize,
        /// Configured maximum.
        max: usize,
    },

    /// SQLite could not run the search.
    #[error(transparent)]
    Storage(#[from] StorageError),
}

/// Search active symbols using FTS5 keyword matching.
pub fn search_symbols(
    db: &Database,
    config: &Config,
    query: &str,
    filters: &SearchFilters,
) -> Result<SearchResults, SearchError> {
    let tokens = query_tokens(query);
    if tokens.is_empty() {
        return Err(SearchError::InvalidQuery);
    }
    let fts_query = tokens
        .iter()
        .map(|token| format!("\"{token}\"*"))
        .collect::<Vec<_>>()
        .join(" OR ");

    let max_limit = config.search.max_limit.max(1);
    let limit = match filters.limit {
        Some(0) => {
            return Err(SearchError::InvalidLimit {
                value: 0,
                max: max_limit,
            });
        }
        Some(value) if value > max_limit => {
            return Err(SearchError::InvalidLimit {
                value,
                max: max_limit,
            });
        }
        Some(value) => value,
        None => config.search.default_limit.clamp(1, max_limit),
    };

    let mut values: Vec<Value> = vec![Value::Text(fts_query)];
    let mut conditions: Vec<&str> = vec![
        "symbols_fts MATCH ?",
        "s.deleted_at IS NULL",
        "f.deleted_at IS NULL",
        "r.deleted_at IS NULL",
    ];

    let language = normalized_filter(filters.language.as_deref());
    if let Some(language) = &language {
        if !ALLOWED_LANGUAGES.contains(&language.as_str()) {
            return Err(SearchError::InvalidLanguage {
                language: language.clone(),
                allowed: ALLOWED_LANGUAGES.join(", "),
            });
        }
        conditions.push("f.language = ?");
        values.push(Value::Text(language.clone()));
    }

    let kind = normalized_filter(filters.kind.as_deref());
    if let Some(kind) = &kind {
        if !ALLOWED_KINDS.contains(&kind.as_str()) {
            return Err(SearchError::InvalidKind {
                kind: kind.clone(),
                allowed: ALLOWED_KINDS.join(", "),
            });
        }
        conditions.push("s.kind = ?");
        values.push(Value::Text(kind.clone()));
    }

    let repo = normalized_filter(filters.repo.as_deref());
    if let Some(repo) = &repo {
        conditions.push("(r.id = ? OR r.name = ? COLLATE NOCASE)");
        values.push(Value::Text(repo.clone()));
        values.push(Value::Text(repo.clone()));
    }

    let sql = format!(
        "SELECT s.id, s.symbol_key, s.name, s.qualified_name, s.kind, s.language,
                s.signature, s.documentation, s.visibility, s.is_exported, s.complexity,
                s.start_line, s.start_column, s.end_line, s.end_column,
                f.id, f.path, r.id, r.name,
                -bm25(symbols_fts, 10.0, 5.0, 2.0, 1.0) AS score
         FROM symbols_fts
         JOIN symbols s ON s.id = symbols_fts.rowid
         JOIN files f ON f.id = s.file_id
         JOIN repositories r ON r.id = f.repo_id
         WHERE {}
         ORDER BY score DESC, r.id ASC, f.path ASC, s.start_line ASC, s.id ASC
         LIMIT ?",
        conditions.join(" AND ")
    );
    values.push(Value::Integer(i64::try_from(limit).unwrap_or(i64::MAX)));

    let db_path = db.path().to_path_buf();
    let mut statement = db.connection().prepare(&sql).map_err(|source| {
        SearchError::Storage(StorageError::Sqlite {
            path: db_path.clone(),
            source,
        })
    })?;
    let rows = statement
        .query_map(params_from_iter(values), row_to_result)
        .map_err(|source| {
            SearchError::Storage(StorageError::Sqlite {
                path: db_path.clone(),
                source,
            })
        })?;
    let mut results = Vec::new();
    for row in rows {
        let result = row.map_err(|source| {
            SearchError::Storage(StorageError::Sqlite {
                path: db_path.clone(),
                source,
            })
        })?;
        results.push(result);
    }

    // SQLite's bm25() values are small negative numbers and the absolute scale
    // depends on corpus statistics. Ranking is already final, so scale the hits
    // relative to the best one for a stable, readable 0..=1 score.
    let best = results
        .iter()
        .map(|result| result.score)
        .fold(0.0_f64, f64::max);
    if best > 0.0 {
        for result in &mut results {
            result.score = (result.score / best).clamp(0.0, 1.0);
        }
    } else {
        for result in &mut results {
            result.score = 0.0;
        }
    }

    Ok(SearchResults {
        query: query.trim().to_owned(),
        limit,
        results,
    })
}

fn row_to_result(row: &rusqlite::Row<'_>) -> Result<SearchResult, rusqlite::Error> {
    let documentation: Option<String> = row.get(7)?;
    let score: f64 = row.get(19)?;
    Ok(SearchResult {
        score,
        repo_id: row.get(17)?,
        repo_name: row.get(18)?,
        file_id: row.get(15)?,
        path: row.get(16)?,
        language: row.get(5)?,
        symbol_id: row.get(0)?,
        symbol_key: row.get(1)?,
        name: row.get(2)?,
        qualified_name: row.get(3)?,
        kind: row.get(4)?,
        signature: row.get(6)?,
        documentation: documentation.map(|value| truncate_text(&value, MAX_DOCUMENTATION_CHARS)),
        visibility: row.get(8)?,
        is_exported: row.get::<_, i64>(9)? != 0,
        complexity: u32::try_from(row.get::<_, i64>(10)?).unwrap_or(0),
        start_line: u32::try_from(row.get::<_, i64>(11)?).unwrap_or(0),
        start_column: u32::try_from(row.get::<_, i64>(12)?).unwrap_or(0),
        end_line: u32::try_from(row.get::<_, i64>(13)?).unwrap_or(0),
        end_column: u32::try_from(row.get::<_, i64>(14)?).unwrap_or(0),
    })
}

fn normalized_filter(value: Option<&str>) -> Option<String> {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_ascii_lowercase)
}

/// Split a query into safe lowercase tokens. Never returns FTS syntax.
///
/// Tokens are runs of Unicode alphanumeric characters or `_`. At most 12
/// unique tokens of at most 64 characters each are used; the rest are ignored
/// to keep queries bounded.
pub fn query_tokens(query: &str) -> Vec<String> {
    let mut tokens: Vec<String> = Vec::new();
    let mut current = String::new();
    let push = |current: &mut String, tokens: &mut Vec<String>| {
        if current.is_empty() {
            return;
        }
        let token = std::mem::take(current);
        if tokens.len() < MAX_QUERY_TERMS && !tokens.contains(&token) {
            tokens.push(token);
        }
    };
    for character in query.chars() {
        if character.is_alphanumeric() || character == '_' {
            if current.chars().count() < MAX_QUERY_TERM_CHARS {
                current.extend(character.to_lowercase());
            }
        } else {
            push(&mut current, &mut tokens);
        }
    }
    push(&mut current, &mut tokens);
    tokens
}

fn truncate_text(value: &str, max_chars: usize) -> String {
    if value.chars().count() <= max_chars {
        value.to_owned()
    } else {
        let mut result: String = value.chars().take(max_chars).collect();
        result.push('…');
        result
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tokens_are_safe_and_bounded() {
        let tokens = query_tokens("Rate limiting: \"foo\" AND (bar*)");
        assert_eq!(tokens, vec!["rate", "limiting", "foo", "and", "bar"]);
        assert!(query_tokens("***").is_empty());
        assert!(query_tokens("   ").is_empty());

        let many = (0..30)
            .map(|index| format!("word{index}"))
            .collect::<Vec<_>>()
            .join(" ");
        assert_eq!(query_tokens(&many).len(), MAX_QUERY_TERMS);

        let long = "a".repeat(200);
        assert_eq!(query_tokens(&long)[0].chars().count(), MAX_QUERY_TERM_CHARS);
    }

    #[test]
    fn keeps_snake_case_identifiers_whole() {
        assert_eq!(
            query_tokens("rate_limiter check_quota"),
            vec!["rate_limiter", "check_quota"]
        );
    }
}
