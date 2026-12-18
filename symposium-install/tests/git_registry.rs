use std::path::{Path, PathBuf};
use std::process::Command;

use symposium_install::UpdateLevel;
use symposium_install::git::{CACHE_META_FILENAME, GitCacheManager, PluginCacheMeta, hold};

const REPOSITORY_ENV: [&str; 6] = [
    "GIT_DIR",
    "GIT_WORK_TREE",
    "GIT_INDEX_FILE",
    "GIT_COMMON_DIR",
    "GIT_OBJECT_DIRECTORY",
    "GIT_ALTERNATE_OBJECT_DIRECTORIES",
];

#[test]
fn registry_urls_on_any_host_get_their_own_cache_entry() {
    let root = tempfile::tempdir().unwrap();
    let cache = GitCacheManager::from_cache_dir(root.path());
    let key = |url: &str| {
        cache
            .cache_path_for_registry_url(url)
            .unwrap_or_else(|e| panic!("{url} should be accepted: {e:#}"))
            .file_name()
            .unwrap()
            .to_string_lossy()
            .into_owned()
    };

    for url in [
        "https://gitlab.com/group/project.git",
        "https://beau.gieskens@gitlab.internal/group/project.git",
        "https://gitlab.internal:8443/group/project",
        "ssh://git@gitlab.internal:2222/group/project.git",
        "git@gitlab.internal:group/project.git",
        "git@github.com:symposium-dev/recommendations.git",
        "ssh://git@[::1]:2222/group/project.git",
        "file:///srv/plugins",
    ] {
        assert!(key(url).starts_with("git-v1-"), "{url}");
    }
    assert!(key("https://github.com/symposium-dev/recommendations").starts_with("github-v1-"));
    assert_ne!(
        key("git@gitlab.internal:group/project.git"),
        key("ssh://git@gitlab.internal/group/project.git")
    );
}

#[test]
fn registry_urls_git_could_misread_or_that_carry_a_password_are_rejected() {
    let root = tempfile::tempdir().unwrap();
    let cache = GitCacheManager::from_cache_dir(root.path());
    for url in [
        "http://gitlab.internal/group/project.git",
        "git://gitlab.internal/group/project.git",
        "HTTPS://gitlab.internal/group/project.git",
        "gitlab.internal/group/project",
        "gitlab.internal:group/project",
        "C:\\plugins",
        "ssh://-oProxyCommand=touch/group/project",
        "-u@gitlab.internal:group/project",
        "git@-gitlab.internal:group/project",
        "git@gitlab.internal/group:project.git",
        "git@./cache:project",
        "a/b@gitlab.internal:project",
        "",
    ] {
        assert!(
            cache.cache_path_for_registry_url(url).is_err(),
            "{url} should be rejected"
        );
    }

    for url in [
        "https://oauth2:secret-token@gitlab.internal/group/project",
        "ssh://git:secret-token@gitlab.internal/group/project",
        "file://user:secret-token@localhost/srv/plugins",
    ] {
        let message = format!("{:#}", cache.cache_path_for_registry_url(url).unwrap_err());
        assert!(message.contains("password"), "{message}");
        assert!(!message.contains("secret-token"), "{message}");
    }
    for url in [
        "https://github.com/org/repo/extra?access_token=secret-token",
        "https://gitlab.internal/group/project.git?private_token=secret-token",
        "ftp://secret-token@gitlab.internal/group/project",
    ] {
        let message = format!("{:#}", cache.cache_path_for_registry_url(url).unwrap_err());
        assert!(!message.contains("secret-token"), "{message}");
    }
}

#[tokio::test]
async fn fetch_clones_the_default_branch_without_its_git_directory() {
    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));

    let entry = cache
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();

    assert_eq!(skill(&entry), "first");
    assert!(!entry.join(".git").exists());
    assert_eq!(meta(&entry).commit_sha, remote.head());
}

#[tokio::test]
async fn check_picks_up_a_new_commit() {
    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
    cache
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();

    remote.commit("second");
    let entry = cache
        .fetch_registry_url(&remote.url, UpdateLevel::Check)
        .await
        .unwrap();

    assert_eq!(skill(&entry), "second");
    assert_eq!(meta(&entry).commit_sha, remote.head());
}

#[tokio::test]
async fn an_unchanged_commit_keeps_the_entry() {
    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
    let entry = cache
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();
    std::fs::write(entry.join("marker"), "kept").unwrap();

    for update in [UpdateLevel::Check, UpdateLevel::Fetch] {
        cache.fetch_registry_url(&remote.url, update).await.unwrap();
    }

    assert_eq!(
        std::fs::read_to_string(entry.join("marker")).unwrap(),
        "kept"
    );
}

#[tokio::test]
async fn none_serves_the_cached_entry_without_asking_the_remote() {
    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
    let entry = cache
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();
    let mut stale = meta(&entry);
    stale.fetched_at = "2000-01-01T00:00:00+00:00".to_string();
    std::fs::write(
        entry.join(CACHE_META_FILENAME),
        serde_json::to_string(&stale).unwrap(),
    )
    .unwrap();

    std::fs::remove_dir_all(&remote.dir).unwrap();
    let served = cache
        .fetch_registry_url(&remote.url, UpdateLevel::None)
        .await
        .unwrap();

    assert_eq!(skill(&served), "first");
}

#[tokio::test]
async fn none_does_not_fetch_a_missing_entry() {
    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));

    assert!(
        cache
            .fetch_registry_url(&remote.url, UpdateLevel::None)
            .await
            .is_err()
    );
    assert!(
        !cache
            .cache_path_for_registry_url(&remote.url)
            .unwrap()
            .exists()
    );
}

#[tokio::test]
async fn a_failed_update_leaves_the_cached_entry_in_place() {
    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
    let entry = cache
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();

    std::fs::remove_dir_all(&remote.dir).unwrap();

    assert!(
        cache
            .fetch_registry_url(&remote.url, UpdateLevel::Check)
            .await
            .is_err()
    );
    assert!(
        cache
            .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
            .await
            .is_err()
    );
    assert_eq!(skill(&entry), "first");
}

#[cfg(unix)]
#[test]
fn automatic_refresh_runs_no_git_under_none_and_cancels_a_hung_clone_cleanly() {
    use std::os::unix::fs::PermissionsExt;
    const CHILD_ROOT: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_ROOT";

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let cache = GitCacheManager::from_cache_dir(&root.join("cache"));
        let url = "https://gitlab.example.com/team/plugins.git";
        let entry = cache.cache_path_for_registry_url(url).unwrap();
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(
            entry.join(CACHE_META_FILENAME),
            r#"{"commit_sha":"0123456789abcdef","fetched_at":"2000-01-01T00:00:00Z","source_url":""}"#,
        )
        .unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            cache
                .fetch_registry_url(url, UpdateLevel::None)
                .await
                .unwrap();
            assert!(!root.join("git-called").exists(), "git ran under None");
            let cancelled = tokio::time::timeout(
                std::time::Duration::from_secs(1),
                cache.fetch_registry_url(url, UpdateLevel::Check),
            )
            .await;
            assert!(cancelled.is_err(), "the clone should still be hanging");
        });
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let bin = root.path().join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::write(
        bin.join("git"),
        format!(
            "#!/bin/sh\n: > \"${CHILD_ROOT}/git-called\"\ncase \"$1\" in\nls-remote) echo '1111111111111111111111111111111111111111 HEAD' ;;\n*) sleep 30 & echo $! > \"${CHILD_ROOT}/helper-pid\"; wait ;;\nesac\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();

    let status = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "automatic_refresh_runs_no_git_under_none_and_cancels_a_hung_clone_cleanly",
            "--nocapture",
        ])
        .env(CHILD_ROOT, root.path())
        .env(
            "PATH",
            std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                .unwrap(),
        )
        .status()
        .unwrap();

    assert!(status.success());
    let helper: libc::pid_t = std::fs::read_to_string(root.path().join("helper-pid"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
    while unsafe { libc::kill(helper, 0) } == 0 && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    assert_eq!(
        unsafe { libc::kill(helper, 0) },
        -1,
        "a process the cancelled clone started is still running"
    );
    let left: Vec<_> = std::fs::read_dir(root.path().join("cache"))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.is_dir())
        .collect();
    assert_eq!(left.len(), 1, "the cancelled clone left {left:?} behind");
    assert!(
        std::fs::read_to_string(left[0].join(CACHE_META_FILENAME))
            .unwrap()
            .contains("0123456789abcdef"),
        "the cached entry changed"
    );
}

#[test]
fn registry_git_ignores_the_repository_its_cache_is_in() {
    const CHILD_URL: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_URL";
    const CHILD_CACHE: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_CACHE";

    if let (Some(url), Some(cache)) = (std::env::var_os(CHILD_URL), std::env::var_os(CHILD_CACHE)) {
        let cache = GitCacheManager::from_cache_dir(Path::new(&cache));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let entry = runtime
            .block_on(cache.fetch_registry_url(&url.to_string_lossy(), UpdateLevel::Check))
            .unwrap();
        assert_eq!(skill(&entry), "first");
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let project = root.path().join("project");
    std::fs::create_dir_all(&project).unwrap();
    remote.git_in(&project, &["init", "--quiet"]);
    remote.git_in(
        &project,
        &["config", "url.file:///nonexistent/.insteadOf", &remote.url],
    );
    let fetch_into = |cache: &Path| {
        Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "registry_git_ignores_the_repository_its_cache_is_in",
                "--nocapture",
            ])
            .current_dir(&project)
            .env(CHILD_URL, &remote.url)
            .env(CHILD_CACHE, cache)
            .status()
            .unwrap()
    };

    assert!(fetch_into(&project.join("cache")).success());

    #[cfg(unix)]
    {
        let linked = root.path().join("linked-cache");
        std::fs::create_dir_all(project.join("linked")).unwrap();
        std::os::unix::fs::symlink(project.join("linked"), &linked).unwrap();
        assert!(fetch_into(&linked).success());
    }
}

#[test]
fn a_refresh_waits_until_no_other_process_reads_the_entry() {
    const CHILD_ROOT: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_READER";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let url = std::fs::read_to_string(root.join("url")).unwrap();
        let cache = GitCacheManager::from_cache_dir(&root.join("cache"));
        let entry = runtime
            .block_on(cache.fetch_registry_url(&url, UpdateLevel::None))
            .unwrap();
        hold(&entry);
        assert_eq!(skill(&entry), "first");
        std::fs::write(root.join("reading"), "").unwrap();
        wait_for(&root.join("release"));
        assert_eq!(
            skill(&entry),
            "first",
            "the entry changed while it was read"
        );
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
    runtime
        .block_on(cache.fetch_registry_url(&remote.url, UpdateLevel::Fetch))
        .unwrap();
    std::fs::write(root.path().join("url"), &remote.url).unwrap();
    let mut reader = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_refresh_waits_until_no_other_process_reads_the_entry",
            "--nocapture",
        ])
        .env(CHILD_ROOT, root.path())
        .spawn()
        .unwrap();
    wait_for(&root.path().join("reading"));

    remote.commit("second");
    let kept = runtime
        .block_on(cache.fetch_registry_url(&remote.url, UpdateLevel::Check))
        .unwrap();
    assert_eq!(skill(&kept), "first");

    std::fs::write(root.path().join("release"), "").unwrap();
    assert!(reader.wait().unwrap().success());
    let replaced = runtime
        .block_on(cache.fetch_registry_url(&remote.url, UpdateLevel::Check))
        .unwrap();
    assert_eq!(skill(&replaced), "second");
}

#[cfg(unix)]
#[test]
fn an_interrupted_refresh_stops_git_and_keeps_the_cached_entry() {
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    const CHILD_ROOT: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_INTERRUPTED";
    const URL: &str = "https://gitlab.example.com/team/plugins.git";

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        unsafe { libc::signal(libc::SIGINT, libc::SIG_DFL) };
        let cache = GitCacheManager::from_cache_dir(&PathBuf::from(root).join("cache"));
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let _ = runtime.block_on(cache.fetch_registry_url(URL, UpdateLevel::Fetch));
        panic!("the refresh was not interrupted");
    }

    for signal in [libc::SIGTERM, libc::SIGINT] {
        let root = tempfile::tempdir().unwrap();
        let bin = root.path().join("bin");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::write(
            bin.join("git"),
            format!(
                "#!/bin/sh\necho $$ > \"${CHILD_ROOT}/git-pid\"\nsleep 30 & echo $! > \"${CHILD_ROOT}/helper-pid\"\nwait\n"
            ),
        )
        .unwrap();
        std::fs::set_permissions(bin.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
        let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
        let entry = cache.cache_path_for_registry_url(URL).unwrap();
        std::fs::create_dir_all(&entry).unwrap();
        std::fs::write(
            entry.join(CACHE_META_FILENAME),
            r#"{"commit_sha":"0123456789abcdef","fetched_at":"2000-01-01T00:00:00Z","source_url":""}"#,
        )
        .unwrap();

        let mut refresh = Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "an_interrupted_refresh_stops_git_and_keeps_the_cached_entry",
                "--nocapture",
            ])
            .stdin(std::process::Stdio::null())
            .env(CHILD_ROOT, root.path())
            .env(
                "PATH",
                std::env::join_paths([bin.as_path(), Path::new("/usr/bin"), Path::new("/bin")])
                    .unwrap(),
            )
            .spawn()
            .unwrap();
        wait_for(&root.path().join("helper-pid"));
        unsafe { libc::kill(refresh.id() as libc::pid_t, signal) };

        assert_eq!(refresh.wait().unwrap().signal(), Some(signal));
        for file in ["git-pid", "helper-pid"] {
            let pid: libc::pid_t = std::fs::read_to_string(root.path().join(file))
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
            while unsafe { libc::kill(pid, 0) } == 0 && std::time::Instant::now() < deadline {
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
            assert_eq!(
                unsafe { libc::kill(pid, 0) },
                -1,
                "{file} survived {signal}"
            );
        }
        assert!(meta(&entry).commit_sha.starts_with("0123456789abcdef"));
        assert_eq!(staging_dirs(&root.path().join("cache")).len(), 1);

        let remote = Remote::new(root.path(), "first");
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(cache.fetch_registry_url(&remote.url, UpdateLevel::Fetch))
            .unwrap();
        assert!(staging_dirs(&root.path().join("cache")).is_empty());
    }
}

#[test]
fn a_reader_arriving_during_a_swap_holds_the_entry_it_then_finds() {
    const CHILD_ROOT: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_LATE_READER";
    const URL: &str = "https://gitlab.example.com/team/plugins.git";

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        hold(
            &GitCacheManager::from_cache_dir(&root.join("cache"))
                .cache_path_for_registry_url(URL)
                .unwrap(),
        );
        std::fs::write(root.join("holding"), "").unwrap();
        wait_for(&root.join("release"));
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let entry = GitCacheManager::from_cache_dir(&root.path().join("cache"))
        .cache_path_for_registry_url(URL)
        .unwrap();
    std::fs::create_dir_all(&entry).unwrap();
    std::fs::write(
        entry.join(CACHE_META_FILENAME),
        r#"{"commit_sha":"0","fetched_at":"2000-01-01T00:00:00Z","source_url":""}"#,
    )
    .unwrap();
    let mut lock_name = entry.file_name().unwrap().to_os_string();
    lock_name.push(".lock");
    let swap = std::fs::File::create(entry.with_file_name(lock_name)).unwrap();
    swap.lock().unwrap();
    let aside = root.path().join("aside");
    std::fs::rename(&entry, &aside).unwrap();

    let mut reader = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "a_reader_arriving_during_a_swap_holds_the_entry_it_then_finds",
            "--nocapture",
        ])
        .env(CHILD_ROOT, root.path())
        .spawn()
        .unwrap();
    std::thread::sleep(std::time::Duration::from_millis(500));
    std::fs::rename(&aside, &entry).unwrap();
    swap.unlock().unwrap();
    wait_for(&root.path().join("holding"));

    let replaced = swap.try_lock();
    std::fs::write(root.path().join("release"), "").unwrap();
    assert!(reader.wait().unwrap().success());
    assert!(
        replaced.is_err(),
        "a reader that asked during the swap does not hold the entry"
    );
}

#[test]
fn two_processes_refreshing_together_do_not_hold_each_other_back() {
    const CHILD_ROOT: &str = "SYMPOSIUM_GIT_REGISTRY_TEST_TWIN";
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    if let Some(root) = std::env::var_os(CHILD_ROOT) {
        let root = PathBuf::from(root);
        let url = std::fs::read_to_string(root.join("url")).unwrap();
        let cache = GitCacheManager::from_cache_dir(&root.join("cache"));
        hold(&cache.cache_path_for_registry_url(&url).unwrap());
        std::fs::write(root.join("looked"), "").unwrap();
        wait_for(&root.join("refresh"));
        let entry = runtime
            .block_on(cache.fetch_registry_url(&url, UpdateLevel::Check))
            .unwrap();
        std::fs::write(root.join("refreshed"), skill(&entry)).unwrap();
        return;
    }

    let root = tempfile::tempdir().unwrap();
    let remote = Remote::new(root.path(), "first");
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));
    runtime
        .block_on(cache.fetch_registry_url(&remote.url, UpdateLevel::Fetch))
        .unwrap();
    std::fs::write(root.path().join("url"), &remote.url).unwrap();
    let mut twin = Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "two_processes_refreshing_together_do_not_hold_each_other_back",
            "--nocapture",
        ])
        .env(CHILD_ROOT, root.path())
        .spawn()
        .unwrap();
    wait_for(&root.path().join("looked"));
    hold(&cache.cache_path_for_registry_url(&remote.url).unwrap());
    remote.commit("second");

    std::fs::write(root.path().join("refresh"), "").unwrap();
    let entry = runtime
        .block_on(cache.fetch_registry_url(&remote.url, UpdateLevel::Check))
        .unwrap();
    assert!(twin.wait().unwrap().success());
    let refreshed = [
        skill(&entry),
        std::fs::read_to_string(root.path().join("refreshed")).unwrap(),
    ];
    assert!(
        refreshed.contains(&"second".to_string()),
        "neither refresh landed: {refreshed:?}"
    );
}

#[tokio::test]
async fn a_refresh_removes_only_staging_no_live_refresh_holds() {
    let root = tempfile::tempdir().unwrap();
    let cache_dir = root.path().join("cache");
    let abandoned = cache_dir.join(".tmpabandoned");
    std::fs::create_dir_all(&abandoned).unwrap();
    std::fs::write(abandoned.join(".lock"), "").unwrap();
    let live = cache_dir.join(".tmplive");
    std::fs::create_dir_all(&live).unwrap();
    let held = std::fs::File::create(live.join(".lock")).unwrap();
    held.lock().unwrap();
    let remote = Remote::new(root.path(), "first");

    GitCacheManager::from_cache_dir(&cache_dir)
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();

    assert_eq!(staging_dirs(&cache_dir), vec![live]);
}

#[cfg(unix)]
#[tokio::test]
async fn a_repository_cannot_supply_the_cache_metadata_file() {
    let root = tempfile::tempdir().unwrap();
    let sentinel = root.path().join("sentinel");
    std::fs::write(&sentinel, "untouched").unwrap();
    let remote = Remote::new(root.path(), "first");
    std::os::unix::fs::symlink(&sentinel, remote.dir.join(CACHE_META_FILENAME)).unwrap();
    remote.git(&["add", CACHE_META_FILENAME]);
    remote.git(&["commit", "--quiet", "-m", "link"]);
    let cache = GitCacheManager::from_cache_dir(&root.path().join("cache"));

    let entry = cache
        .fetch_registry_url(&remote.url, UpdateLevel::Fetch)
        .await
        .unwrap();

    assert_eq!(std::fs::read_to_string(&sentinel).unwrap(), "untouched");
    assert_eq!(meta(&entry).commit_sha, remote.head());
}

struct Remote {
    dir: PathBuf,
    url: String,
    global_config: PathBuf,
}

impl Remote {
    fn new(root: &Path, content: &str) -> Self {
        let dir = root.join("remote");
        std::fs::create_dir_all(&dir).unwrap();
        let global_config = root.join("gitconfig");
        std::fs::write(&global_config, "").unwrap();
        let path = dir.to_string_lossy().replace('\\', "/");
        let url = if path.starts_with('/') {
            format!("file://{path}")
        } else {
            format!("file:///{path}")
        };
        let remote = Self {
            dir,
            url,
            global_config,
        };
        remote.git(&["init", "--quiet", "--initial-branch=main"]);
        remote.commit(content);
        remote
    }

    fn commit(&self, content: &str) {
        std::fs::create_dir_all(self.dir.join("skills/example")).unwrap();
        std::fs::write(self.dir.join("skills/example/SKILL.md"), content).unwrap();
        self.git(&["add", "."]);
        self.git(&["commit", "--quiet", "-m", content]);
    }

    fn head(&self) -> String {
        self.git(&["rev-parse", "HEAD"])
    }

    fn git(&self, args: &[&str]) -> String {
        self.git_in(&self.dir, args)
    }

    fn git_in(&self, dir: &Path, args: &[&str]) -> String {
        let mut command = Command::new("git");
        for name in REPOSITORY_ENV {
            command.env_remove(name);
        }
        let output = command
            .env("GIT_CONFIG_NOSYSTEM", "1")
            .env("GIT_CONFIG_GLOBAL", &self.global_config)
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
}

fn skill(entry: &Path) -> String {
    std::fs::read_to_string(entry.join("skills/example/SKILL.md")).unwrap()
}

fn meta(entry: &Path) -> PluginCacheMeta {
    serde_json::from_str(&std::fs::read_to_string(entry.join(CACHE_META_FILENAME)).unwrap())
        .unwrap()
}

fn wait_for(path: &Path) {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !path.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "{} never appeared",
            path.display()
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn staging_dirs(cache: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(cache)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with(".tmp")
        })
        .collect()
}
