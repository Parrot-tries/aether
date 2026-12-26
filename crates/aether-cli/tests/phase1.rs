//! Phase 1 end-to-end tests against fixture repositories and the compiled binary.

use std::ffi::OsStr;
use std::fs;
use std::path::PathBuf;
use std::process::{Command, Output};

use serde_json::Value;
use tempfile::TempDir;

struct Sandbox {
    temp: TempDir,
    work: PathBuf,
    config_dir: PathBuf,
    data_dir: PathBuf,
}

impl Sandbox {
    fn new() -> Self {
        let temp = tempfile::tempdir().expect("temp dir");
        let work = temp.path().join("work");
        let config_dir = temp.path().join("config");
        let data_dir = temp.path().join("data");
        fs::create_dir_all(&work).expect("work dir");
        Self {
            temp,
            work,
            config_dir,
            data_dir,
        }
    }

    fn run<I, S>(&self, args: I) -> Output
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        Command::new(env!("CARGO_BIN_EXE_aether"))
            .current_dir(&self.work)
            .env("AETHER_CONFIG_DIR", &self.config_dir)
            .env("AETHER_DATA_DIR", &self.data_dir)
            .env("HOME", self.temp.path().join("home"))
            .env_remove("NO_COLOR")
            .args(args)
            .output()
            .expect("run aether")
    }

    fn run_json<I, S>(&self, args: I) -> (i32, Value)
    where
        I: IntoIterator<Item = S>,
        S: AsRef<OsStr>,
    {
        let output = self.run(args);
        let code = output.status.code().unwrap_or(-1);
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        let value: Value = serde_json::from_str(stdout.trim()).unwrap_or_else(|error| {
            panic!("stdout is not one JSON object: {error}\nstdout: {stdout}\nstderr: {stderr}")
        });
        (code, value)
    }

    fn trial_token(&self) -> PathBuf {
        self.data_dir.join("license").join("trial.json")
    }

    fn global_config(&self) -> PathBuf {
        self.config_dir.join("config.toml")
    }

    fn write_config(&self, roots: &[PathBuf], extra: &str) {
        fs::create_dir_all(&self.config_dir).expect("config dir");
        let root_list = roots
            .iter()
            .map(|root| {
                serde_json::to_string(root.to_str().expect("utf8 root"))
                    .expect("encode root string")
            })
            .collect::<Vec<_>>()
            .join(", ");
        let mut text = format!("[index]\nroots = [{root_list}]\n");
        if !extra.trim().is_empty() {
            text.push_str(extra.trim());
            text.push('\n');
        }
        fs::write(self.global_config(), text).expect("write config");
    }

    fn write_text(&self, relative: &str, content: &str) -> PathBuf {
        let path = self.work.join(relative);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("create parent");
        }
        fs::write(&path, content).expect("write fixture file");
        path
    }

    fn init_git_repo(&self, relative: &str) -> PathBuf {
        let repo = self.work.join(relative);
        fs::create_dir_all(repo.join(".git")).expect("create .git");
        fs::write(repo.join(".git").join("HEAD"), "ref: refs/heads/main\n").expect("write HEAD");
        repo
    }
}

fn assert_success(value: &Value) {
    assert_eq!(
        value["ok"].as_bool(),
        Some(true),
        "unexpected response: {value}"
    );
}

fn assert_error(value: &Value, code: &str) -> String {
    assert_eq!(
        value["ok"].as_bool(),
        Some(false),
        "unexpected response: {value}"
    );
    assert_eq!(
        value["error"]["code"].as_str(),
        Some(code),
        "unexpected response: {value}"
    );
    value["error"]["message"]
        .as_str()
        .unwrap_or_else(|| panic!("error message missing: {value}"))
        .to_owned()
}

fn search(sandbox: &Sandbox, args: &[&str]) -> (i32, Value) {
    let mut full = vec!["search"];
    full.extend_from_slice(args);
    full.push("--json");
    sandbox.run_json(full)
}

fn result_names(value: &Value) -> Vec<String> {
    value["data"]["results"]
        .as_array()
        .unwrap_or_else(|| panic!("results array missing: {value}"))
        .iter()
        .map(|result| result["name"].as_str().unwrap_or("").to_owned())
        .collect()
}

fn result_paths(value: &Value) -> Vec<String> {
    value["data"]["results"]
        .as_array()
        .unwrap_or_else(|| panic!("results array missing: {value}"))
        .iter()
        .map(|result| result["path"].as_str().unwrap_or("").to_owned())
        .collect()
}

fn setup_payments_fixture(sandbox: &Sandbox) -> PathBuf {
    let repos_root = sandbox.work.join("repos");
    let payments = repos_root.join("payments");
    fs::create_dir_all(payments.join(".git")).expect("payments .git");
    fs::write(payments.join(".git").join("HEAD"), "ref: refs/heads/main\n").expect("HEAD");
    fs::write(payments.join(".gitignore"), "target/\nignored.rs\n").expect("gitignore");
    fs::write(payments.join(".aetherignore"), "secret/\n").expect("aetherignore");

    sandbox.write_text(
        "repos/payments/src/rate_limit.rs",
        r#"use std::collections::HashMap;

/// Limits requests for one client.
pub struct RateLimiter {
    pub limit: u32,
}

impl RateLimiter {
    /// Return true when a request fits.
    pub fn check(&self, client: &str) -> bool {
        helper(client) && self.limit > 0
    }
}

fn helper(client: &str) -> bool {
    !client.is_empty()
}
"#,
    );
    sandbox.write_text(
        "repos/payments/src/app.ts",
        r#"import { helper } from "./shared";

/** Token bucket limiter. */
export class RateLimiter {
  limit: number;

  constructor(limit: number) {
    this.limit = limit;
  }

  /** Return true when a request fits. */
  check(client: string): boolean {
    return helper(client) && this.limit > 0;
  }
}

export function tsOnlyMarker(client: string): boolean {
  return client.length > 0;
}
"#,
    );
    sandbox.write_text(
        "repos/payments/src/worker.py",
        r#"from .base import BaseWorker


class RateLimiter:
    """Token bucket limiter."""

    limit: int = 100

    def check(self, client: str) -> bool:
        """Return true when a request fits."""
        if self.limit <= 0:
            return False
        return helper(client)


def helper(client: str) -> bool:
    return bool(client.strip())


def python_only_marker() -> int:
    return 1
"#,
    );

    // Ignored by .gitignore, .aetherignore, or hidden-file filtering.
    sandbox.write_text(
        "repos/payments/ignored.rs",
        "pub fn ignored_symbol() -> u32 { 1 }\n",
    );
    sandbox.write_text(
        "repos/payments/target/ignored.rs",
        "pub fn target_symbol() -> u32 { 1 }\n",
    );
    sandbox.write_text(
        "repos/payments/secret/secret.rs",
        "pub fn secret_symbol() -> u32 { 1 }\n",
    );
    sandbox.write_text(
        "repos/payments/.hidden.rs",
        "pub fn hidden_symbol() -> u32 { 1 }\n",
    );

    // File-level problems: each must be reported, and none may leave active rows.
    sandbox.write_text("repos/payments/src/broken.rs", "pub fn BrokenSymbol( {\n");
    sandbox.write_text("repos/payments/legacy.js", "function legacyFunction() {}\n");
    fs::write(payments.join("binary.rs"), b"pub fn binary_symbol() {}\0\n")
        .expect("binary fixture");
    let mut huge = String::from("pub fn huge_marker() -> u32 {\n    1\n}\n");
    while huge.len() <= 1_200 {
        huge.push_str("// padding padding padding padding padding padding padding\n");
    }
    fs::write(payments.join("huge.rs"), huge).expect("huge fixture");
    fs::write(payments.join("README.md"), "# Payments fixture\n").expect("readme");

    repos_root
}

#[test]
fn index_search_incremental_delete_force_and_trial_fixture_repository() {
    let sandbox = Sandbox::new();
    let repos_root = setup_payments_fixture(&sandbox);
    sandbox.write_config(&[repos_root], "max_file_size_kb = 1\n");

    // No index yet: the trial must not have started.
    let (code, value) = sandbox.run_json(["trial", "status", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(
        value["data"]["trial"]["state"].as_str(),
        Some("not_started")
    );
    assert!(!sandbox.trial_token().exists());

    // First index commits and only then starts the trial.
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    let repositories = value["data"]["report"]["repositories"]
        .as_array()
        .expect("repository reports");
    assert_eq!(repositories.len(), 1, "{value}");
    let report = &repositories[0];
    assert_eq!(report["name"].as_str(), Some("payments"));
    assert_eq!(report["kind"].as_str(), Some("git"));
    assert_eq!(report["mode"].as_str(), Some("full"));
    assert_eq!(report["files_seen"].as_u64(), Some(6));
    assert_eq!(report["files_indexed"].as_u64(), Some(3));
    assert_eq!(report["files_skipped"].as_u64(), Some(0));
    assert_eq!(report["files_removed"].as_u64(), Some(0));
    assert_eq!(report["files_failed"].as_u64(), Some(1));
    assert_eq!(report["files_unsupported"].as_u64(), Some(1));
    assert_eq!(report["files_too_large"].as_u64(), Some(1));
    assert_eq!(report["files_binary"].as_u64(), Some(1));
    assert!(report["symbols_written"].as_u64().unwrap_or(0) >= 10);
    assert!(report["relationships_written"].as_u64().unwrap_or(0) >= 3);
    let warnings = report["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(warnings.contains("broken.rs"), "{warnings}");
    assert!(warnings.contains("javascript"), "{warnings}");

    assert_eq!(value["data"]["trial"]["state"].as_str(), Some("active"));
    assert_eq!(value["data"]["trial"]["days_remaining"].as_u64(), Some(90));
    assert_eq!(
        value["data"]["trial"]["commercial_features_available"].as_bool(),
        Some(true)
    );
    let started_at = value["data"]["trial"]["started_at"]
        .as_i64()
        .expect("trial started_at");
    let repo_id = report["repo_id"].as_str().expect("repo id").to_owned();
    assert!(sandbox.trial_token().is_file());
    let token_after_first_index = fs::read(sandbox.trial_token()).expect("read trial token");

    // Status reflects the committed index and active trial.
    let (code, value) = sandbox.run_json(["status", "--json"]);
    assert_eq!(code, 0, "{value}");
    let data = &value["data"];
    assert_eq!(
        data["build_phase"].as_str(),
        Some("phase_1_indexing_and_search")
    );
    assert_eq!(data["trial"]["state"].as_str(), Some("active"));
    assert_eq!(data["storage"]["repositories"].as_u64(), Some(1));
    assert_eq!(data["storage"]["files"].as_u64(), Some(3));
    assert!(data["storage"]["symbols"].as_u64().unwrap_or(0) >= 10);
    assert_eq!(data["capabilities"]["indexing"].as_bool(), Some(true));
    assert_eq!(data["capabilities"]["search"].as_bool(), Some(true));

    // Keyword search spans all three languages and respects FTS escaping.
    let (code, value) = search(&sandbox, &["rate limiter"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    let results = value["data"]["results"].as_array().expect("results");
    assert!(results.len() >= 3, "{value}");
    let paths = result_paths(&value);
    assert!(paths.contains(&"src/rate_limit.rs".to_owned()), "{paths:?}");
    assert!(paths.contains(&"src/app.ts".to_owned()), "{paths:?}");
    assert!(paths.contains(&"src/worker.py".to_owned()), "{paths:?}");
    let first = &results[0];
    assert_eq!(first["repo_name"].as_str(), Some("payments"));
    assert_eq!(first["repo_id"].as_str(), Some(repo_id.as_str()));
    assert!(first["score"].as_f64().is_some());
    assert!(first["start_line"].as_u64().unwrap_or(0) >= 1);
    assert!(first["end_line"].as_u64().unwrap_or(0) >= first["start_line"].as_u64().unwrap_or(0));

    // Filters: language, kind, repository name, repository id.
    let (code, value) = search(
        &sandbox,
        &["RateLimiter", "--language", "rust", "--kind", "struct"],
    );
    assert_eq!(code, 0, "{value}");
    let results = value["data"]["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "{value}");
    assert_eq!(results[0]["name"].as_str(), Some("RateLimiter"));
    assert_eq!(results[0]["kind"].as_str(), Some("struct"));
    assert_eq!(results[0]["language"].as_str(), Some("rust"));
    assert_eq!(results[0]["path"].as_str(), Some("src/rate_limit.rs"));
    assert_eq!(results[0]["is_exported"].as_bool(), Some(true));
    assert!(
        results[0]["signature"]
            .as_str()
            .unwrap_or("")
            .contains("struct RateLimiter")
    );
    assert!(
        results[0]["documentation"]
            .as_str()
            .unwrap_or("")
            .contains("Limits requests")
    );

    let (code, value) = search(
        &sandbox,
        &["check", "--language", "typescript", "--kind", "method"],
    );
    assert_eq!(code, 0, "{value}");
    let results = value["data"]["results"].as_array().expect("results");
    assert_eq!(results.len(), 1, "{value}");
    assert_eq!(
        results[0]["qualified_name"].as_str(),
        Some("RateLimiter.check")
    );
    assert_eq!(results[0]["path"].as_str(), Some("src/app.ts"));

    let (code, value) = search(&sandbox, &["tsOnlyMarker", "--repo", "payments"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(result_names(&value), vec!["tsOnlyMarker"]);

    let (code, value) = search(
        &sandbox,
        &["python_only_marker", "--repo", repo_id.as_str()],
    );
    assert_eq!(code, 0, "{value}");
    assert_eq!(result_names(&value), vec!["python_only_marker"]);

    // Ignored, hidden, oversized, binary, broken, and unsupported files are absent.
    for query in [
        "ignored_symbol",
        "target_symbol",
        "secret_symbol",
        "hidden_symbol",
        "BrokenSymbol",
        "binary_symbol",
        "huge_marker",
        "legacyFunction",
    ] {
        let (code, value) = search(&sandbox, &[query]);
        assert_eq!(code, 0, "{value}");
        assert!(
            result_names(&value).is_empty(),
            "query `{query}` should have no results: {value}"
        );
    }

    // Invalid search inputs are usable errors (exit code 2), not panics.
    let (code, value) = search(&sandbox, &["rate", "--kind", "bogus"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "search_error");
    assert!(message.contains("unknown symbol kind"), "{message}");
    assert!(message.contains("function"), "{message}");

    let (code, value) = search(&sandbox, &["rate", "--language", "cobol"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "search_error");
    assert!(message.contains("unknown language"), "{message}");

    let (code, value) = search(&sandbox, &["rate", "--limit", "0"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "search_error");
    assert!(message.contains("1..="), "{message}");

    let (code, value) = search(&sandbox, &["rate", "--limit", "999"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "search_error");
    assert!(message.contains("200"), "{message}");

    let (code, value) = search(&sandbox, &["***"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "search_error");
    assert!(message.contains("at least one word"), "{message}");

    // Incremental run: nothing changed, so no extraction and no trial reset.
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["mode"].as_str(), Some("incremental"));
    assert_eq!(report["files_indexed"].as_u64(), Some(0));
    assert_eq!(report["files_skipped"].as_u64(), Some(3));
    assert_eq!(report["files_removed"].as_u64(), Some(0));
    assert_eq!(report["symbols_written"].as_u64(), Some(0));
    assert_eq!(report["relationships_written"].as_u64(), Some(0));
    assert_eq!(
        value["data"]["trial"]["started_at"].as_i64(),
        Some(started_at)
    );
    assert_eq!(
        fs::read(sandbox.trial_token()).expect("read trial token"),
        token_after_first_index,
        "a later index must not rewrite the trial token"
    );

    // Edit one Rust file: only that file is re-extracted.
    let rust_file = sandbox.work.join("repos/payments/src/rate_limit.rs");
    let mut rust_source = fs::read_to_string(&rust_file).expect("read rust fixture");
    rust_source.push_str("\npub fn quota_window() -> u32 {\n    42\n}\n");
    fs::write(&rust_file, rust_source).expect("update rust fixture");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["mode"].as_str(), Some("incremental"));
    assert_eq!(report["files_indexed"].as_u64(), Some(1));
    assert_eq!(report["files_skipped"].as_u64(), Some(2));
    assert_eq!(report["files_removed"].as_u64(), Some(0));
    assert!(report["symbols_written"].as_u64().unwrap_or(0) >= 1);
    let (code, value) = search(&sandbox, &["quota_window"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(result_names(&value), vec!["quota_window"]);
    assert_eq!(result_paths(&value), vec!["src/rate_limit.rs"]);

    // Corrupt a previously indexed file: its stale rows are removed, with a warning.
    let python_file = sandbox.work.join("repos/payments/src/worker.py");
    fs::write(&python_file, "def broken(:\n    pass\n").expect("corrupt python fixture");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["mode"].as_str(), Some("incremental"));
    assert_eq!(report["files_indexed"].as_u64(), Some(0));
    assert_eq!(report["files_skipped"].as_u64(), Some(2));
    assert_eq!(report["files_removed"].as_u64(), Some(1));
    assert_eq!(report["files_failed"].as_u64(), Some(2));
    let warnings = report["warnings"]
        .as_array()
        .expect("warnings")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(warnings.contains("worker.py"), "{warnings}");
    let (_, value) = search(&sandbox, &["python_only_marker"]);
    assert!(result_names(&value).is_empty(), "{value}");

    // Repair the Python file with new content: it is indexed and searchable again.
    fs::write(
        &python_file,
        r#"from .base import BaseWorker


class RateLimiter:
    """Token bucket limiter."""

    limit: int = 100

    def check(self, client: str) -> bool:
        return self.limit > 0 and helper(client)


def helper(client: str) -> bool:
    return bool(client.strip())


def fixed_python_marker() -> int:
    return 2
"#,
    )
    .expect("repair python fixture");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["files_indexed"].as_u64(), Some(1));
    assert_eq!(report["files_skipped"].as_u64(), Some(2));
    assert_eq!(report["files_removed"].as_u64(), Some(0));
    assert_eq!(report["files_failed"].as_u64(), Some(1));
    let (_, value) = search(&sandbox, &["fixed_python_marker"]);
    assert_eq!(result_names(&value), vec!["fixed_python_marker"]);
    let (_, value) = search(&sandbox, &["python_only_marker"]);
    assert!(result_names(&value).is_empty(), "{value}");

    // Delete a file: it is soft-deleted and disappears from search.
    fs::remove_file(sandbox.work.join("repos/payments/src/app.ts")).expect("delete ts fixture");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["files_indexed"].as_u64(), Some(0));
    assert_eq!(report["files_skipped"].as_u64(), Some(2));
    assert_eq!(report["files_removed"].as_u64(), Some(1));
    let (_, value) = search(&sandbox, &["tsOnlyMarker"]);
    assert!(result_names(&value).is_empty(), "{value}");

    // Force re-extracts both remaining valid files; the trial still does not move.
    let (code, value) = sandbox.run_json(["index", "--force", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["mode"].as_str(), Some("full"));
    assert_eq!(report["files_indexed"].as_u64(), Some(2));
    assert_eq!(report["files_skipped"].as_u64(), Some(0));
    assert_eq!(report["files_removed"].as_u64(), Some(0));
    assert_eq!(report["files_failed"].as_u64(), Some(1));
    assert_eq!(
        value["data"]["trial"]["started_at"].as_i64(),
        Some(started_at)
    );
    assert_eq!(
        fs::read(sandbox.trial_token()).expect("read trial token"),
        token_after_first_index
    );

    // Human output: progress on stderr, report and trial on stdout.
    let output = sandbox.run(["index"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("Indexing payments (1/1)"), "{stderr}");
    assert!(stdout.contains("Indexed repositories: 1"), "{stdout}");
    assert!(stdout.contains("payments (git, incremental)"), "{stdout}");
    assert!(stdout.contains("Trial"), "{stdout}");
    assert!(stdout.contains("active"), "{stdout}");
    assert!(
        !stdout.contains('\u{1b}'),
        "no ANSI codes in redirected output"
    );

    let output = sandbox.run([
        "search",
        "RateLimiter",
        "--language",
        "python",
        "--kind",
        "class",
    ]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("RateLimiter"), "{stdout}");
    assert!(stdout.contains("src/worker.py"), "{stdout}");
    assert!(stdout.contains("Found 1 result(s)"), "{stdout}");
    assert!(stdout.contains("(score 1.000)"), "{stdout}");

    // A tampered trial token is invalid and must never be reset by another index.
    let junk_token = b"{ this is not a trial token";
    fs::write(sandbox.trial_token(), junk_token).expect("tamper trial token");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(value["data"]["trial"]["state"].as_str(), Some("invalid"));
    assert_eq!(
        value["data"]["trial"]["commercial_features_available"].as_bool(),
        Some(false)
    );
    assert_eq!(
        fs::read(sandbox.trial_token()).expect("read tampered token"),
        junk_token,
        "an invalid trial token must not be overwritten"
    );
}

#[test]
fn trial_waits_for_first_successful_index_and_explicit_paths_work() {
    let sandbox = Sandbox::new();
    let empty = sandbox.work.join("empty");
    fs::create_dir_all(&empty).expect("empty root");
    sandbox.write_config(std::slice::from_ref(&empty), "");

    // A root with no Git repositories fails before the trial is started.
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "index_error");
    assert!(message.contains("no repositories found"), "{message}");
    assert!(
        value["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("include_non_git")
    );
    assert!(!sandbox.trial_token().exists());
    assert!(!sandbox.data_dir.join("license").exists());

    // No configured roots and no positional paths is a clear input error.
    sandbox.write_config(&[], "");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "index_error");
    assert!(message.contains("no repository roots"), "{message}");
    assert!(!sandbox.trial_token().exists());

    // Positional paths override configured roots, even when roots are empty.
    let standalone = sandbox.init_git_repo("standalone");
    sandbox.write_text(
        "standalone/src/lib.rs",
        "/// Standalone marker.\npub fn standalone_marker() -> u32 {\n    7\n}\n",
    );
    let standalone_arg = standalone.to_str().expect("utf8 path");
    let (code, value) = sandbox.run_json(["index", standalone_arg, "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["name"].as_str(), Some("standalone"));
    assert_eq!(report["kind"].as_str(), Some("git"));
    assert_eq!(report["files_indexed"].as_u64(), Some(1));
    assert_eq!(value["data"]["trial"]["state"].as_str(), Some("active"));
    assert!(sandbox.trial_token().is_file());

    let (code, value) = search(&sandbox, &["standalone_marker"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(result_names(&value), vec!["standalone_marker"]);
    assert_eq!(result_paths(&value), vec!["src/lib.rs"]);
}

#[test]
fn discovers_multiple_repositories_and_plain_folder_when_enabled() {
    let sandbox = Sandbox::new();
    let root = sandbox.work.join("all");
    sandbox.init_git_repo("all/alpha");
    sandbox.write_text(
        "all/alpha/src/lib.rs",
        "pub fn alpha_marker() -> u32 { 1 }\n",
    );
    sandbox.init_git_repo("all/beta");
    sandbox.write_text(
        "all/beta/worker.py",
        "def beta_marker() -> int:\n    return 2\n",
    );

    let plain = sandbox.work.join("plain");
    fs::create_dir_all(&plain).expect("plain folder");
    sandbox.write_text(
        "plain/notes.py",
        "def plain_marker() -> int:\n    return 3\n",
    );

    sandbox.write_config(&[root, plain], "include_non_git = true\n");
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let reports = value["data"]["report"]["repositories"]
        .as_array()
        .expect("reports");
    assert_eq!(reports.len(), 3, "{value}");
    let summary: Vec<(String, String)> = reports
        .iter()
        .map(|report| {
            (
                report["name"].as_str().unwrap_or("").to_owned(),
                report["kind"].as_str().unwrap_or("").to_owned(),
            )
        })
        .collect();
    assert_eq!(
        summary,
        vec![
            ("alpha".to_owned(), "git".to_owned()),
            ("beta".to_owned(), "git".to_owned()),
            ("plain".to_owned(), "folder".to_owned()),
        ],
        "{value}"
    );
    for report in reports {
        assert_eq!(report["files_indexed"].as_u64(), Some(1), "{report}");
    }
    let alpha_id = reports[0]["repo_id"].as_str().expect("alpha id").to_owned();
    let (_, value) = search(&sandbox, &["alpha_marker"]);
    assert_eq!(result_names(&value), vec!["alpha_marker"]);
    assert_eq!(
        value["data"]["results"][0]["repo_name"].as_str(),
        Some("alpha")
    );
    let (_, value) = search(&sandbox, &["alpha_marker", "--repo", alpha_id.as_str()]);
    assert_eq!(result_names(&value), vec!["alpha_marker"]);
    let (_, value) = search(&sandbox, &["alpha_marker", "--repo", "beta"]);
    assert!(result_names(&value).is_empty(), "{value}");
    let (_, value) = search(&sandbox, &["plain_marker"]);
    assert_eq!(result_names(&value), vec!["plain_marker"]);
    assert_eq!(
        value["data"]["results"][0]["repo_name"].as_str(),
        Some("plain")
    );
    let (_, value) = search(&sandbox, &["beta_marker", "--language", "python"]);
    assert_eq!(result_names(&value), vec!["beta_marker"]);
}

#[test]
fn bulk_index_rebuilds_fts_and_restores_triggers() {
    let sandbox = Sandbox::new();
    let repo = sandbox.init_git_repo("bulk");
    let mut source = String::new();
    for index in 0..600 {
        source.push_str(&format!(
            "pub fn bulk_symbol_{index:03}() -> u64 {{ {index} }}\n"
        ));
    }
    sandbox.write_text("bulk/src/bulk.rs", &source);
    sandbox.write_config(std::slice::from_ref(&repo), "");

    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["files_indexed"].as_u64(), Some(1));
    assert_eq!(report["symbols_written"].as_u64(), Some(600));
    let (code, value) = search(&sandbox, &["bulk_symbol_599"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(result_names(&value), vec!["bulk_symbol_599"]);

    // A small incremental change must use the restored FTS triggers.
    sandbox.write_text(
        "bulk/src/extra.rs",
        "pub fn trigger_marker() -> u64 { 1 }\n",
    );
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 0, "{value}");
    let report = &value["data"]["report"]["repositories"][0];
    assert_eq!(report["mode"].as_str(), Some("incremental"));
    assert_eq!(report["files_indexed"].as_u64(), Some(1));
    assert_eq!(report["symbols_written"].as_u64(), Some(1));
    let (code, value) = search(&sandbox, &["trigger_marker"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(result_names(&value), vec!["trigger_marker"]);
}
