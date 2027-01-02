//! A `cargo` installation pinned to a branch or tag follows that ref only.

use std::path::{Path, PathBuf};
use std::process::Command;

use crate::{CargoSource, InstallContext, Source, UpdateLevel, acquire_source, make_executable};

const TOOL: &str = "pinned-tool";

#[tokio::test]
async fn a_pinned_tag_is_not_reinstalled_when_the_default_branch_moves() {
    let fixture = Fixture::new();
    fixture.git(&["tag", "--annotate", "v1.0", "--message", "v1.0"]);
    let mut cargo = CargoSource::new(TOOL).with_git(&fixture.url);
    cargo.tag = Some("v1.0".to_string());

    fixture.acquire(&cargo).await;
    fixture.commit("on main");
    fixture.acquire(&cargo).await;

    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 1, "{attempts:?}");
    assert!(attempts[0].contains(" --tag=v1.0 "), "{attempts:?}");
}

#[tokio::test]
async fn a_pinned_branch_is_reinstalled_when_it_moves_and_only_then() {
    let fixture = Fixture::new();
    fixture.git(&["branch", "stable"]);
    let mut cargo = CargoSource::new(TOOL).with_git(&fixture.url);
    cargo.branch = Some("stable".to_string());

    fixture.acquire(&cargo).await;
    fixture.commit("on main");
    fixture.acquire(&cargo).await;
    assert_eq!(fixture.attempts().len(), 1, "{:?}", fixture.attempts());

    fixture.git(&["checkout", "--quiet", "stable"]);
    fixture.commit("on stable");
    fixture.acquire(&cargo).await;

    let attempts = fixture.attempts();
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert!(
        attempts.iter().all(|a| a.contains(" --branch=stable ")),
        "{attempts:?}"
    );
}

struct Fixture {
    root: tempfile::TempDir,
    repo: PathBuf,
    url: String,
    context: InstallContext,
}

impl Fixture {
    fn new() -> Self {
        let root = tempfile::tempdir().unwrap();
        let repo = root.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        let cargo = root.path().join("cargo");
        std::fs::write(
            &cargo,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> \"$(dirname \"$0\")/attempts\"\n\
                 while [ \"$#\" -gt 0 ]; do\n\
                 if [ \"$1\" = --root ]; then mkdir -p \"$2/bin\"; : > \"$2/bin/{TOOL}\"; exit 0; fi\n\
                 shift\ndone\nexit 1\n"
            ),
        )
        .unwrap();
        make_executable(&cargo).unwrap();
        let fixture = Self {
            url: format!("file://{}", repo.display()),
            context: InstallContext::new(root.path().join("cache")).with_cargo_bin(cargo),
            repo,
            root,
        };
        fixture.git(&["init", "--quiet", "--initial-branch=main"]);
        fixture.commit("first");
        fixture
    }

    async fn acquire(&self, cargo: &CargoSource) {
        acquire_source(
            &self.context,
            &Source::Cargo(cargo.clone()),
            Some(TOOL),
            UpdateLevel::Check,
        )
        .await
        .unwrap();
    }

    fn attempts(&self) -> Vec<String> {
        std::fs::read_to_string(self.root.path().join("attempts"))
            .unwrap_or_default()
            .lines()
            .map(|line| format!("{line} "))
            .collect()
    }

    fn commit(&self, content: &str) {
        std::fs::write(self.repo.join("content"), content).unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "--quiet", "-m", content]);
    }

    fn git(&self, args: &[&str]) {
        let output = git_command(&self.repo).args(args).output().unwrap();
        assert!(
            output.status.success(),
            "git {args:?}: {}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
}

fn git_command(dir: &Path) -> Command {
    let mut command = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
    ] {
        command.env_remove(name);
    }
    command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-C"])
        .arg(dir);
    command
}
