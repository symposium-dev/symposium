use super::*;
use crate::expect::test_support::NativeBundle;
use crate::observe::install::GIT_CACHE_META;
use tempfile::TempDir;

const OWNED: [&str; 3] = [
    ".claude/skills/a-plugin",
    ".symposium/plugins/a-plugin",
    ".symposium/.gitignore",
];

struct Fixture {
    dir: TempDir,
    project: PathBuf,
    sources: BTreeMap<String, PathBuf>,
    bundles: [NativeBundle; 2],
}

impl Fixture {
    fn new() -> Self {
        Self::delivered_as("a-plugin")
    }

    fn delivered_as(name: &str) -> Self {
        let dir = TempDir::new().unwrap();
        let project = dir.path().join("project");
        let bundles = [".claude/skills", ".symposium/plugins"]
            .map(|root| NativeBundle::new(&project.join(root).join(name)));
        fs::write(project.join(".symposium/.gitignore"), GITIGNORE_CONTENTS).unwrap();
        let mut fixture = Self {
            dir,
            project,
            sources: BTreeMap::new(),
            bundles,
        };
        fixture.add_skill("first-skill");
        fixture
    }

    fn add_skill(&mut self, name: &str) {
        let source = self.dir.path().join("sources").join(name);
        fs::create_dir_all(&source).unwrap();
        fs::write(
            source.join("SKILL.md"),
            format!("---\nname: {name}\n---\nskill\n"),
        )
        .unwrap();
        for bundle in &self.bundles {
            bundle.install_skill(name, &source);
        }
        self.sources.insert(name.to_owned(), source);
    }

    fn owned(&self) -> Vec<String> {
        let mut budget = OwnershipBudget::new();
        self.owned_with_budget(&mut budget)
    }

    fn owned_with_budget(&self, budget: &mut OwnershipBudget) -> Vec<String> {
        symposium_bundles(
            &self.project,
            &|name| {
                self.sources.get(name.as_str()).cloned().map(|source| {
                    (
                        source,
                        BundleIdentity {
                            name: "a-plugin".to_owned(),
                            version: "0.0.0".to_owned(),
                        },
                    )
                })
            },
            budget,
        )
    }

    fn write_delivered(&self, path: &str, contents: &str) {
        fs::write(self.bundles[0].path().join(path), contents).unwrap();
    }

    fn edit_both_payloads(&self, contents: &str) {
        for bundle in &self.bundles {
            fs::write(bundle.path().join("skills/first-skill/SKILL.md"), contents).unwrap();
        }
    }
}

#[test]
fn a_single_skill_plugin_is_runner_owned() {
    let fixture = Fixture::new();

    assert_eq!(fixture.owned(), OWNED);
}

#[test]
fn a_delivered_bundle_cannot_choose_its_own_name() {
    let fixture = Fixture::delivered_as("forged-name");

    assert!(fixture.owned().is_empty());
}

#[test]
fn a_bundle_can_contain_multiple_specialized_skills() {
    let mut fixture = Fixture::new();
    fixture.add_skill("second-skill");

    assert_eq!(fixture.owned(), OWNED);
}

#[test]
fn git_cache_metadata_is_not_compiled_into_a_bundle() {
    let fixture = Fixture::new();
    fs::write(fixture.sources["first-skill"].join(GIT_CACHE_META), "{}").unwrap();

    assert_eq!(fixture.owned(), OWNED);
}

#[test]
fn a_bundle_beyond_the_shared_entry_budget_remains_an_agent_edit() {
    let fixture = Fixture::new();
    let mut budget = OwnershipBudget::with_limits(0, u64::MAX);

    assert!(fixture.owned_with_budget(&mut budget).is_empty());
}

#[test]
fn an_unknown_payload_prevents_claiming_the_whole_bundle() {
    let mut fixture = Fixture::new();
    fixture.add_skill("second-skill");
    fixture.sources.remove("second-skill");

    assert!(fixture.owned().is_empty());
}

#[test]
fn matching_edits_to_the_bundle_and_cache_do_not_authenticate_each_other() {
    let fixture = Fixture::new();
    fixture.edit_both_payloads("edited");

    assert!(fixture.owned().is_empty());
}

#[test]
fn extra_files_and_modified_metadata_remain_agent_edits() {
    for (path, contents) in [
        ("extra", "added"),
        ("skills/first-skill/extra", "added"),
        ("plugin.json", "{}"),
        (".claude-plugin/plugin.json", "{}"),
        (".symposium", "written"),
        (".gitignore", "!extra\n"),
    ] {
        let fixture = Fixture::new();
        fixture.write_delivered(path, contents);

        assert!(
            !fixture
                .owned()
                .iter()
                .any(|path| path.starts_with(".claude/")),
            "{path}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_link_to_the_right_payload_is_not_runner_owned() {
    let fixture = Fixture::new();
    let payload = fixture.bundles[0]
        .path()
        .join("skills/first-skill/SKILL.md");
    fs::remove_file(&payload).unwrap();
    std::os::unix::fs::symlink(fixture.sources["first-skill"].join("SKILL.md"), &payload).unwrap();

    assert!(
        !fixture
            .owned()
            .iter()
            .any(|path| path.starts_with(".claude/"))
    );
}
