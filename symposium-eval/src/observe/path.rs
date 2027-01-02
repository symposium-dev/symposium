//! Stable identities for paths named by retained evidence.
//!
//! A retained artifact describes the filesystem as it was during a session. The
//! evaluator therefore resolves trusted paths before launch and compares later
//! reports by name alone. It never asks the post-session filesystem to reinterpret
//! a path from historical evidence.

use std::fs;
use std::path::{Component, Path, PathBuf};

/// One trusted path, under every stable name it had before launch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct PathIdentity {
    primary: PathBuf,
    aliases: Vec<PathBuf>,
}

impl PathIdentity {
    /// Captures an existing absolute `path` before the agent starts.
    pub(crate) fn before_launch(path: &Path) -> Self {
        let primary = lexical(path).expect("a trusted trial path is absolute");
        Self {
            aliases: path_names(&primary),
            primary,
        }
    }

    /// Captures `path` below `root` before the agent starts. `path` itself need not
    /// exist yet; only the runner-owned root is resolved through the filesystem.
    pub(crate) fn under(root: &Path, path: PathBuf) -> Self {
        let root = lexical(root).expect("a trusted trial root is absolute");
        let primary = lexical(&path).expect("a trusted trial path is absolute");
        let relative = primary
            .strip_prefix(&root)
            .expect("a trusted trial path is inside its root");
        let mut aliases = Vec::new();
        for root in path_names(&root) {
            let alias = lexical(&root.join(relative))
                .expect("an absolute root joined with a relative path is absolute");
            push_unique(&mut aliases, alias);
        }
        Self { primary, aliases }
    }

    #[cfg(test)]
    pub(crate) fn primary(&self) -> &Path {
        &self.primary
    }

    /// Whether `reported` names this path without consulting the current filesystem.
    pub(crate) fn matches(&self, reported: &Path) -> bool {
        lexical(reported).is_some_and(|reported| self.aliases.contains(&reported))
    }
}

/// The stable names `path` has before launch.
///
/// A link target is kept as written as well as fully resolved. On macOS, for example,
/// that preserves `/var/.../real` beside canonical `/private/var/.../real`; keeping
/// only the literal link and the canonical target would miss the former.
fn path_names(path: &Path) -> Vec<PathBuf> {
    let mut names = vec![path.to_owned()];
    if let Ok(target) = fs::read_link(path) {
        let target = if target.is_absolute() {
            target
        } else {
            path.parent()
                .expect("an absolute non-root link has a parent")
                .join(target)
        };
        let target = lexical(&target).expect("a link below an absolute root is absolute");
        push_unique(&mut names, target);
    }
    if let Ok(resolved) = path.canonicalize() {
        push_unique(&mut names, resolved);
    }
    names
}

fn push_unique(paths: &mut Vec<PathBuf>, path: PathBuf) {
    if !paths.contains(&path) {
        paths.push(path);
    }
}

/// `reported`, joined onto `cwd` if relative, with `.` and `..` resolved by name.
/// `None` unless the result has a root, which `..` cannot climb past, so a leading
/// `..` is never dropped.
pub(crate) fn lexical_absolute(cwd: &Path, reported: &Path) -> Option<PathBuf> {
    lexical(&cwd.join(reported))
}

/// `path` with `.` and `..` resolved by name; `None` unless it has a root.
pub(crate) fn lexical(path: &Path) -> Option<PathBuf> {
    if !path.has_root() {
        return None;
    }
    let mut normal = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            // At the root, `..` stays there, as the OS resolves it.
            Component::ParentDir => {
                normal.pop();
            }
            other => normal.push(other),
        }
    }
    Some(normal)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// An absolute path on this platform.
    fn root(path: &str) -> PathBuf {
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        Path::new(root).join(path)
    }

    #[test]
    fn a_relative_path_resolves_against_the_cwd_by_name() {
        let cwd = root("trial/project/src");

        assert_eq!(
            lexical_absolute(&cwd, Path::new("../notes/./a.txt")),
            Some(root("trial/project/notes/a.txt"))
        );
    }

    #[test]
    fn an_absolute_path_ignores_the_cwd() {
        let cwd = root("trial/project");

        assert_eq!(
            lexical_absolute(&cwd, &root("trial/evidence/../evidence/x")),
            Some(root("trial/evidence/x"))
        );
    }

    #[test]
    fn a_path_without_a_root_resolves_to_nothing() {
        assert_eq!(
            lexical_absolute(Path::new("trial"), Path::new("../x")),
            None
        );
        assert_eq!(lexical(Path::new("../x")), None);
    }

    #[test]
    fn dot_dot_at_the_root_stays_there() {
        assert_eq!(lexical(&root("../x")), Some(root("x")));
    }

    #[test]
    fn a_path_matches_its_literal_name() {
        let root = tempfile::TempDir::new().unwrap();
        let identity = PathIdentity::before_launch(root.path());

        assert_eq!(identity.primary(), root.path());
        assert!(identity.matches(root.path()));
    }

    #[test]
    fn a_future_file_matches_its_literal_root() {
        let root = tempfile::TempDir::new().unwrap();
        let file = root.path().join("future/SKILL.md");

        let identity = PathIdentity::under(root.path(), file.clone());

        assert_eq!(identity.primary(), file);
        assert!(identity.matches(identity.primary()));
    }

    #[test]
    #[should_panic(expected = "a trusted trial path is inside its root")]
    fn a_file_outside_the_trusted_root_is_a_wiring_error() {
        let root = tempfile::TempDir::new().unwrap();
        let outside = root.path().parent().unwrap().join("elsewhere/SKILL.md");

        PathIdentity::under(root.path(), outside);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_matches_an_alias_the_root_had_before_launch() {
        let dir = tempfile::TempDir::new().unwrap();
        let real = dir.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let linked = dir.path().join("linked");
        std::os::unix::fs::symlink(&real, &linked).unwrap();
        let literal = linked.join("future/SKILL.md");
        let resolved = real.join("future/SKILL.md");

        let identity = PathIdentity::under(&linked, literal);

        assert!(identity.matches(&resolved));
    }

    #[cfg(unix)]
    #[test]
    fn a_file_matches_a_link_target_under_an_aliased_parent() {
        let dir = tempfile::TempDir::new().unwrap();
        let real_parent = dir.path().join("real-parent");
        std::fs::create_dir(&real_parent).unwrap();
        let linked_parent = dir.path().join("linked-parent");
        std::os::unix::fs::symlink(&real_parent, &linked_parent).unwrap();
        let real = linked_parent.join("real");
        std::fs::create_dir(&real).unwrap();
        let linked = linked_parent.join("linked");
        std::os::unix::fs::symlink("real", &linked).unwrap();
        let literal = linked.join("future/SKILL.md");
        let resolved = real.join("future/SKILL.md");

        let identity = PathIdentity::under(&linked, literal);

        assert!(identity.matches(&resolved));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_added_after_launch_does_not_add_an_alias() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let expected = root.join("skills/wanted/SKILL.md");
        let identity = PathIdentity::under(&root, expected.clone());
        let decoy = root.join("decoy");
        std::os::unix::fs::symlink(root.join("skills"), &decoy).unwrap();

        assert!(!identity.matches(&decoy.join("wanted/SKILL.md")));
        assert!(identity.matches(&expected));
    }
}
