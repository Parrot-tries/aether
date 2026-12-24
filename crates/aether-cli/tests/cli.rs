//! End-to-end CLI tests against the compiled `aether` binary.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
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

    fn repo(&self, name: &str) -> PathBuf {
        let repo = self.work.join(name);
        fs::create_dir_all(&repo).expect("repo dir");
        repo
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

fn paths_equal(left: &Path, right: &Path) -> bool {
    match (fs::canonicalize(left), fs::canonicalize(right)) {
        (Ok(a), Ok(b)) => a == b,
        _ => left == right,
    }
}

#[test]
fn help_communicates_positioning_and_trial_terms() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(["--help"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("local-first codebase intelligence"),
        "{stdout}"
    );
    assert!(
        stdout.contains("Free for 90 days") || stdout.contains("free for 90 days"),
        "{stdout}"
    );
    assert!(stdout.contains("$5.99/month"), "{stdout}");
    assert!(stdout.contains("config"), "{stdout}");
    assert!(stdout.contains("index"), "{stdout}");
    assert!(stdout.contains("search"), "{stdout}");
}

#[test]
fn index_help_describes_phase_one_behavior_and_examples() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(["index", "--help"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(!stdout.contains("Phase 0"), "{stdout}");
    assert!(stdout.contains("Examples:"), "{stdout}");
    assert!(stdout.contains("aether index --json"), "{stdout}");
    assert!(stdout.contains("--force"), "{stdout}");
    assert!(stdout.contains("trial starts only after"), "{stdout}");

    let search_help = sandbox.run(["search", "--help"]);
    assert_eq!(search_help.status.code(), Some(0));
    let search_stdout = String::from_utf8_lossy(&search_help.stdout);
    assert!(!search_stdout.contains("Phase 0"), "{search_stdout}");
    assert!(search_stdout.contains("--language"), "{search_stdout}");
    assert!(search_stdout.contains("--repo"), "{search_stdout}");
    assert!(search_stdout.contains("--kind"), "{search_stdout}");
}

#[test]
fn status_before_config_works_and_starts_no_trial() {
    let sandbox = Sandbox::new();
    let (code, value) = sandbox.run_json(["status", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    let data = &value["data"];

    assert_eq!(data["name"].as_str(), Some("aether"));
    assert_eq!(
        data["build_phase"].as_str(),
        Some("phase_1_indexing_and_search")
    );
    assert_eq!(data["trial"]["state"].as_str(), Some("not_started"));
    assert_eq!(data["storage"]["schema_version"].as_u64(), Some(1));
    assert_eq!(data["storage"]["repositories"].as_u64(), Some(0));
    assert_eq!(data["capabilities"]["indexing"].as_bool(), Some(true));
    assert_eq!(data["capabilities"]["search"].as_bool(), Some(true));
    assert_eq!(data["capabilities"]["reports"].as_bool(), Some(false));
    let steps = data["next_steps"].as_array().expect("next_steps array");
    assert!(!steps.is_empty(), "first run must guide the user");
    assert!(
        steps[0]
            .as_str()
            .unwrap_or("")
            .contains("config init --root"),
        "{steps:?}"
    );
    assert_eq!(data["warnings"][0]["key"].as_str(), Some("index.roots"));

    let database = PathBuf::from(data["paths"]["database"].as_str().expect("database path"));
    assert_eq!(database, sandbox.data_dir.join("aether.db"));
    assert!(database.is_file(), "status opens and creates the schema");
    assert!(!sandbox.trial_token().exists(), "trial must not start");
    assert!(!sandbox.global_config().exists());
}

#[test]
fn status_human_output_is_calm_and_mentions_the_build_limit() {
    let sandbox = Sandbox::new();
    let output = sandbox.run(["status"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("Aether 0.1.0 - Phase 1 indexing and search build"),
        "{stdout}"
    );
    assert!(stdout.contains("Schema:   v1"), "{stdout}");
    assert!(stdout.contains("not started"), "{stdout}");
    assert!(stdout.contains("Indexing: available"), "{stdout}");
    assert!(stdout.contains("Search:   available"), "{stdout}");
    assert!(
        stdout.contains("Reports:  not available in this build"),
        "{stdout}"
    );
    assert!(stdout.contains("Next steps"), "{stdout}");
    assert!(
        !stdout.contains('\u{1b}'),
        "no ANSI codes in redirected human output"
    );
    assert!(!sandbox.trial_token().exists());
}

#[test]
fn config_init_then_validate_status_and_show_work_together() {
    let sandbox = Sandbox::new();
    let repo = sandbox.repo("repo");
    let repo_text = repo.to_str().expect("utf8 repo path");

    let (code, value) = sandbox.run_json(["config", "init", "--json", "--root", repo_text]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    assert_eq!(
        value["data"]["config_path"].as_str(),
        Some(sandbox.global_config().to_str().expect("utf8 config path"))
    );
    let stored_root = PathBuf::from(
        value["data"]["roots"][0]
            .as_str()
            .expect("root in init response"),
    );
    assert!(paths_equal(&stored_root, &repo));
    let config_text = fs::read_to_string(sandbox.global_config()).expect("read config");
    assert!(
        config_text.contains("# Aether configuration"),
        "comments are preserved"
    );
    assert!(config_text.contains("$5.99") || config_text.contains("[embeddings]"));
    assert!(config_text.contains("[index]"));
    assert!(config_text.contains("roots = ["));

    let (code, value) = sandbox.run_json(["config", "validate", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    assert_eq!(value["data"]["valid"].as_bool(), Some(true));
    assert_eq!(
        value["data"]["sources"][0]["scope"].as_str(),
        Some("global")
    );
    assert_eq!(value["data"]["warnings"].as_array().map(Vec::len), Some(0));

    let (code, value) = sandbox.run_json(["status", "--json"]);
    assert_eq!(code, 0, "{value}");
    let data = &value["data"];
    assert_eq!(data["trial"]["state"].as_str(), Some("not_started"));
    assert_eq!(data["warnings"].as_array().map(Vec::len), Some(0));
    let next_steps = data["next_steps"].as_array().expect("next steps");
    assert!(
        next_steps
            .iter()
            .any(|step| step.as_str().unwrap_or("").contains("aether index")),
        "{next_steps:?}"
    );
    assert_eq!(data["config_sources"].as_array().map(Vec::len), Some(1));
    assert_eq!(data["config_sources"][0]["scope"].as_str(), Some("global"));
    assert!(!sandbox.trial_token().exists());

    let (code, value) = sandbox.run_json(["config", "show", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    let stored = PathBuf::from(
        value["data"]["config"]["index"]["roots"][0]
            .as_str()
            .expect("effective root"),
    );
    assert!(paths_equal(&stored, &repo));
    assert_eq!(
        PathBuf::from(
            value["data"]["paths"]["database"]
                .as_str()
                .expect("database path")
        ),
        sandbox.data_dir.join("aether.db")
    );
    assert_eq!(
        value["data"]["sources"][0]["scope"].as_str(),
        Some("global")
    );

    let output = sandbox.run(["config", "show"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    let parsed: toml::Value = toml::from_str(&stdout).expect("human show is parseable TOML");
    assert_eq!(parsed["schema_version"].as_integer(), Some(1));
    assert!(stdout.contains("# Sources (lowest precedence first)"));
}

#[test]
fn config_init_without_roots_guides_the_user() {
    let sandbox = Sandbox::new();
    let (code, value) = sandbox.run_json(["config", "init", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    assert_eq!(value["data"]["roots"].as_array().map(Vec::len), Some(0));
    let steps = value["data"]["next_steps"].as_array().expect("steps");
    assert!(
        steps
            .iter()
            .any(|step| step.as_str().unwrap_or("").contains("roots")),
        "{steps:?}"
    );

    let (code, value) = sandbox.run_json(["status", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_eq!(
        value["data"]["warnings"][0]["key"].as_str(),
        Some("index.roots")
    );
    assert!(
        !value["data"]["next_steps"]
            .as_array()
            .expect("steps")
            .is_empty()
    );
}

#[test]
fn config_init_refuses_to_overwrite_without_force() {
    let sandbox = Sandbox::new();
    let (code, value) = sandbox.run_json(["config", "init", "--json"]);
    assert_eq!(code, 0, "{value}");

    let (code, value) = sandbox.run_json(["config", "init", "--json"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "config_error");
    assert!(message.contains("already exists"), "{message}");
    assert!(message.contains("--force"), "{message}");
    assert!(
        value["error"]["hint"]
            .as_str()
            .unwrap_or("")
            .contains("--force"),
        "{value}"
    );
    assert!(!sandbox.trial_token().exists());

    let (code, value) = sandbox.run_json(["config", "init", "--json", "--force"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
}

#[test]
fn config_init_rejects_a_missing_root_with_exit_code_two() {
    let sandbox = Sandbox::new();
    let missing = sandbox.work.join("does-not-exist");
    let missing_text = missing.to_str().expect("utf8 path");
    let (code, value) = sandbox.run_json(["config", "init", "--json", "--root", missing_text]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "invalid_argument");
    assert!(message.contains("--root"), "{message}");
    assert!(message.contains("not accessible"), "{message}");
    assert!(!sandbox.global_config().exists());
}

#[test]
fn config_validate_reports_file_and_key_for_a_missing_root() {
    let sandbox = Sandbox::new();
    let missing = sandbox.temp.path().join("missing-root");
    fs::create_dir_all(&sandbox.config_dir).expect("config dir");
    let quoted = serde_json::to_string(missing.to_str().expect("utf8 path")).expect("quote");
    fs::write(
        sandbox.global_config(),
        format!("[index]\nroots = [{quoted}]\n"),
    )
    .expect("write bad config");

    let (code, value) = sandbox.run_json(["config", "validate", "--json"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "config_error");
    assert!(message.contains("index.roots[0]"), "{message}");
    assert!(
        message.contains("config.toml"),
        "message must name the file: {message}"
    );
    assert!(!sandbox.trial_token().exists());
}

#[test]
fn unknown_config_key_fails_with_exit_code_two() {
    let sandbox = Sandbox::new();
    fs::create_dir_all(&sandbox.config_dir).expect("config dir");
    fs::write(sandbox.global_config(), "[index]\nrootz = []\n").expect("write bad config");

    let (code, value) = sandbox.run_json(["status", "--json"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "config_error");
    assert!(message.contains("rootz"), "{message}");
    assert!(!sandbox.data_dir.join("aether.db").exists());
}

#[test]
fn index_without_roots_fails_cleanly_and_starts_no_trial() {
    let sandbox = Sandbox::new();
    let (code, value) = sandbox.run_json(["index", "--json"]);
    assert_eq!(code, 2, "{value}");
    let message = assert_error(&value, "index_error");
    assert!(message.contains("no repository roots"), "{message}");
    assert!(!sandbox.trial_token().exists(), "no trial token is written");
    assert!(
        !sandbox.data_dir.join("license").exists(),
        "no license state is written"
    );

    let output = sandbox.run(["index"]);
    assert_eq!(output.status.code(), Some(2));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("error: no repository roots"), "{stderr}");
    assert!(output.stdout.is_empty(), "human errors belong on stderr");
}

#[test]
fn search_before_index_returns_no_results_and_does_not_start_trial() {
    let sandbox = Sandbox::new();
    let (code, value) = sandbox.run_json([
        "search",
        "rate limiting",
        "--language",
        "rust",
        "--repo",
        "api",
        "--kind",
        "function",
        "--limit",
        "5",
        "--json",
    ]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    assert_eq!(value["data"]["query"].as_str(), Some("rate limiting"));
    assert_eq!(value["data"]["limit"].as_u64(), Some(5));
    assert_eq!(value["data"]["results"].as_array().map(Vec::len), Some(0));
    assert!(sandbox.data_dir.join("aether.db").is_file());
    assert!(!sandbox.trial_token().exists());

    let output = sandbox.run(["search", "anything"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("No results for"), "{stdout}");
    assert!(!sandbox.trial_token().exists());
}

#[test]
fn trial_status_is_read_only_and_clear() {
    let sandbox = Sandbox::new();
    let (code, value) = sandbox.run_json(["trial", "status", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    assert_eq!(
        value["data"]["trial"]["state"].as_str(),
        Some("not_started")
    );
    assert_eq!(
        value["data"]["trial"]["commercial_features_available"].as_bool(),
        Some(true)
    );
    let license_dir = PathBuf::from(value["data"]["license_dir"].as_str().expect("license dir"));
    assert_eq!(license_dir, sandbox.data_dir.join("license"));
    assert!(!license_dir.exists(), "inspection must not create state");

    let output = sandbox.run(["trial", "status"]);
    assert_eq!(output.status.code(), Some(0));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Trial"), "{stdout}");
    assert!(stdout.contains("not started"), "{stdout}");
    assert!(
        stdout.contains("90-day trial starts when the first index completes"),
        "{stdout}"
    );
    assert!(
        stdout.contains("No files were changed by this command"),
        "{stdout}"
    );
    assert!(!license_dir.exists());
}

#[test]
fn config_dir_flag_overrides_the_environment() {
    let sandbox = Sandbox::new();
    let custom = sandbox.temp.path().join("custom-config");
    let custom_text = custom.to_str().expect("utf8 path");
    let (code, value) = sandbox.run_json(["--config-dir", custom_text, "config", "init", "--json"]);
    assert_eq!(code, 0, "{value}");
    assert_success(&value);
    assert_eq!(
        value["data"]["config_path"].as_str(),
        Some(custom.join("config.toml").to_str().expect("utf8 path"))
    );
    assert!(custom.join("config.toml").is_file());
    assert!(
        !sandbox.global_config().exists(),
        "the environment-selected config directory was not used"
    );
}
