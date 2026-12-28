"""Exercise npm with local packages after building symposium and symposium-testlib."""

import argparse
import io
import json
import os
from pathlib import Path
import shutil
import subprocess
import tarfile
from tempfile import TemporaryDirectory


def run(*args, **kwargs):
    result = subprocess.run(args, text=True, capture_output=True, timeout=90, **kwargs)
    if result.returncode:
        raise RuntimeError(f"{args}\n{result.stdout}\n{result.stderr}")
    return result.stdout


def rpc(start, *requests, args=(), cache=None):
    init = dict(protocol_version=1, workspace=str(start))
    if cache:
        init["cache_dir"] = str(cache)
    wire = "".join(json.dumps(dict(jsonrpc="2.0", id=i, method=m, params=p)) + "\n"
                   for i, (m, p) in enumerate([("initialize", init), *requests]))
    lines = run(pm, *args, input=wire, cwd=start).splitlines()
    return [json.loads(line) for line in lines[1:]]


def discover(start, error=None):
    info, deps = rpc(start, ("project_info", {}), ("list_deps", {}))
    if error:
        assert error in deps["error"]["message"], deps
        return
    packages = deps["result"]["deps"]
    assert all(d["pm"] == "npm" for d in packages)
    return info["result"]["project"], sorted((d["name"], d["version"]) for d in packages)


def package(name, version, files=None, **fields):
    data = io.BytesIO()
    with tarfile.open(fileobj=data, mode="w:gz") as tar:
        manifest = json.dumps(dict(name=name, version=version, **fields))
        for path, content in {"package.json": manifest, **(files or {})}.items():
            entry = tarfile.TarInfo("package/" + path)
            entry.size = len(content.encode())
            tar.addfile(entry, io.BytesIO(content.encode()))
    return data.getvalue()


def write(path, **fields):
    path.mkdir(parents=True, exist_ok=True)
    (path / "package.json").write_text(json.dumps(fields))


def sync(start, config, *args, use=(), check=False):
    config.mkdir(exist_ok=True)
    (config / "config.toml").write_text(f"""auto-update = "off"
hook-scope = "project"
[[agent]]
name = "codex"
[defaults]
symposium-recommendations = false
[[package-manager]]
name = "npm"
command = {json.dumps(str(pm))}
args = {json.dumps(args)}
[plugins]
auto-enable = {json.dumps(use)}
""")
    return dict(json.loads(run(test_sync, config, *(["--check"] if check else []),
                               cwd=start, env=dict(os.environ, CARGO_NET_OFFLINE="true"))))


def fixture(root):
    assert not discover(root)[1]
    write(root, packageManager="yarn@4.0.0", workspaces=["packages/**"])
    assert not discover(root)[0].get("root")
    write(root, name="app", version="1.0.0")
    assert Path(discover(root)[0]["root"]) == root
    client = root / "packages/client"
    lib = root / "packages/lib"
    # A wildcard must not turn hidden caches into workspace plugins.
    write(root / "packages/.cache", name="cache", version="1.0.0")
    # An optional dependency overrides a regular one in npm's lock.
    write(root, name="app", version="1.0.0", workspaces=["packages/*"],
          dependencies={"@org/ui": "file:ui.tgz"}, optionalDependencies={"@org/ui": "file:ui.tgz"})
    write(client, name="client", version="1.0.0", dependencies={"lib": "*"},
          devDependencies={"tools": "file:../../tools.tgz"})
    write(lib, name="lib", version="1.0.0")
    (root / "ui.tgz").write_bytes(package("@org/ui", "1.2.3"))
    (root / "tools.tgz").write_bytes(package("tools", "2.0.0"))
    discover(client, "missing npm lockfile")
    run(shutil.which("npm"), "install", "--offline", "--no-audit", "--no-fund",
        "--ignore-scripts", "--cache", root / "cache", cwd=root)
    lock = root / "package-lock.json"
    before = lock.read_bytes()
    # npm hoists tools but it is still a direct dependency of the member.
    # A workspace link, on the other hand, must not trigger package consent.
    for start in (root, client):
        info, deps = discover(start)
        assert Path(info["root"]) == root
        assert set(map(Path, info["local_packages"])) == {root, client, lib}
        assert {lock, client / "package.json", root / "packages"} <= set(map(Path, info["inputs"]))
        assert deps == [("@org/ui", "1.2.3"), ("tools", "2.0.0")], deps
    config = root / "config"
    for name, predicate in {"frontend": "depends-on(npm:@org/ui^1)", "wrong": "depends-on(npm:ui)",
                            "npm-guide": "project(npm)"}.items():
        folder = config / "plugins" / name
        folder.mkdir(parents=True)
        (folder / "Symposium.toml").write_text(f'name = "{name}"\npredicates = ["{predicate}"]\n')
    states = sync(client, config)
    assert states["frontend"] == states["npm-guide"] == "active", states
    assert states["wrong"] == "dormant", states
    assert lock.read_bytes() == before

    # A nested version shadows the root installation for that member.
    # Only declared dependencies count, even if a transitive is hoisted.
    tree = json.loads(before)
    tree["lockfileVersion"] = 2
    tree["packages"]["packages/client/node_modules/tools"] = {"version": "2.1.0"}
    tree["packages"]["node_modules/indirect"] = {"version": "1.0.0"}
    (root / "npm-shrinkwrap.json").write_text(json.dumps(tree))
    assert discover(client)[1] == [("@org/ui", "1.2.3"), ("tools", "2.1.0")]
    write(client, name="client", dependencies={"lib": "*"})
    discover(client, "stale")


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path("target/debug"))
    options = parser.parse_args()
    suffix = ".exe" if os.name == "nt" else ""
    pm = options.bin_dir.resolve() / ("symposium-pm-npm" + suffix)
    test_sync = options.bin_dir.resolve() / ("symposium-test-sync" + suffix)
    with TemporaryDirectory() as tmp:
        fixture(Path(tmp).resolve())
