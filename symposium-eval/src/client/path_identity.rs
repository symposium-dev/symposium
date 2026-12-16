//! Trusted path identities prepared before a client can change the trial.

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
        let mut aliases = vec![primary.clone()];
        if let Ok(resolved_root) = root.canonicalize() {
            let alias = paths::lexical(&resolved_root.join(relative))
                .expect("a resolved root joined with a relative path is absolute");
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
