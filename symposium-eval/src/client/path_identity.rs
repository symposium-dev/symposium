//! Trusted path identities prepared before a client can change the trial.

use std::fs;
use std::path::{Path, PathBuf};

use super::paths;

/// One expected file under a runner-owned root, under every stable name that root had
/// before launch.
///
/// Only the root is resolved through the filesystem. The file itself may not exist until
/// a hook creates it, and resolving it after the session would let agent-controlled links
/// rewrite an earlier transcript path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct FileIdentity {
    primary: PathBuf,
    aliases: Vec<PathBuf>,
}

impl FileIdentity {
    /// Captures `file` before the agent starts. `file` must be below `root`.
    pub(super) fn before_launch(root: &Path, file: PathBuf) -> Self {
        let root = paths::lexical(root).expect("a trial root is absolute");
        let primary = paths::lexical(&file).expect("a delivered skill path is absolute");
        let relative = primary
            .strip_prefix(&root)
            .expect("a delivered skill path is inside the trial root");
        let mut aliases = Vec::new();
        for root in root_names(&root) {
            let alias = paths::lexical(&root.join(relative))
                .expect("an absolute root joined with a relative path is absolute");
            if !aliases.contains(&alias) {
                aliases.push(alias);
            }
        }
        Self { primary, aliases }
    }

    #[cfg(test)]
    pub(super) fn primary(&self) -> &Path {
        &self.primary
    }

    /// Whether `reported` names this file without consulting the current filesystem.
    pub(super) fn matches(&self, reported: &Path) -> bool {
        paths::lexical(reported).is_some_and(|reported| self.aliases.contains(&reported))
    }
}

/// The stable names `root` has before launch.
///
/// A link target is kept as written as well as fully resolved. On macOS, for example,
/// that preserves `/var/.../real` beside canonical `/private/var/.../real`; keeping only
/// the literal link and the canonical target would miss the former.
fn root_names(root: &Path) -> Vec<PathBuf> {
    let mut names = vec![root.to_owned()];
    if let Ok(target) = fs::read_link(root) {
        let target = if target.is_absolute() {
            target
        } else {
            root.parent()
                .expect("an absolute non-root link has a parent")
                .join(target)
        };
        let target = paths::lexical(&target).expect("a link below an absolute root is absolute");
        if !names.contains(&target) {
            names.push(target);
        }
    }
    if let Ok(resolved) = root.canonicalize()
        && !names.contains(&resolved)
    {
        names.push(resolved);
    }
    names
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_matches_its_literal_root() {
        let root = tempfile::TempDir::new().unwrap();
        let file = root.path().join("future/SKILL.md");

        let identity = FileIdentity::before_launch(root.path(), file.clone());

        assert_eq!(identity.primary(), file);
        assert!(identity.matches(&file));
    }

    #[test]
    #[should_panic(expected = "a delivered skill path is inside the trial root")]
    fn a_file_outside_the_trusted_root_is_a_wiring_error() {
        let root = tempfile::TempDir::new().unwrap();
        let outside = root.path().parent().unwrap().join("elsewhere/SKILL.md");

        FileIdentity::before_launch(root.path(), outside);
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

        let identity = FileIdentity::before_launch(&linked, literal);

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

        let identity = FileIdentity::before_launch(&linked, literal);

        assert!(identity.matches(&resolved));
    }

    #[cfg(unix)]
    #[test]
    fn a_link_added_after_launch_does_not_add_an_alias() {
        let dir = tempfile::TempDir::new().unwrap();
        let root = dir.path().join("project");
        std::fs::create_dir(&root).unwrap();
        let expected = root.join("skills/wanted/SKILL.md");
        let identity = FileIdentity::before_launch(&root, expected.clone());
        let decoy = root.join("decoy");
        std::os::unix::fs::symlink(root.join("skills"), &decoy).unwrap();

        assert!(!identity.matches(&decoy.join("wanted/SKILL.md")));
        assert!(identity.matches(&expected));
    }
}
