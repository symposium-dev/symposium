use super::*;

use std::collections::BTreeMap;
use std::fs;
use std::time::SystemTime;

use expect_test::expect;
use symposium_sdk::manifest::RawPluginManifest;

use crate::config::UseEntry;
use crate::pm::{ANY_VERSION, PackageId, PluginKind, UnvalidatedPlugin};
use crate::predicate::PredicateSet;
use crate::skills::Skill;

fn validated(kind: PluginKind, pm: &str, name: &str, manifest: &str) -> Plugin {
    crate::plugins::validate_plugin(
        UnvalidatedPlugin::new(
            PackageId::new(pm, name, ANY_VERSION),
            "/nonexistent",
            RawPluginManifest::parse(manifest).unwrap(),
        ),
        kind,
    )
    .unwrap()
}

fn registry(name: &str, gate: &str) -> Plugin {
    validated(
        PluginKind::Registry,
        "user-plugins",
        name,
        &format!("name = \"{name}\"\n{gate}"),
    )
}

fn global(name: &str) -> UseEntry {
    UseEntry::global(name.into())
}

fn skill(name: &str, origin: &str, skill_md: &Path, plugin_index: usize) -> SkillWithGroupContext {
    SkillWithGroupContext {
        skill: Skill {
            frontmatter: BTreeMap::from([("name".to_string(), name.to_string())]),
            predicates: PredicateSet::default(),
            path: skill_md.to_path_buf(),
        },
        origin_hash: origin.into(),
        plugin_index,
        agent_plugin_root: None,
    }
}

fn plugin(name: &str, skills: Vec<SkillWithGroupContext>) -> PluginSkills {
    PluginSkills {
        owner: PackageId::any_version("test", name),
        name: name.into(),
        version: UNVERSIONED.into(),
        skills,
    }
}

fn write_skill(dir: &Path, name: &str) -> PathBuf {
    fs::create_dir_all(dir).unwrap();
    let skill_md = dir.join("SKILL.md");
    fs::write(
        &skill_md,
        format!("---\nname: {name}\ndescription: {name} guidance\n---\n\nBody of {name}.\n"),
    )
    .unwrap();
    skill_md
}

fn tree(dir: &Path) -> String {
    let mut lines = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(current) = stack.pop() {
        for entry in fs::read_dir(&current).unwrap().flatten() {
            let path = entry.path();
            let rel = path
                .strip_prefix(dir)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/");
            if path.is_dir() {
                lines.push(format!("{rel}/"));
                stack.push(path);
            } else {
                lines.push(rel);
            }
        }
    }
    lines.sort();
    lines.join("\n")
}

fn is_valid_plugin_name(name: &str) -> bool {
    let grammar = regex::Regex::new("^[a-z0-9](?:[a-z0-9-]*[a-z0-9])?$").unwrap();
    (1..=MAX_NAME_LEN).contains(&name.len()) && grammar.is_match(name) && !name.contains("--")
}

#[tokio::test]
async fn only_a_global_use_entry_naming_the_plugin_installs_it_for_the_user() {
    let mut crate_plugin = validated(PluginKind::Package, "cargo", "crate_a", "");
    crate_plugin.manifest.name = "a-tools".into();
    let mut member = registry("house-style", "");
    member.origin = crate::plugins::PluginOrigin::Workspace;
    let workspace_use = UseEntry::scoped("dormant-guide".into(), "/ws".into());
    let always = || registry("always-guide", "depends-on = [\"*\"]");

    let cases = [
        (
            "global use on a dormant registry plugin",
            registry("dormant-guide", ""),
            vec![global("dormant-guide")],
            true,
        ),
        (
            "global use on a registry plugin active by its own gate",
            always(),
            vec![global("always-guide")],
            true,
        ),
        (
            "global use on a crate, by its crate name",
            crate_plugin,
            vec![global("crate-a")],
            true,
        ),
        (
            "global use on a registry plugin, spelled the way a crate name folds",
            registry("dormant-guide", ""),
            vec![global("dormant_guide")],
            false,
        ),
        (
            "qualified global use names the registry",
            always(),
            vec![UseEntry::global(PluginRef::new(
                "user-plugins",
                "always-guide",
            ))],
            true,
        ),
        (
            "qualified global use leaves another PM's plugin alone",
            always(),
            vec![UseEntry::global(PluginRef::new("cargo", "always-guide"))],
            false,
        ),
        (
            "workspace use",
            registry("dormant-guide", ""),
            vec![workspace_use],
            false,
        ),
        ("active by its own gate, no use", always(), vec![], false),
        (
            "workspace member named by a global use",
            member,
            vec![global("house-style")],
            false,
        ),
    ];
    let (cargo, _) = crate::test_utils::FakeCargo::instance(&["crate_a"], &[]);
    let pms = PmRegistry::new(vec![cargo]);
    for (label, plugin, used, expected) in cases {
        let config = PluginsConfig {
            used,
            ..Default::default()
        };
        let used = globally_used(&config, &pms, std::slice::from_ref(&plugin), &[]).await;
        assert_eq!(installs_globally(&used, &plugin), expected, "{label}");
    }
}

#[tokio::test]
async fn a_global_use_naming_a_registry_plugin_leaves_a_crate_of_that_name() {
    let registry_plugin = registry("crate_a", "");
    let crate_plugin = validated(PluginKind::Package, "cargo", "crate_a", "");
    let (cargo, _) = crate::test_utils::FakeCargo::instance(&["crate_a"], &[]);
    let pms = PmRegistry::new(vec![cargo]);
    let config = PluginsConfig {
        used: vec![global("crate_a")],
        ..Default::default()
    };
    let used = globally_used(&config, &pms, std::slice::from_ref(&registry_plugin), &[]).await;
    assert!(installs_globally(&used, &registry_plugin));
    assert!(!installs_globally(&used, &crate_plugin));
}

#[test]
fn names_normalize_to_what_every_agent_accepts() {
    let long = "a".repeat(70);
    let cases: Vec<(&str, Option<String>)> = vec![
        ("serde_json", Some("serde-json".into())),
        ("Serde", Some("serde".into())),
        ("pdf.tools", Some("pdf-tools".into())),
        ("a--b", Some("a-b".into())),
        ("-edges-", Some("edges".into())),
        ("caf\u{e9} au lait", Some("caf-au-lait".into())),
        (&long, Some("a".repeat(64))),
        ("___", None),
        ("\u{65e5}\u{672c}", None),
    ];
    for (input, expected) in cases {
        let normalized = normalize_name(input);
        assert_eq!(normalized, expected, "{input:?}");
        if let Some(name) = normalized {
            assert!(is_valid_plugin_name(&name), "{name:?}");
        }
    }

    let truncated = normalize_name(&format!("{}_tail", "a".repeat(63))).unwrap();
    assert_eq!(
        truncated,
        "a".repeat(63),
        "no trailing `-` after truncation"
    );
}

#[test]
fn colliding_names_are_all_suffixed_and_unsluggable_ones_skipped() {
    let md = Path::new("/nonexistent/SKILL.md");
    let long_lower = "a".repeat(70);
    let long_upper = "A".repeat(70);
    let names = [
        "serde_json",
        "serde-json",
        "___",
        "plain",
        long_lower.as_str(),
        long_upper.as_str(),
    ];
    let plugins: Vec<PluginSkills> = names
        .iter()
        .enumerate()
        .map(|(i, name)| plugin(name, vec![skill("s", &format!("{i:08}"), md, i)]))
        .collect();

    let assigned = plugin_dir_names(&plugins);

    let serde = assigned[0].as_deref().unwrap();
    let serde_alike = assigned[1].as_deref().unwrap();
    assert!(serde.starts_with("serde-json-") && serde_alike.starts_with("serde-json-"));
    assert_ne!(serde, serde_alike);
    assert_eq!(assigned[2], None);
    assert_eq!(assigned[3].as_deref(), Some("plain"));
    assert_ne!(assigned[4], assigned[5]);
    for name in assigned.iter().flatten() {
        assert!(is_valid_plugin_name(name), "{name:?}");
    }
}

#[test]
fn compile_writes_one_self_contained_directory_per_plugin() {
    let tmp = tempfile::tempdir().unwrap();
    let sources = tmp.path().join("sources");
    let root = tmp.path().join("installed");
    let nested = write_skill(&sources.join("deep/nested/alpha"), "alpha");
    fs::create_dir_all(sources.join("deep/nested/alpha/reference")).unwrap();
    fs::write(
        sources.join("deep/nested/alpha/reference/notes.md"),
        "notes",
    )
    .unwrap();
    let dup_one = write_skill(&sources.join("one/dup"), "dup");
    let dup_two = write_skill(&sources.join("two/dup"), "dup");
    let plugins = [plugin(
        "Guide_Tools",
        vec![
            skill("alpha", "aaaaaaaa", &nested, 0),
            skill("dup", "11111111", &dup_one, 0),
            skill("dup", "22222222", &dup_two, 0),
        ],
    )];

    let compiled = compile(&root, &plugins, Duration::ZERO, &mut BTreeSet::new(), false);

    expect![[r#"
        guide-tools/
        guide-tools/.claude-plugin/
        guide-tools/.claude-plugin/plugin.json
        guide-tools/.symposium
        guide-tools/plugin.json
        guide-tools/skills/
        guide-tools/skills/alpha/
        guide-tools/skills/alpha/SKILL.md
        guide-tools/skills/alpha/reference/
        guide-tools/skills/alpha/reference/notes.md
        guide-tools/skills/dup-11111111/
        guide-tools/skills/dup-11111111/SKILL.md
        guide-tools/skills/dup-22222222/
        guide-tools/skills/dup-22222222/SKILL.md"#]]
    .assert_eq(&tree(&root));
    assert_eq!(
        compiled.plugins,
        vec![CompiledPlugin {
            name: "guide-tools".into(),
            dir: root.join("guide-tools"),
            updated: true,
        }]
    );
    assert_eq!(
        compiled.skill_origins,
        BTreeMap::from([(
            "guide-tools".into(),
            vec!["aaaaaaaa".into(), "11111111".into(), "22222222".into()]
        )]),
    );
    assert_eq!(
        fs::read(root.join("guide-tools/plugin.json")).unwrap(),
        fs::read(root.join("guide-tools/.claude-plugin/plugin.json")).unwrap(),
    );
    assert_eq!(
        fs::read_to_string(root.join("guide-tools/skills/alpha/SKILL.md")).unwrap(),
        fs::read_to_string(&nested).unwrap(),
        "skill files are copied verbatim"
    );
}

#[cfg(unix)]
#[test]
fn compile_follows_symlinks_in_skill_content() {
    let tmp = tempfile::tempdir().unwrap();
    let skill_md = write_skill(&tmp.path().join("src/linked"), "linked");
    fs::write(tmp.path().join("shared.md"), "shared").unwrap();
    std::os::unix::fs::symlink("../../shared.md", tmp.path().join("src/linked/shared.md")).unwrap();
    let root = tmp.path().join("installed");

    compile(
        &root,
        &[plugin(
            "links",
            vec![skill("linked", "aaaaaaaa", &skill_md, 0)],
        )],
        Duration::ZERO,
        &mut BTreeSet::new(),
        false,
    );

    let copied = root.join("links/skills/linked/shared.md");
    assert!(!fs::symlink_metadata(&copied).unwrap().is_symlink());
    assert_eq!(fs::read_to_string(copied).unwrap(), "shared");
}

#[test]
fn recompiling_writes_only_what_changed_and_leaves_unowned_directories_alone() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("installed");
    let keep_md = write_skill(&tmp.path().join("src/keep"), "keep");
    let gone_md = write_skill(&tmp.path().join("src/gone"), "gone");
    let keep = || plugin("keep", vec![skill("keep", "11111111", &keep_md, 0)]);
    let gone = plugin("gone", vec![skill("gone", "22222222", &gone_md, 1)]);
    let mine = plugin("mine", vec![skill("gone", "22222222", &gone_md, 2)]);
    fs::create_dir_all(root.join("mine")).unwrap();
    fs::create_dir_all(root.join("users-own")).unwrap();

    let compiled = compile(
        &root,
        &[keep(), gone, mine],
        Duration::ZERO,
        &mut BTreeSet::new(),
        false,
    );
    let names: Vec<&str> = compiled.plugins.iter().map(|p| p.name.as_str()).collect();
    assert_eq!(
        names,
        ["keep", "gone"],
        "a slot symposium does not own is refused"
    );
    let copied = root.join("keep/skills/keep/SKILL.md");
    let an_hour_ago = SystemTime::now() - Duration::from_secs(3600);
    fs::File::options()
        .write(true)
        .open(&copied)
        .unwrap()
        .set_modified(an_hour_ago)
        .unwrap();

    let unchanged = compile(
        &root,
        &[keep()],
        Duration::ZERO,
        &mut BTreeSet::new(),
        false,
    );
    assert_eq!(
        fs::metadata(&copied).unwrap().modified().unwrap(),
        an_hour_ago,
        "unchanged content is not rewritten"
    );
    assert!(!unchanged.plugins[0].updated);
    assert!(!root.join("gone").exists());

    fs::write(&keep_md, "---\nname: keep\ndescription: edited\n---\n").unwrap();
    let edited = compile(
        &root,
        &[keep()],
        Duration::ZERO,
        &mut BTreeSet::new(),
        false,
    );
    assert!(fs::read_to_string(&copied).unwrap().contains("edited"));
    assert!(edited.plugins[0].updated);

    compile(&root, &[], Duration::ZERO, &mut BTreeSet::new(), false);
    assert_eq!(tree(&root), "mine/\nusers-own/");
}

#[test]
fn a_skill_added_within_the_debounce_is_compiled() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("installed");
    let first_md = write_skill(&tmp.path().join("src/first"), "first");
    let second_md = write_skill(&tmp.path().join("src/second"), "second");
    let first = skill("first", "11111111", &first_md, 0);
    let second = skill("second", "22222222", &second_md, 0);
    let debounce = Duration::from_secs(3600);

    compile(
        &root,
        &[plugin("guide", vec![first.clone()])],
        debounce,
        &mut BTreeSet::new(),
        false,
    );
    compile(
        &root,
        &[plugin("guide", vec![first, second])],
        debounce,
        &mut BTreeSet::new(),
        false,
    );

    assert!(root.join("guide/skills/second/SKILL.md").is_file());
}

#[test]
fn a_skill_reached_by_two_global_plugins_compiles_into_the_first() {
    let skill_md = Path::new("/nonexistent/shared/SKILL.md");
    let plugins = vec![registry("first", ""), registry("second", "")];
    let skills = vec![
        skill("shared", "11111111", skill_md, 0),
        skill("shared", "11111111", skill_md, 1),
    ];

    let grouped = group_skills(plugins, skills);

    assert_eq!(grouped.len(), 1, "the plugin dedup emptied is dropped");
    assert_eq!(grouped[0].name, "first");
}

#[test]
fn project_plugins_take_the_skills_no_global_plugin_carries() {
    let shared = Path::new("/nonexistent/shared/SKILL.md");
    let own = Path::new("/nonexistent/own/SKILL.md");
    let active = vec![registry("global-guide", ""), registry("house-style", "")];
    let applicable = vec![
        skill("shared", "11111111", shared, 0),
        skill("own", "22222222", own, 1),
        skill("shared", "11111111", shared, 1),
    ];
    let global = vec![plugin(
        "global-guide",
        vec![skill("shared", "11111111", shared, 0)],
    )];

    let project = project_plugins(&active, &applicable, &global);

    let names: Vec<(&str, Vec<&str>)> = project
        .iter()
        .map(|p| {
            let skills = p.skills.iter().map(|s| s.skill.name()).collect();
            (p.name.as_str(), skills)
        })
        .collect();
    assert_eq!(names, [("house-style", vec!["own"])]);
}

#[test]
fn project_plugins_compile_under_the_projects_gitignored_symposium_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let project = tmp.path().join("project");
    let skill_md = write_skill(&tmp.path().join("src/guide"), "guide");
    let plugins = || {
        [plugin(
            "guide",
            vec![skill("guide", "11111111", &skill_md, 0)],
        )]
    };
    let compile = |root: &Path, plugins: &[PluginSkills]| {
        compile_project(root, plugins, Duration::ZERO, &mut BTreeSet::new(), false)
    };

    compile(&project, &[]);
    assert!(
        !project.join(".symposium").exists(),
        "nothing to compile writes nothing"
    );

    let compiled = compile(&project, &plugins());
    assert_eq!(
        compiled.plugins[0].dir,
        project_plugins_root(&project).join("guide")
    );
    assert!(
        project
            .join(".symposium/plugins/guide/plugin.json")
            .is_file()
    );
    assert_eq!(
        fs::read_to_string(project.join(".symposium/.gitignore")).unwrap(),
        "*\n"
    );

    fs::write(project.join(".symposium/.gitignore"), "edited\n").unwrap();
    compile(&project, &plugins());
    assert_eq!(
        fs::read_to_string(project.join(".symposium/.gitignore")).unwrap(),
        "edited\n",
        "an existing .gitignore is left alone"
    );

    let blocked = tmp.path().join("blocked");
    fs::create_dir_all(&blocked).unwrap();
    fs::write(blocked.join(".symposium"), "").unwrap();
    assert!(
        compile(&blocked, &plugins()).plugins.is_empty(),
        "no project plugins when they cannot be kept out of git"
    );
}

#[test]
fn manifests_follow_the_agent_plugins_schema() {
    expect![[r#"
        {
          "$schema": "https://agent-plugins.org/schemas/1.0.0/plugin.schema.json",
          "name": "pdf-tools",
          "version": "0.0.0"
        }"#]]
    .assert_eq(&serde_json::to_string_pretty(&manifest("pdf-tools", UNVERSIONED)).unwrap());
}

#[test]
fn a_plugin_takes_the_version_it_declares_then_the_one_its_package_resolved_to() {
    let package = |manifest: &str| {
        crate::plugins::validate_plugin(
            UnvalidatedPlugin::new(
                PackageId::new("cargo", "widget", "1.4.2"),
                "/nonexistent",
                RawPluginManifest::parse(manifest).unwrap(),
            ),
            PluginKind::Package,
        )
        .unwrap()
    };
    let cases = [
        (package(""), "1.4.2"),
        (package("version = \"2.0.0\""), "2.0.0"),
        (package("version = \"latest\""), "1.4.2"),
        (registry("guide", ""), "0.0.0"),
        (registry("guide", "version = \"3.1.0\""), "3.1.0"),
        (registry("guide", "version = \"../3.1.0\""), "0.0.0"),
    ];
    for (plugin, expected) in cases {
        let declared = plugin.manifest.version.clone();
        let compiled = group_skills(
            vec![plugin],
            vec![skill("alpha", "aaaaaaaa", Path::new("SKILL.md"), 0)],
        );
        assert_eq!(compiled[0].version, expected, "declares {declared:?}");
    }
}

#[test]
fn the_compiled_manifest_says_which_version_was_compiled() {
    let tmp = tempfile::tempdir().unwrap();
    let skill_md = write_skill(&tmp.path().join("sources/alpha"), "alpha");
    let mut plugins = [plugin(
        "widget",
        vec![skill("alpha", "aaaaaaaa", &skill_md, 0)],
    )];
    plugins[0].version = "1.4.2".into();
    let root = tmp.path().join("installed");

    compile(&root, &plugins, Duration::ZERO, &mut BTreeSet::new(), false);

    assert_eq!(compiled_version(&root.join("widget")).unwrap(), "1.4.2");
    fs::write(
        root.join("widget/plugin.json"),
        r#"{"version": "../1.4.2"}"#,
    )
    .unwrap();
    assert!(compiled_version(&root.join("widget")).is_err());
}
