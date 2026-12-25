//! Filesystem conventions.
//!
//! Aether uses one predictable layout on every operating system so that
//! documentation and support stay simple:
//!
//! * configuration: `~/.config/aether/` (override: `AETHER_CONFIG_DIR`)
//! * data: `~/.local/share/aether/` (override: `AETHER_DATA_DIR`)
//!
//! Project-local overrides live in `.aether/config.toml`. Discovery searches
//! from the current directory upward and uses the nearest file.

use std::env;
use std::ffi::OsString;
use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::path::{Component, Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

/// Environment variable that overrides the configuration directory.
pub const ENV_CONFIG_DIR: &str = "AETHER_CONFIG_DIR";
/// Environment variable that overrides the data directory.
pub const ENV_DATA_DIR: &str = "AETHER_DATA_DIR";

/// Resolved locations used by all Aether commands.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigPaths {
    /// Working directory from which project configuration is discovered.
    pub cwd: PathBuf,
    /// User home directory, or the working directory when no home is known.
    pub home_dir: PathBuf,
    /// Directory that holds the global configuration file.
    pub config_dir: PathBuf,
    /// Directory that holds the database and local license state.
    pub data_dir: PathBuf,
    /// Global configuration file. It may not exist yet.
    pub global_config: PathBuf,
    /// Nearest project-local configuration file, when one exists.
    pub project_config: Option<PathBuf>,
}

impl ConfigPaths {
    /// Discover paths from the process environment and the given working directory.
    pub fn discover(cwd: impl AsRef<Path>) -> Self {
        Self::discover_with(cwd, |key| env::var_os(key))
    }

    /// Discover paths with an injected environment lookup.
    ///
    /// Injection keeps tests deterministic and avoids mutating process-global
    /// environment variables.
    pub fn discover_with<F>(cwd: impl AsRef<Path>, env: F) -> Self
    where
        F: Fn(&str) -> Option<OsString>,
    {
        let cwd = make_absolute(
            cwd.as_ref(),
            &env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        );
        let home_dir = home_from_env(&env).unwrap_or_else(|| cwd.clone());

        let config_dir = resolve_dir_override(env(ENV_CONFIG_DIR), &cwd)
            .unwrap_or_else(|| home_dir.join(".config").join("aether"));
        let data_dir = resolve_dir_override(env(ENV_DATA_DIR), &cwd)
            .unwrap_or_else(|| home_dir.join(".local").join("share").join("aether"));

        let global_config = config_dir.join("config.toml");
        let project_config = find_project_config(&cwd);

        Self {
            cwd,
            home_dir,
            config_dir,
            data_dir,
            global_config,
            project_config,
        }
    }

    /// Default database location when configuration does not override it.
    pub fn default_database(&self) -> PathBuf {
        self.data_dir.join("aether.db")
    }
}

fn non_empty(value: Option<OsString>) -> Option<OsString> {
    value.filter(|item| !item.is_empty())
}

fn home_from_env<F>(env: &F) -> Option<PathBuf>
where
    F: Fn(&str) -> Option<OsString>,
{
    if let Some(home) = non_empty(env("HOME")) {
        return Some(PathBuf::from(home));
    }
    if let Some(profile) = non_empty(env("USERPROFILE")) {
        return Some(PathBuf::from(profile));
    }
    let drive = non_empty(env("HOMEDRIVE"))?;
    let path = non_empty(env("HOMEPATH"))?;
    let mut combined = drive;
    combined.push(path);
    Some(PathBuf::from(combined))
}

fn resolve_dir_override(value: Option<OsString>, cwd: &Path) -> Option<PathBuf> {
    let value = non_empty(value)?;
    let path = PathBuf::from(value);
    Some(normalize_lexical(&make_absolute(&path, cwd)))
}

fn find_project_config(cwd: &Path) -> Option<PathBuf> {
    let mut current = Some(cwd);
    while let Some(dir) = current {
        let candidate = dir.join(".aether").join("config.toml");
        if candidate.is_file() {
            return Some(candidate);
        }
        current = dir.parent();
    }
    None
}

/// Expand a leading `~` or `~/` against the user's home directory.
///
/// `~other-user` is rejected because Aether does not resolve other users'
/// home directories. The returned error is a short reason suitable for a
/// configuration error message.
pub fn expand_tilde(path: &Path, home: &Path) -> Result<PathBuf, String> {
    let Some(text) = path.to_str() else {
        // Non-UTF-8 paths cannot begin with the ASCII tilde in a portable way.
        return Ok(path.to_path_buf());
    };

    if text == "~" {
        return Ok(home.to_path_buf());
    }
    if let Some(rest) = text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
        return Ok(home.join(rest));
    }
    if text.starts_with('~') {
        return Err(
            "`~user` expansion is not supported; use an absolute path or `~/...`".to_owned(),
        );
    }
    Ok(path.to_path_buf())
}

/// Join a relative path to `base`; absolute paths pass through unchanged.
pub fn make_absolute(path: &Path, base: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}

/// Remove `.` components and collapse `..` lexically without touching the filesystem.
///
/// This is used only for display and duplicate checks. Real path identity is
/// established with `canonicalize` after a path has been validated to exist.
pub fn normalize_lexical(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if matches!(
                    normalized.components().next_back(),
                    Some(Component::Normal(_))
                ) {
                    normalized.pop();
                } else if !normalized.has_root() {
                    normalized.push("..");
                }
            }
            other => normalized.push(other.as_os_str()),
        }
    }
    normalized
}

/// Write bytes to a file atomically.
///
/// The bytes are written to a unique sibling file, flushed with `sync_all`, and
/// then renamed over the destination. A crash leaves either the old file or the
/// complete new file, never a partial write. Parent directories are created.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().filter(|dir| !dir.as_os_str().is_empty());
    if let Some(dir) = parent {
        fs::create_dir_all(dir)?;
    }
    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "path has no file name"))?;
    let unique = format!(
        "{}.tmp-{}-{}",
        file_name.to_string_lossy(),
        std::process::id(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|value| value.as_nanos())
            .unwrap_or(0)
    );
    let temp_path = parent.unwrap_or_else(|| Path::new(".")).join(unique);

    let result = (|| {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp_path, path)?;
        sync_parent_dir(parent);
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

#[cfg(unix)]
fn sync_parent_dir(parent: Option<&Path>) {
    let Some(parent) = parent else {
        return;
    };
    if let Ok(dir) = fs::File::open(parent) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent_dir(_parent: Option<&Path>) {
    // Windows does not expose a portable directory fsync. The file itself is
    // flushed before rename, which is the strongest guarantee std offers here.
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env_map(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), (*value).to_owned()))
            .collect();
        move |key| {
            pairs
                .iter()
                .find(|(name, _)| name == key)
                .map(|(_, value)| OsString::from(value))
        }
    }

    #[test]
    fn uses_documented_default_directories() {
        let paths =
            ConfigPaths::discover_with("C:/work/project", env_map(&[("HOME", "/home/ada")]));
        let home = PathBuf::from("/home/ada");
        // On Windows, "C:/work/project" is absolute; on Unix it is relative to cwd.
        let expected_cwd = make_absolute(
            Path::new("C:/work/project"),
            &env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
        );
        assert_eq!(paths.cwd, expected_cwd);
        assert_eq!(paths.home_dir, home);
        assert_eq!(paths.config_dir, home.join(".config").join("aether"));
        assert_eq!(
            paths.data_dir,
            home.join(".local").join("share").join("aether")
        );
        assert_eq!(paths.global_config, paths.config_dir.join("config.toml"));
        assert_eq!(paths.default_database(), paths.data_dir.join("aether.db"));
    }

    #[test]
    fn environment_overrides_directories() {
        let paths = ConfigPaths::discover_with(
            ".",
            env_map(&[
                ("HOME", "/home/ada"),
                (ENV_CONFIG_DIR, "cfg"),
                (ENV_DATA_DIR, "/var/tmp/aether-data"),
            ]),
        );
        assert!(paths.config_dir.is_absolute());
        assert!(paths.config_dir.ends_with("cfg"));
        assert_eq!(
            paths.data_dir,
            make_absolute(Path::new("/var/tmp/aether-data"), &paths.cwd)
        );
    }

    #[test]
    fn project_config_is_found_in_ancestors() {
        let temp = tempfile::tempdir().expect("temp dir");
        let root = temp.path();
        let nested = root.join("services").join("api");
        fs::create_dir_all(nested.join(".aether")).expect("create nested project");
        fs::create_dir_all(root.join(".aether")).expect("create root project");
        fs::write(
            nested.join(".aether").join("config.toml"),
            "schema_version = 1\n",
        )
        .expect("write nearest config");
        fs::write(
            root.join(".aether").join("config.toml"),
            "schema_version = 1\n",
        )
        .expect("write outer config");

        let paths = ConfigPaths::discover_with(&nested, env_map(&[("HOME", "/home/ada")]));
        assert_eq!(
            paths.project_config,
            Some(nested.join(".aether").join("config.toml"))
        );
    }

    #[test]
    fn tilde_expansion_handles_supported_forms() {
        let home = Path::new("/home/ada");
        assert_eq!(expand_tilde(Path::new("~"), home).unwrap(), home);
        assert_eq!(
            expand_tilde(Path::new("~/src"), home).unwrap(),
            home.join("src")
        );
        assert!(expand_tilde(Path::new("~other/src"), home).is_err());
        assert_eq!(
            expand_tilde(Path::new("/opt/src"), home).unwrap(),
            PathBuf::from("/opt/src")
        );
    }

    #[test]
    fn lexical_normalization_collapses_dots() {
        assert_eq!(
            normalize_lexical(Path::new("/a/./b/../c")),
            PathBuf::from("/a/c")
        );
        assert_eq!(normalize_lexical(Path::new("/../a")), PathBuf::from("/a"));
        assert_eq!(
            normalize_lexical(Path::new("../a/../b")),
            PathBuf::from("../b")
        );
    }

    #[test]
    fn atomic_write_replaces_existing_file() {
        let temp = tempfile::tempdir().expect("temp dir");
        let target = temp.path().join("nested").join("file.txt");
        write_atomic(&target, b"first").expect("first write");
        write_atomic(&target, b"second").expect("second write");
        assert_eq!(fs::read(&target).expect("read"), b"second");
        let leftovers = fs::read_dir(target.parent().expect("parent"))
            .expect("read dir")
            .filter_map(Result::ok)
            .filter(|entry| entry.file_name().to_string_lossy().contains(".tmp-"))
            .count();
        assert_eq!(leftovers, 0);
    }
}
