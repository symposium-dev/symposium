//! Which skill copies are wholly Symposium's, so grading leaves them out of the agent's
//! edits.
//!
//! This is stricter than [`installed`](super::installed), which establishes that a
//! real marked directory has the expected materialized content but ignores the bytes
//! of Symposium's managed files. Here a copy is Symposium's only when its literal tree
//! is exactly what sync writes from the source: real files and directories only, the
//! source's entries and no others, an empty `.symposium`, and a `.gitignore` holding
//! `*`. All checks share one bounded work budget. Anything unreadable, over-budget, or
//! otherwise unproven stays the agent's to account for.

use std::fs;
use std::path::{Component, Path};

use crate::observe::install::{
    GIT_CACHE_META, GITIGNORE, GITIGNORE_CONTENTS, InstalledNamespace, MARKER, same_bytes,
};
use crate::task::{SkillName, SkillSource};
use crate::tree::{self, EntryKind, TreeEntry};

mod bundles;

/// Total post-session work strict ownership may spend across loose copies and native
/// bundles. Exhaustion is conservative: an unverified copy remains an agent edit.
const MAX_OWNERSHIP_ENTRIES: usize = 16 * 1024;
const MAX_OWNERSHIP_BYTES: u64 = 256 * 1024 * 1024;

/// Discovers copies independently of assertions, comparing every candidate against
/// the task's trusted providers. Returns `/`-joined paths relative to `project`.
pub(crate) fn symposium_copies(
    project: &Path,
    namespace: &InstalledNamespace,
    sources: &[SkillSource],
) -> Vec<String> {
    let mut budget = OwnershipBudget::new();
    symposium_copies_with_budget(project, namespace, sources, &mut budget)
}

fn symposium_copies_with_budget(
    project: &Path,
    namespace: &InstalledNamespace,
    sources: &[SkillSource],
    budget: &mut OwnershipBudget,
) -> Vec<String> {
    let mut owned = Vec::new();
    for source in sources {
        let Ok(name) = SkillName::new(&source.name) else {
            continue;
        };
        for copy in namespace.loose_candidate_paths(&name) {
            if exact_copy(&copy, &source.dir, budget)
                && let Some(relative) = relative(project, &copy)
            {
                owned.push(relative);
            }
        }
    }
    let source_of = |skill: &SkillName| {
        sources
            .iter()
            .find(|source| source.name == skill.as_str())
            .and_then(|source| {
                source
                    .bundle
                    .clone()
                    .map(|bundle| (source.dir.clone(), bundle))
            })
    };
    owned.extend(bundles::symposium_bundles(project, &source_of, budget));
    owned.sort();
    owned.dedup();
    owned
}

/// Whether `copy` is exactly what sync writes from `source`. One that cannot be read
/// within the shared budget is not shown to be.
fn exact_copy(copy: &Path, source: &Path, budget: &mut OwnershipBudget) -> bool {
    if !fs::symlink_metadata(copy).is_ok_and(|metadata| metadata.is_dir()) {
        return false;
    }
    let (Some(copied), Some(expected)) = (budget.walk(copy), budget.walk_source(source)) else {
        return false;
    };
    if copied
        .iter()
        .any(|entry| !matches!(entry.kind, EntryKind::File | EntryKind::Dir))
    {
        return false;
    }
    // Sync writes its own marker and `.gitignore` over any the source has.
    let unmanaged = |entry: &&TreeEntry| entry.path != MARKER && entry.path != GITIGNORE;
    let content: Vec<_> = copied.iter().filter(unmanaged).collect();
    let expected: Vec<_> = expected.iter().filter(unmanaged).collect();
    if content != expected || !managed_files(copy) {
        return false;
    }
    for entry in expected
        .iter()
        .filter(|entry| entry.kind == EntryKind::File)
    {
        if !budget.same_file(&copy.join(&entry.path), &source.join(&entry.path)) {
            return false;
        }
    }
    true
}

/// Whether `copy` holds the marker and `.gitignore` exactly as sync writes them.
fn managed_files(copy: &Path) -> bool {
    let Ok(marker) = fs::symlink_metadata(copy.join(MARKER)) else {
        return false;
    };
    let gitignore = copy.join(GITIGNORE);
    let Ok(ignore) = fs::symlink_metadata(&gitignore) else {
        return false;
    };
    // The size is checked first, since the agent chose the file's size.
    marker.is_file()
        && marker.len() == 0
        && ignore.is_file()
        && ignore.len() == GITIGNORE_CONTENTS.len() as u64
        && fs::read(gitignore).is_ok_and(|contents| contents == GITIGNORE_CONTENTS)
}

pub(super) struct OwnershipBudget {
    entries: usize,
    bytes: u64,
}

impl OwnershipBudget {
    fn new() -> Self {
        Self {
            entries: MAX_OWNERSHIP_ENTRIES,
            bytes: MAX_OWNERSHIP_BYTES,
        }
    }

    #[cfg(test)]
    fn with_limits(entries: usize, bytes: u64) -> Self {
        Self { entries, bytes }
    }

    pub(super) fn walk(&mut self, root: &Path) -> Option<Vec<TreeEntry>> {
        tree::walk_bounded(root, &mut self.entries).ok()
    }

    pub(super) fn walk_source(&mut self, root: &Path) -> Option<Vec<TreeEntry>> {
        let cache_meta = root.join(GIT_CACHE_META);
        tree::walk_bounded_where(root, &mut self.entries, |path| path != cache_meta).ok()
    }

    pub(super) fn directory_entries(&mut self, root: &Path) -> Option<Vec<fs::DirEntry>> {
        let mut entries = fs::read_dir(root)
            .ok()?
            .take(self.entries.saturating_add(1))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        if entries.len() > self.entries {
            self.entries = 0;
            return None;
        }
        self.entries -= entries.len();
        entries.sort_by_key(fs::DirEntry::file_name);
        Some(entries)
    }

    pub(super) fn same_file(&mut self, copy: &Path, source: &Path) -> bool {
        let Ok(len) = fs::symlink_metadata(source).map(|metadata| metadata.len()) else {
            return false;
        };
        if !fs::symlink_metadata(copy).is_ok_and(|metadata| metadata.len() == len)
            || self.bytes < len
        {
            return false;
        }
        self.bytes -= len;
        same_bytes(copy, source, len).unwrap_or(false)
    }
}

/// `path` relative to `project`, `/`-joined, when it is plainly inside it.
fn relative(project: &Path, path: &Path) -> Option<String> {
    let parts = path
        .strip_prefix(project)
        .ok()?
        .components()
        .map(|component| match component {
            Component::Normal(part) => part.to_str(),
            _ => None,
        })
        .collect::<Option<Vec<_>>>()?;
    (!parts.is_empty()).then(|| parts.join("/"))
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::grade::copy_exact;
    use tempfile::TempDir;

    use super::*;
    use crate::evals::Evals;
    use crate::expect::test_support::NativeBundle;
    use crate::task::{BundleIdentity, Task, TaskName};

    /// A skill source, and a project whose skill directory holds sync's copy of it.
    struct Installed {
        _dir: TempDir,
        source: PathBuf,
        project: PathBuf,
        copy: PathBuf,
        bundle: Option<BundleIdentity>,
    }

    impl Installed {
        fn new() -> Self {
            let dir = TempDir::new().unwrap();
            let source = dir.path().join("source");
            fs::create_dir_all(source.join("notes")).unwrap();
            fs::write(source.join("SKILL.md"), "---\nname: first-skill\n---\n").unwrap();
            fs::write(source.join("notes/more.md"), "more").unwrap();
            let project = dir.path().join("project");
            let copy = project.join(".claude/skills/first-skill");
            fs::create_dir_all(copy.join("notes")).unwrap();
            fs::copy(source.join("SKILL.md"), copy.join("SKILL.md")).unwrap();
            fs::copy(source.join("notes/more.md"), copy.join("notes/more.md")).unwrap();
            fs::write(copy.join(MARKER), "").unwrap();
            fs::write(copy.join(GITIGNORE), GITIGNORE_CONTENTS).unwrap();
            Self {
                _dir: dir,
                source,
                project,
                copy,
                bundle: None,
            }
        }

        fn bundled(mut self) -> Self {
            let bundle = NativeBundle::new(&self.project.join(".claude/skills/a-plugin"));
            let payload = bundle.path().join("skills/first-skill");
            fs::rename(&self.copy, &payload).unwrap();
            for metadata in [MARKER, GITIGNORE] {
                fs::remove_file(payload.join(metadata)).unwrap();
            }
            self.copy = payload;
            self.bundle = Some(BundleIdentity {
                name: "a-plugin".to_owned(),
                version: "0.0.0".to_owned(),
            });
            self
        }

        fn owned(&self) -> Vec<String> {
            let source = SkillSource {
                name: "first-skill".to_owned(),
                dir: self.source.clone(),
                bundle: self.bundle.clone(),
            };
            let namespace = InstalledNamespace::read(&self.project, ".claude/skills");
            symposium_copies(&self.project, &namespace, &[source])
        }
    }

    #[test]
    fn a_native_bundle_with_an_exact_payload_is_symposiums() {
        let installed = Installed::new().bundled();

        assert_eq!(installed.owned(), [".claude/skills/a-plugin"]);
    }

    #[test]
    fn a_native_bundle_keeps_the_plugins_declared_version() {
        let evals = Evals::in_repository();
        let task = Task::load(&evals, &TaskName::new("formatting").unwrap()).unwrap();
        let project = TempDir::new().unwrap();
        let bundle_path = project.path().join(".claude/skills/format-on-stop");
        let bundle = NativeBundle::with_version(&bundle_path, "1.2.3");
        bundle.install_skill(
            "rust-formatting",
            task.skill_source(&SkillName::new("rust-formatting").unwrap())
                .unwrap(),
        );

        let namespace = InstalledNamespace::read(project.path(), ".claude/skills");

        assert_eq!(
            symposium_copies(project.path(), &namespace, task.provided_skills()),
            [".claude/skills/format-on-stop"]
        );
    }

    #[test]
    fn an_exact_copy_is_symposiums() {
        let installed = Installed::new();

        assert_eq!(installed.owned(), [".claude/skills/first-skill"]);
    }

    #[test]
    fn a_hashed_copy_is_checked_against_each_provided_source() {
        let installed = Installed::new();
        let other_source = installed.project.join("other-source");
        copy_exact(&installed.source, &other_source, "test source").unwrap();
        fs::write(other_source.join("notes/more.md"), "different source").unwrap();
        let hashed = installed.copy.with_file_name("first-skill-0123abcd");
        copy_exact(&installed.copy, &hashed, "test copy").unwrap();
        fs::write(hashed.join("notes/more.md"), "different source").unwrap();
        let sources = [
            SkillSource {
                name: "first-skill".to_owned(),
                dir: installed.source.clone(),
                bundle: None,
            },
            SkillSource {
                name: "first-skill".to_owned(),
                dir: other_source,
                bundle: None,
            },
        ];

        let namespace = InstalledNamespace::read(&installed.project, ".claude/skills");
        let owned = symposium_copies(&installed.project, &namespace, &sources);

        assert_eq!(
            owned,
            [
                ".claude/skills/first-skill",
                ".claude/skills/first-skill-0123abcd"
            ]
        );
    }

    #[test]
    fn a_copy_of_a_source_with_its_own_gitignore_is_symposiums() {
        let installed = Installed::new();
        fs::write(installed.source.join(GITIGNORE), "drafts/\n").unwrap();

        assert_eq!(installed.owned(), [".claude/skills/first-skill"]);
    }

    #[test]
    fn git_cache_metadata_in_the_source_is_not_part_of_the_copy() {
        let installed = Installed::new();
        fs::write(installed.source.join(GIT_CACHE_META), "{}").unwrap();

        assert_eq!(installed.owned(), [".claude/skills/first-skill"]);
    }

    #[test]
    fn git_cache_metadata_in_the_copy_remains_an_agent_edit() {
        let installed = Installed::new();
        fs::write(installed.copy.join(GIT_CACHE_META), "{}").unwrap();

        assert!(installed.owned().is_empty());
    }

    #[test]
    fn a_copy_beyond_the_shared_entry_budget_remains_an_agent_edit() {
        let installed = Installed::new();
        let source = SkillSource {
            name: "first-skill".to_owned(),
            dir: installed.source.clone(),
            bundle: None,
        };
        let namespace = InstalledNamespace::read(&installed.project, ".claude/skills");
        let mut budget = OwnershipBudget::with_limits(3, u64::MAX);

        let owned =
            symposium_copies_with_budget(&installed.project, &namespace, &[source], &mut budget);

        assert!(owned.is_empty());
    }

    #[test]
    fn a_copy_beyond_the_shared_content_budget_remains_an_agent_edit() {
        let installed = Installed::new();
        let source = SkillSource {
            name: "first-skill".to_owned(),
            dir: installed.source.clone(),
            bundle: None,
        };
        let namespace = InstalledNamespace::read(&installed.project, ".claude/skills");
        let mut budget = OwnershipBudget::with_limits(32, 0);

        let owned =
            symposium_copies_with_budget(&installed.project, &namespace, &[source], &mut budget);

        assert!(owned.is_empty());
    }

    #[test]
    fn a_copy_with_an_extra_entry_is_not() {
        let installed = Installed::new();
        fs::write(installed.copy.join("notes/extra.md"), "extra").unwrap();

        assert!(installed.owned().is_empty());
    }

    #[test]
    fn a_copy_with_other_bytes_is_not() {
        let installed = Installed::new();
        fs::write(installed.copy.join("notes/more.md"), "less").unwrap();

        assert!(installed.owned().is_empty());
    }

    #[test]
    fn a_copy_with_a_written_marker_or_gitignore_is_not() {
        for (name, contents) in [(MARKER, "written"), (GITIGNORE, "*\n!SKILL.md\n")] {
            let installed = Installed::new();
            fs::write(installed.copy.join(name), contents).unwrap();

            assert!(installed.owned().is_empty(), "{name}");
        }
    }

    #[test]
    fn a_copy_without_its_marker_is_not() {
        let installed = Installed::new();
        fs::remove_file(installed.copy.join(MARKER)).unwrap();

        assert!(installed.owned().is_empty());
    }

    #[test]
    fn a_copy_without_a_provided_source_is_not_considered() {
        let installed = Installed::new();
        let namespace = InstalledNamespace::read(&installed.project, ".claude/skills");
        let owned = symposium_copies(&installed.project, &namespace, &[]);

        assert!(owned.is_empty());
    }

    // Creating a symlink on Windows needs developer mode or elevation.
    #[cfg(unix)]
    #[test]
    fn a_copy_holding_a_link_to_the_right_bytes_is_not() {
        let installed = Installed::new();
        let file = installed.copy.join("notes/more.md");
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(installed.source.join("notes/more.md"), &file).unwrap();

        assert!(installed.owned().is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn a_linked_copy_is_not() {
        let installed = Installed::new();
        let elsewhere = installed.project.join("elsewhere");
        fs::rename(&installed.copy, &elsewhere).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &installed.copy).unwrap();

        assert!(installed.owned().is_empty());
    }
}
