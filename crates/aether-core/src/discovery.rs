//! Repository discovery under configured roots.
//!
//! A root that is a Git repository is indexed directly. Otherwise the root is
//! scanned (without following nested repositories) for Git repositories at any
//! depth. A plain folder is indexed only when `index.include_non_git` is true
//! and no Git repository was found under that root.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde::Serialize;
use sha2::{Digest, Sha256};

/// How a repository root was classified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum RepositoryKind {
    /// A directory with a `.git` file or directory.
    Git,
    /// A plain folder indexed because `index.include_non_git` is enabled.
    Folder,
}

impl RepositoryKind {
    /// Database representation.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Git => "git",
            Self::Folder => "folder",
        }
    }
}

/// A repository found under the configured roots.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveredRepository {
    /// Stable repository ID derived from the canonical root path.
    pub id: String,
    /// Display name: the root directory name.
    pub name: String,
    /// Canonical root directory.
    pub root: PathBuf,
    /// Git repository or plain folder.
    pub kind: RepositoryKind,
}

/// Discover repositories under `roots`.
///
/// Returns repositories sorted by canonical path plus non-fatal warnings for
/// unreadable directories or roots with no Git repositories. Duplicate roots
/// reached through symlinks or overlapping configured roots are indexed once.
pub fn discover_repositories(
    roots: &[PathBuf],
    include_non_git: bool,
    follow_symlinks: bool,
) -> (Vec<DiscoveredRepository>, Vec<String>) {
    let mut warnings = Vec::new();
    let mut repo_paths: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<PathBuf> = HashSet::new();

    for root in roots {
        let canonical_root = match fs::canonicalize(root) {
            Ok(path) => path,
            Err(error) => {
                warnings.push(format!(
                    "repository root `{}` could not be resolved: {error}",
                    root.display()
                ));
                continue;
            }
        };

        let mut found = Vec::new();
        scan_for_git_repositories(&canonical_root, follow_symlinks, &mut found, &mut warnings);
        if found.is_empty() {
            if include_non_git {
                if seen.insert(canonical_root.clone()) {
                    repo_paths.push(canonical_root);
                }
            } else {
                warnings.push(format!(
                    "no Git repositories found under `{}`; add a repository below it or set index.include_non_git = true to index the folder itself",
                    root.display()
                ));
            }
        } else {
            for path in found {
                if seen.insert(path.clone()) {
                    repo_paths.push(path);
                }
            }
        }
    }

    repo_paths.sort();
    let repositories = repo_paths
        .into_iter()
        .map(|root| {
            let kind = if is_git_repository(&root) {
                RepositoryKind::Git
            } else {
                RepositoryKind::Folder
            };
            let name = root
                .file_name()
                .and_then(|value| value.to_str())
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .unwrap_or_else(|| root.to_string_lossy().into_owned());
            DiscoveredRepository {
                id: repository_id(&root),
                name,
                root,
                kind,
            }
        })
        .collect();
    (repositories, warnings)
}

/// Whether `directory` contains a `.git` directory or gitfile.
pub fn is_git_repository(directory: &Path) -> bool {
    directory.join(".git").exists()
}

fn repository_id(root: &Path) -> String {
    let mut hasher = Sha256::new();
    hasher.update(root.to_string_lossy().as_bytes());
    let digest = hex::encode(hasher.finalize());
    format!("repo_{}", &digest[..24])
}

fn scan_for_git_repositories(
    root: &Path,
    follow_symlinks: bool,
    found: &mut Vec<PathBuf>,
    warnings: &mut Vec<String>,
) {
    let mut visited: HashSet<PathBuf> = HashSet::new();
    let mut stack = vec![root.to_path_buf()];

    while let Some(directory) = stack.pop() {
        let canonical = match fs::canonicalize(&directory) {
            Ok(path) => path,
            Err(error) => {
                warnings.push(format!(
                    "could not resolve `{}` while scanning for repositories: {error}",
                    directory.display()
                ));
                continue;
            }
        };
        if !visited.insert(canonical.clone()) {
            continue;
        }
        if is_git_repository(&canonical) {
            found.push(canonical);
            continue;
        }

        let entries = match fs::read_dir(&canonical) {
            Ok(entries) => entries,
            Err(error) => {
                warnings.push(format!(
                    "could not read `{}` while scanning for repositories: {error}",
                    canonical.display()
                ));
                continue;
            }
        };

        let mut children: Vec<PathBuf> = Vec::new();
        for entry in entries {
            match entry {
                Ok(entry) => {
                    if entry.file_name() == ".git" {
                        continue;
                    }
                    let path = entry.path();
                    let file_type = match entry.file_type() {
                        Ok(file_type) => file_type,
                        Err(error) => {
                            warnings.push(format!(
                                "could not inspect `{}` while scanning: {error}",
                                path.display()
                            ));
                            continue;
                        }
                    };
                    if file_type.is_dir() {
                        children.push(path);
                    } else if file_type.is_symlink() && follow_symlinks {
                        match fs::metadata(&path) {
                            Ok(metadata) if metadata.is_dir() => children.push(path),
                            Ok(_) => {}
                            Err(error) => warnings.push(format!(
                                "could not follow symlink `{}` while scanning: {error}",
                                path.display()
                            )),
                        }
                    }
                }
                Err(error) => warnings.push(format!(
                    "could not read an entry in `{}` while scanning: {error}",
                    canonical.display()
                )),
            }
        }

        children.sort();
        for child in children.into_iter().rev() {
            stack.push(child);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_git_repo(path: &Path) {
        fs::create_dir_all(path.join(".git")).expect("create .git");
    }

    #[test]
    fn discovers_nested_git_repositories_and_skips_repository_internals() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path();
        let first = root.join("alpha");
        let second = root.join("services").join("beta");
        make_git_repo(&first);
        make_git_repo(&second);
        fs::create_dir_all(second.join("src")).expect("src dir");
        fs::write(second.join("src").join("lib.rs"), "fn x() {}\n").expect("file");

        let (repositories, warnings) = discover_repositories(&[root.to_path_buf()], false, false);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(repositories.len(), 2);
        let roots: Vec<PathBuf> = repositories.iter().map(|repo| repo.root.clone()).collect();
        assert!(roots.contains(&fs::canonicalize(&first).expect("canonical first")));
        assert!(roots.contains(&fs::canonicalize(&second).expect("canonical second")));
        assert!(
            repositories
                .iter()
                .all(|repo| repo.kind == RepositoryKind::Git)
        );
        assert!(repositories[0].id.starts_with("repo_"));
        assert_eq!(repositories[0].id.len(), "repo_".len() + 24);
    }

    #[test]
    fn plain_folder_is_indexed_only_with_include_non_git() {
        let temp = tempfile::tempdir().expect("temp");
        let root = temp.path().join("plain");
        fs::create_dir_all(&root).expect("plain dir");

        let (repositories, warnings) =
            discover_repositories(std::slice::from_ref(&root), false, false);
        assert!(repositories.is_empty());
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains("no Git repositories"))
        );

        let (repositories, warnings) =
            discover_repositories(std::slice::from_ref(&root), true, false);
        assert!(warnings.is_empty(), "{warnings:?}");
        assert_eq!(repositories.len(), 1);
        assert_eq!(repositories[0].kind, RepositoryKind::Folder);
        assert_eq!(repositories[0].name, "plain");
        assert_eq!(
            repositories[0].root,
            fs::canonicalize(&root).expect("canonical")
        );
    }

    #[test]
    fn duplicate_roots_are_reported_once() {
        let temp = tempfile::tempdir().expect("temp");
        make_git_repo(temp.path());
        let (repositories, _) = discover_repositories(
            &[temp.path().to_path_buf(), temp.path().to_path_buf()],
            false,
            false,
        );
        assert_eq!(repositories.len(), 1);
    }
}
