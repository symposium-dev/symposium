//! The `git ls-remote` probe that decides whether a `cargo` installation from
//! `git` is out of date.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use crate::{
    CargoSource, InstallContext, Source, UpdateLevel, acquire_source, get_binary_cache_dir,
    git::remote_head, git_cache_version, platform_binary_exe,
};

const TOOL: &str = "probed-tool";

#[tokio::test]
async fn a_remote_that_never_answers_is_given_up_on_and_the_cached_binary_kept() {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/tool.git", listener.local_addr().unwrap());
    let (connected, connections) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming() {
            held.push(stream);
            let _ = connected.send(());
        }
    });
    let root = tempfile::tempdir().unwrap();
    let installed = Installed::new(root.path(), &url);

    let source = Source::Cargo(CargoSource::new(TOOL).with_git(&url));
    let acquired = tokio::time::timeout(
        Duration::from_secs(8),
        acquire_source(&installed.context, &source, Some(TOOL), UpdateLevel::Check),
    )
    .await
    .expect("the probe did not give up on the remote")
    .expect("the cached binary was not kept");

    assert!(
        connections.try_recv().is_ok(),
        "git never reached the remote"
    );
    assert_eq!(acquired.executable(), Some(installed.executable));
}

#[cfg(unix)]
#[tokio::test]
async fn a_url_is_never_read_as_a_git_option() {
    let root = tempfile::tempdir().unwrap();
    let marker = root.path().join("ran");
    let context = InstallContext::new(root.path().join("cache")).in_foreground();
    let url = format!("--upload-pack=touch '{}';", marker.display());

    let probed = tokio::time::timeout(Duration::from_secs(8), remote_head(&context, &url))
        .await
        .expect("the probe did not finish");

    assert!(probed.is_err());
    assert!(!marker.exists(), "git ran the URL as a command");
}

#[test]
fn the_probe_ignores_the_repository_it_is_started_in() {
    const CHILD_ROOT: &str = "SYMPOSIUM_GIT_PROBE_TEST_ROOT";
    const CHILD_CACHE: &str = "SYMPOSIUM_GIT_PROBE_TEST_CACHE";

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let url = std::fs::read_to_string(root.join("url")).unwrap();
        let cache = std::env::var_os(CHILD_CACHE).map_or_else(|| root.join("cache"), PathBuf::from);
        let context = InstallContext::new(cache).in_foreground();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let head = runtime.block_on(remote_head(&context, &url)).unwrap();
        assert_eq!(head, std::fs::read_to_string(root.join("head")).unwrap());
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let gitconfig = root.path().join("gitconfig");
    std::fs::write(&gitconfig, "").unwrap();
    let (url, head) = repository(&root.path().join("remote"), &gitconfig);
    let (decoy, _) = repository(&root.path().join("decoy"), &gitconfig);
    std::fs::write(root.path().join("url"), &url).unwrap();
    std::fs::write(root.path().join("head"), &head).unwrap();
    let rewrite = format!("url.{decoy}.insteadOf");
    let project = root.path().join("project");
    git(&project, &gitconfig, &["init", "--quiet"]);
    git(&project, &gitconfig, &["config", &rewrite, &url]);
    let elsewhere = root.path().join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();

    let git_dir = project.join(".git").to_string_lossy().into_owned();
    let parameters = format!("'{rewrite}'='{url}'");
    let linked = root.path().join("linked-cache");
    let linked_cache = linked.to_string_lossy().into_owned();
    let mut cases: Vec<(&Path, Vec<(&str, &str)>)> = vec![
        (&project, vec![]),
        (&elsewhere, vec![("GIT_DIR", &git_dir)]),
        (
            &elsewhere,
            vec![
                ("GIT_CONFIG_COUNT", "1"),
                ("GIT_CONFIG_KEY_0", &rewrite),
                ("GIT_CONFIG_VALUE_0", &url),
            ],
        ),
        (&elsewhere, vec![("GIT_CONFIG_PARAMETERS", &parameters)]),
    ];
    #[cfg(unix)]
    {
        std::fs::create_dir_all(project.join("cache")).unwrap();
        std::os::unix::fs::symlink(project.join("cache"), &linked).unwrap();
        cases.push((&elsewhere, vec![(CHILD_CACHE, &linked_cache)]));
    }
    for (cwd, env) in cases {
        let status = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "tests::git_probe::the_probe_ignores_the_repository_it_is_started_in",
                "--nocapture",
            ])
            .current_dir(cwd)
            .env(CHILD_ROOT, root.path())
            .env("GIT_CONFIG_GLOBAL", &gitconfig)
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .envs(env.iter().copied())
            .status()
            .unwrap();
        assert!(status.success(), "started in {cwd:?} with {env:?}");
    }
}

/// A cached installation whose installer cannot run, so acquiring it
/// succeeds only when nothing is reinstalled.
struct Installed {
    context: InstallContext,
    executable: PathBuf,
}

impl Installed {
    fn new(root: &Path, url: &str) -> Self {
        let context = InstallContext::new(root.join("cache"))
            .in_foreground()
            .with_cargo_bin(root.join("no-cargo"));
        let cache = get_binary_cache_dir(&context, TOOL, &git_cache_version(url, None)).unwrap();
        let executable = cache.join("bin").join(platform_binary_exe(TOOL));
        std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
        std::fs::write(&executable, "").unwrap();
        std::fs::write(
            cache.join(crate::COMMIT_SHA_FILENAME),
            "0123456789abcdef0123456789abcdef01234567",
        )
        .unwrap();
        Self {
            context,
            executable,
        }
    }
}

fn repository(dir: &Path, gitconfig: &Path) -> (String, String) {
    git(dir, gitconfig, &["init", "--quiet"]);
    git(
        dir,
        gitconfig,
        &[
            "commit",
            "--quiet",
            "--allow-empty",
            "-m",
            &dir.to_string_lossy(),
        ],
    );
    let path = dir.to_string_lossy().replace('\\', "/");
    let url = if path.starts_with('/') {
        format!("file://{path}")
    } else {
        format!("file:///{path}")
    };
    (url, git(dir, gitconfig, &["rev-parse", "HEAD"]))
}

fn git(dir: &Path, gitconfig: &Path, args: &[&str]) -> String {
    std::fs::create_dir_all(dir).unwrap();
    let mut command = Command::new("git");
    for name in [
        "GIT_DIR",
        "GIT_WORK_TREE",
        "GIT_INDEX_FILE",
        "GIT_COMMON_DIR",
        "GIT_OBJECT_DIRECTORY",
        "GIT_ALTERNATE_OBJECT_DIRECTORIES",
        "GIT_CONFIG_PARAMETERS",
        "GIT_CONFIG_COUNT",
    ] {
        command.env_remove(name);
    }
    let output = command
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", gitconfig)
        .args(["-c", "user.name=Test", "-c", "user.email=test@example.com"])
        .args(["-c", "commit.gpgsign=false", "-C"])
        .arg(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).trim().to_string()
}
