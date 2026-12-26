//! Shared generated corpus and database setup for the `aether-core` benchmarks.

#![allow(dead_code)]
//!
//! The corpus is created in a temporary directory for each benchmark run and is
//! never committed. Set `AETHER_BENCH_FILES_PER_LANGUAGE` and
//! `AETHER_BENCH_FUNCTIONS_PER_FILE` to scale it. Defaults keep `cargo test
//! --all-targets` and quick `cargo bench` runs short.

use std::fs;
use std::path::{Path, PathBuf};

use aether_core::config::{
    CONFIG_SCHEMA_VERSION, ColorChoice, Config, EmbeddingsConfig, GitConfig, IndexConfig,
    LogFormat, LogLevel, LoggingConfig, SearchConfig, StorageConfig,
};
use aether_core::{Database, IndexOptions, IndexReport, index_repositories};
use tempfile::TempDir;

/// Environment variable for the number of files generated per language.
pub const FILES_ENV: &str = "AETHER_BENCH_FILES_PER_LANGUAGE";
/// Environment variable for the number of functions generated per file.
pub const FUNCTIONS_ENV: &str = "AETHER_BENCH_FUNCTIONS_PER_FILE";

const DEFAULT_FILES_PER_LANGUAGE: usize = 6;
const DEFAULT_FUNCTIONS_PER_FILE: usize = 16;

/// A generated Git repository with Rust, TypeScript, and Python source files.
pub struct BenchCorpus {
    _temp: TempDir,
    /// Repository root. It contains a minimal `.git/HEAD` marker.
    pub root: PathBuf,
    /// Files generated per language (three languages total).
    pub files_per_language: usize,
    /// Functions generated per file.
    pub functions_per_file: usize,
    /// A generated Rust symbol name that matches exactly one symbol.
    pub unique_rust_symbol: String,
}

impl BenchCorpus {
    /// Total number of source files in the corpus.
    pub fn file_count(&self) -> usize {
        self.files_per_language * 3
    }

    /// Total number of generated functions across all files.
    pub fn function_count(&self) -> usize {
        self.file_count() * self.functions_per_file
    }

    /// Path of the first generated Rust file.
    pub fn first_rust_path(&self) -> PathBuf {
        self.root.join("src/rust/compute_0000.rs")
    }
}

/// Generate the benchmark corpus according to the environment overrides.
pub fn generate_corpus() -> BenchCorpus {
    let files_per_language = env_count(FILES_ENV, DEFAULT_FILES_PER_LANGUAGE);
    let functions_per_file = env_count(FUNCTIONS_ENV, DEFAULT_FUNCTIONS_PER_FILE);

    let temp = tempfile::tempdir().expect("create benchmark temp dir");
    let root = temp.path().join("bench-repo");
    fs::create_dir_all(root.join(".git")).expect("create benchmark .git directory");
    fs::write(root.join(".git").join("HEAD"), "ref: refs/heads/main\n")
        .expect("write benchmark HEAD");

    for file in 0..files_per_language {
        write_file(
            &root,
            &format!("src/rust/compute_{file:04}.rs"),
            &rust_source(file, functions_per_file),
        );
        write_file(
            &root,
            &format!("src/typescript/compute_{file:04}.ts"),
            &typescript_source(file, functions_per_file),
        );
        write_file(
            &root,
            &format!("src/python/compute_{file:04}.py"),
            &python_source(file, functions_per_file),
        );
    }

    let unique_rust_symbol = format!(
        "compute_rust_{:04}_{:04}",
        files_per_language / 2,
        functions_per_file / 2
    );

    BenchCorpus {
        _temp: temp,
        root,
        files_per_language,
        functions_per_file,
        unique_rust_symbol,
    }
}

/// Configuration with default indexing and search settings for benchmarks.
pub fn bench_config() -> Config {
    Config {
        schema_version: CONFIG_SCHEMA_VERSION,
        index: IndexConfig {
            roots: Vec::new(),
            respect_gitignore: true,
            respect_aetherignore: true,
            follow_symlinks: false,
            include_hidden: false,
            include_non_git: false,
            max_file_size_kb: 1024,
            workers: 0,
            watch: false,
            debounce_ms: 500,
        },
        storage: StorageConfig {
            database: PathBuf::from(":memory:"),
            busy_timeout_ms: 5_000,
        },
        search: SearchConfig {
            default_limit: 20,
            max_limit: 200,
        },
        git: GitConfig {
            history: true,
            history_depth: 2_000,
        },
        embeddings: EmbeddingsConfig {
            enabled: true,
            provider: "local".to_owned(),
            model: "all-MiniLM-L6-v2".to_owned(),
            dimension: 384,
            batch_size: 32,
        },
        logging: LoggingConfig {
            level: LogLevel::Info,
            format: LogFormat::Pretty,
            color: ColorChoice::Never,
        },
    }
}

/// Open a fresh file-backed benchmark database inside `dir`.
pub fn open_database(dir: &TempDir) -> Database {
    Database::open(dir.path().join("aether.db"), 5_000).expect("open benchmark database")
}

/// Index `root` once with the default extractors and no progress callback.
pub fn index_once(db: &mut Database, config: &Config, root: &Path) -> IndexReport {
    index_repositories(
        db,
        config,
        &IndexOptions {
            roots: vec![root.to_path_buf()],
            force: false,
        },
        |_| {},
    )
    .expect("index benchmark repository")
}

/// Create a fresh database with one committed index of the corpus.
pub fn open_indexed_database(corpus: &BenchCorpus, config: &Config) -> (TempDir, Database) {
    let dir = tempfile::tempdir().expect("create benchmark temp dir");
    let mut db = open_database(&dir);
    let report = index_once(&mut db, config, &corpus.root);
    assert_eq!(
        report.total_files_indexed() as usize,
        corpus.file_count(),
        "all generated files must index cleanly"
    );
    (dir, db)
}

fn env_count(name: &str, default: usize) -> usize {
    match std::env::var(name) {
        Ok(value) => match value.parse::<usize>() {
            Ok(parsed) if parsed > 0 => parsed,
            _ => panic!("{name} must be a positive integer"),
        },
        Err(_) => default,
    }
}

fn write_file(root: &Path, relative: &str, content: &str) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create benchmark source directory");
    }
    fs::write(path, content).expect("write benchmark source file");
}

fn rust_source(file: usize, functions: usize) -> String {
    let mut source = String::new();
    for function in 0..functions {
        let ordinal = file * functions + function;
        source.push_str(&format!(
            "/// Rate limiting compute helper number {ordinal} for Rust file {file}.\n\
             pub fn compute_rust_{file:04}_{function:04}(input: u64) -> u64 {{\n    \
             input.saturating_add({function})\n}}\n\n"
        ));
    }
    source
}

fn typescript_source(file: usize, functions: usize) -> String {
    let mut source = String::new();
    for function in 0..functions {
        let ordinal = file * functions + function;
        source.push_str(&format!(
            "/** Rate limiting compute helper number {ordinal} for TypeScript file {file}. */\n\
             export function compute_typescript_{file:04}_{function:04}(input: number): number {{\n  \
             return input + {function};\n}}\n\n"
        ));
    }
    source
}

fn python_source(file: usize, functions: usize) -> String {
    let mut source = String::new();
    for function in 0..functions {
        let ordinal = file * functions + function;
        source.push_str(&format!(
            "def compute_python_{file:04}_{function:04}(input: int) -> int:\n    \
             \"\"\"Rate limiting compute helper number {ordinal} for Python file {file}.\"\"\"\n    \
             return input + {function}\n\n"
        ));
    }
    source
}
