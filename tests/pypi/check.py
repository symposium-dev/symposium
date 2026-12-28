"""Exercise the real Python PM and registry selection with uv and pip.

Run after cargo build --bins -p symposium -p symposium-testlib.
Pass --corpus DIR --prepare with Python 3.12 to clone pinned projects
into DIR and install the Flask dependencies.
Omit --prepare to rerun against existing checkouts offline.
"""

import argparse
import hashlib
import io
from http.server import BaseHTTPRequestHandler, HTTPServer
import json
import os
from pathlib import Path
import subprocess
import sys
import tarfile
from threading import Thread
from tempfile import TemporaryDirectory
from zipfile import ZipFile, ZipInfo


def run(*args, **kwargs):
    result = subprocess.run(args, text=True, capture_output=True, timeout=300, **kwargs)
    if result.returncode:
        raise RuntimeError(f"{args}\n{result.stdout}\n{result.stderr}")
    return result.stdout


def rpc(start, args, *requests, env=None, cache=None):
    init = dict(protocol_version=1, workspace=str(start))
    if cache:
        init["cache_dir"] = str(cache)
    requests = [("initialize", init), *requests]
    wire = "".join(
        json.dumps(dict(jsonrpc="2.0", id=i, method=m, params=p)) + "\n"
        for i, (m, p) in enumerate(requests)
    )
    replies = run(pm, *args, input=wire, cwd=start, env=env)
    return [json.loads(line) for line in replies.splitlines()[1:]]


def discover(start, *args, error=None, env=None):
    info, deps = rpc(start, args, ("project_info", {}), ("list_deps", {}), env=env)
    if error:
        assert error in deps["error"]["message"], deps
        return
    assert "result" in deps, deps
    packages = deps["result"]["deps"]
    assert all(d["pm"] == "pypi" for d in packages)
    return info["result"]["project"], {d["name"]: d["version"] for d in packages}


# These plugins are independent of the contents of the public registry.
plugins = {
    "python-guidance": 'predicates = ["project(pypi)"]',
    "rust-guidance": 'predicates = ["project(cargo)"]',
    "demo-guidance": 'depends-on = ["pypi:Demo.Name>=2,<3"]',
    "test-guidance": 'depends-on = ["pypi:testtool==3.0"]',
    "transitive-guidance": 'depends-on = ["pypi:indirect"]',
    "fastapi-guidance": 'depends-on = ["pypi:fastapi"]',
    "pydantic-guidance": 'depends-on = ["pypi:pydantic>=2,<3"]',
    "pytest-guidance": 'depends-on = ["pypi:pytest"]',
}


def sync(root, start, expected, *args, consent="", states=None):
    with TemporaryDirectory() as config:
        for name, predicate in plugins.items():
            plugin = Path(config) / "plugins" / name
            skill_dir = plugin / "skills" / name
            skill_dir.mkdir(parents=True)
            (plugin / "Symposium.toml").write_text(f'name = "{name}"\n{predicate}\n[[skills]]\nsource.path = "skills"\n')
            (skill_dir / "SKILL.md").write_text(skill(name))
        (Path(config) / "config.toml").write_text(f"""auto-update = "off"
hook-scope = "project"
[[agent]]
name = "codex"
[defaults]
symposium-recommendations = false
[[package-manager]]
name = "pypi"
command = {json.dumps(str(pm))}
args = {json.dumps(args)}
[plugins]
{consent}
""")
        # Keep global hook cleanup inside the fixture on every platform.
        env = dict(os.environ, CARGO_NET_OFFLINE="true")
        status = dict(json.loads(run(test_sync, config, cwd=start, env=env)))
        active = {name for name, state in status.items() if state == "active"}
        assert active.intersection(plugins) == set(expected), (status, expected)
        skills = root / ".agents/skills"
        installed = {name for name in plugins if (skills / name / "SKILL.md").is_file()}
        assert installed == set(expected), (installed, expected, list(skills.glob("*")))
        for name, state in (states or {}).items():
            assert status.get(name) == state, (name, state, status)
            assert (skills / name / "SKILL.md").is_file() == (state == "active"), list(skills.glob("*"))


def skill(name):
    return f"---\nname: {name}\ndescription: Example\n---\nExample\n"


def wheel(directory, name, version, requires="", plugin=None, editable=False):
    stem = f"{name}-{version}"
    info = f"{stem}.dist-info"
    with ZipFile(directory / f"{stem}-py3-none-any.whl", "w") as archive:
        archive.writestr(f"{info}/WHEEL", "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n")
        metadata = f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n{requires}\n"
        archive.writestr(f"{info}/METADATA", metadata)
        if editable:
            # The source metadata visible through a setuptools .pth file
            # belongs to this installation, so resolution is unambiguous.
            egg = directory / "src" / f"{name}.egg-info"
            egg.mkdir(parents=True)
            (egg / "PKG-INFO").write_text(metadata)
            archive.writestr(f"{name}.pth", f"{directory / 'src'}\n")
        if plugin:
            archive.writestr(f"{info}/symposium/skills/{plugin}/SKILL.md", skill(plugin))
        record = f"{info}/RECORD"
        archive.writestr(record, "".join(f"{f},,\n" for f in [*archive.namelist(), record]))


def fixture(root):
    wheels = root / "wheels"
    wheels.mkdir()
    wheel(wheels, "demo_name", "2.1", "Requires-Dist: indirect", plugin="demo-name")
    wheel(wheels, "indirect", "1.0", plugin="indirect")
    wheel(wheels, "optional", "1.2")
    wheel(wheels, "testtool", "3.0")
    run(sys.executable, "-m", "venv", "--without-pip", ".venv", cwd=root)
    run(sys.executable, "-m", "pip", "--python", ".venv", "install", "--no-index",
        "--find-links", wheels, "demo-name", cwd=root)
    # A venv symlink must not make a wheel's own files appear external.
    if os.name != "nt":
        (root / ".venv").rename(root / "environment")
        (root / ".venv").symlink_to(root / "environment")
    (root / "requirements.txt").write_text("-r deps.in\n-c constraints.txt\n")
    (root / "deps.in").write_text("Demo_Name>=1\nabsent ; python_version < '3'\n")
    constraint = root / "constraints.txt"
    constraint.write_text("demo-name<3\nindirect==1.0\n")
    # A tooling-only pyproject must not hide requirements.txt. Installed
    # transitive packages and constraints alone never select recommendations.
    manifest = root / "pyproject.toml"
    manifest.write_text("[tool.ruff]\n")
    info, deps = discover(root)
    assert deps == {"demo-name": "2.1"}, deps
    assert constraint in map(Path, info["inputs"])
    metadata, = (Path(p) for p in info["inputs"] if Path(p).name == "METADATA")
    payload = metadata.resolve().parent / "symposium"
    assert payload / "skills/demo-name/SKILL.md" in map(Path, info["inputs"])
    # Even an installed plugin needs consent. A disable wins across
    # spellings, and a transitive dependency is never offered.
    expected = ["python-guidance", "demo-guidance"]
    sync(root, root, expected, states={"demo-name": "candidate", "indirect": None})
    sync(root, root, expected, consent='auto-enable = ["Demo_Name"]',
         states={"demo-name": "active", "indirect": None})
    sync(root, root, expected, consent='auto-enable = ["*"]\ndisable = ["Demo.Name"]',
         states={"demo-name": "declined", "indirect": None})
    constraint.write_text("demo-name<2\n")
    discover(root, error="does not satisfy")
    (root / "requirements.txt").unlink()

    # Both members contribute, but their relationship is local. The lock
    # also selects a group and an extra absent from the installed environment.
    manifest.write_text("""[tool.uv]
no-index = true
find-links = ["wheels"]
[tool.uv.workspace]
members = ["packages/*"]
[dependency-groups]
dev = ["testtool"]
""")
    for name in ("client", "server"):
        member = root / "packages" / name
        member.mkdir(parents=True)
        body = f'[project]\nname = "{name}"\nversion = "1"\nrequires-python = ">=3.10"\n'
        if name == "client":
            body += 'dependencies = ["server[web]"]\n[tool.uv.sources]\nserver = {workspace = true}\n'
        else:
            body += 'dependencies = ["demo-name"]\n[project.optional-dependencies]\nweb = ["optional"]\nextra = ["indirect"]\n'
        (member / "pyproject.toml").write_text(body)
    run("uv", "lock", "--offline", "--no-python-downloads", cwd=root)
    lock = root / "uv.lock"
    before = lock.read_bytes()
    start = root / "packages/client"
    info, deps = discover(start, "--extra", "extra")
    assert Path(info["root"]) == root
    assert root / "packages" in map(Path, info["inputs"])
    assert deps == {"demo-name": "2.1", "optional": "1.2", "testtool": "3.0", "indirect": "1.0"}, deps
    # An enclosing uv invocation can point at a different valid lock.
    # Only the discovered workspace determines which version to report.
    other = root / "other"
    other.mkdir()
    wheel(wheels, "demo_name", "2.2", plugin="wrong-version")
    (other / "pyproject.toml").write_text("""[project]
name = "other"
version = "1"
requires-python = ">=3.10"
dependencies = ["demo-name==2.2"]
[tool.uv]
no-index = true
find-links = ["../wheels"]
""")
    run("uv", "lock", "--offline", "--no-python-downloads", cwd=other)
    redirected = dict(os.environ, UV_PROJECT=str(other), UV_WORKING_DIR=str(other))
    assert discover(root, "--no-default-groups", env=redirected)[1] == {
        "demo-name": "2.1", "optional": "1.2"
    }
    expected = ["python-guidance", "demo-guidance", "test-guidance"]
    scoped = 'use = [{name = "demo-name", workspace = ' + json.dumps(str(root)) + '}]'
    sync(root, start, expected, consent=scoped, states={"demo-name": "active"})
    # A malformed manifest must not hide other dependency plugins or
    # contribute partial content from the broken one.
    broken = payload / "Symposium.toml"
    broken.write_text("[broken")
    ids = [dict(pm="pypi", name=name, version=version) for name, version in deps.items()]
    listing, = rpc(start, ("--extra", "extra"), ("active_plugins", {"deps": ids}))
    result = listing["result"]
    assert [p["id"]["name"] for p in result["plugins"]] == ["indirect"], result
    assert "demo-name" in result["errors"][0]
    broken.unlink()
    # A matching installation without a plugin is authoritative even
    # when the wheelhouse contains guidance for the same version.
    payload.rename(payload.with_name("no-plugin"))
    sync(root, start, expected, states={"demo-name": None})
    # Neither a missing payload nor a mismatched requirement may send
    # this dependency's name to the public registry, even during an update.
    dep = dict(pm="pypi", name="demo-name", version="*")
    search, missing, mismatch = rpc(start, ("--registry", "http://127.0.0.1:0"),
        ("search", {"query": "Demo.Name"}),
        ("load_plugin", dict(id=dep, update="check")),
        ("load_plugin", dict(id=dict(dep, version=">=3"), update="check")))
    for reply in (search, missing, mismatch):
        assert reply["result"]["plugins"] == [], reply
    payload.with_name("no-plugin").rename(payload)

    # A direct install or a different version cannot supply a locked
    # index package's plugin. The locked wheel must still work offline.
    run(sys.executable, "-m", "pip", "--python", ".venv", "install", "--no-index",
        "--force-reinstall", "--no-deps", wheels / "demo_name-2.1-py3-none-any.whl", cwd=root)
    broken.write_text("[wrong-source")
    sync(root, start, expected, consent=scoped, states={"demo-name": "active"})
    broken.unlink()
    run(sys.executable, "-m", "pip", "--python", ".venv", "install", "--no-index",
        "--find-links", wheels, "demo-name==2.2", cwd=root)
    sync(root, start, expected, consent=scoped, states={"demo-name": "active"})
    assert wheels / "demo_name-2.1-py3-none-any.whl" in map(Path, discover(start)[0]["inputs"])
    # A partial install cannot invalidate the lock.
    stale = metadata.parent.with_name("demo_name-2.2.dist-info") / "METADATA"
    stale.write_bytes(b"\xff")
    info, deps = discover(start)
    assert deps["demo-name"] == "2.1"
    assert stale in map(Path, info["inputs"])
    manifest.write_text(manifest.read_text().replace('["testtool"]', '["optional"]'))
    discover(start, "--no-default-groups", error="uv lock")
    assert lock.read_bytes() == before


def local_sources(root):
    # One source tree supplies the same plugin through an installed
    # editable and a uv directory dependency, alongside a Cargo project.
    dep = root / "local library"
    skill_dir = dep / "guides/local-lib"
    skill_dir.mkdir(parents=True)
    (skill_dir / "SKILL.md").write_text(skill("local-lib"))
    (dep / "Symposium.toml").write_text('description = "from file"\n')
    (dep / "pyproject.toml").write_text("""[project]
name = "local_lib"
version = "1.2"
[tool.symposium]
description = "from metadata"
[[tool.symposium.skills]]
source.path = "guides"
[build-system]
requires = []
build-backend = "backend"
backend-path = ["."]
""")
    # Let pip write the editable origin without requiring a build tool
    # or putting any plugin content in the wheel.
    wheel(dep, "local_lib", "1.2", editable=True)
    (dep / "backend.py").write_text("""from pathlib import Path
import shutil

def build_editable(wheel_directory, config_settings=None, metadata_directory=None):
    wheel = next(Path(__file__).parent.glob("*.whl"))
    shutil.copy(wheel, wheel_directory)
    return wheel.name
""")
    (root / "Cargo.toml").write_text('[package]\nname = "example"\nversion = "0.1.0"\n')
    (root / "src").mkdir()
    (root / "src/lib.rs").touch()
    manifest = root / "pyproject.toml"
    manifest.write_text("""[project]
name = "example"
version = "0.1.0"
requires-python = ">=3.10"
dependencies = ["local-lib"]
""")
    run(sys.executable, "-m", "venv", "--without-pip", ".venv", cwd=root)
    run(sys.executable, "-m", "pip", "--python", ".venv", "install", "--no-build-isolation",
        "--no-index", "--editable", dep, cwd=root)
    expected = ["python-guidance", "rust-guidance"]
    sync(root, root, expected, consent='auto-enable = ["local-lib"]', states={"local-lib": "active"})
    manifest.write_text(manifest.read_text() + '[tool.uv.sources]\nlocal-lib = { path = "local library" }\n')
    run("uv", "lock", "--offline", "--no-python-downloads", cwd=root)
    # uv may omit a directory version from the export. Its metadata is
    # sufficient even when there is no installed distribution.
    (root / ".venv").rename(root / "old-venv")
    info, deps = discover(root)
    assert deps == {"local-lib": "1.2"}, deps
    assert dep / "Symposium.toml" in map(Path, info["inputs"])
    assert skill_dir / "SKILL.md" in map(Path, info["inputs"])
    sync(root, root, expected, states={"local-lib": "candidate"})
    sync(root, root, expected, consent='auto-enable = ["local-lib"]', states={"local-lib": "active"})
    package = dict(pm="pypi", name="Local.Lib", version=">=1,<2")
    match, mismatch = rpc(root, (), ("load_plugin", {"id": package}),
                         ("load_plugin", {"id": dict(package, version="2.0")}))
    plugin, = match["result"]["plugins"]
    assert Path(plugin["root"]) == dep
    assert plugin["manifest"]["description"] == "from file"
    assert mismatch["result"]["plugins"] == []


def artifacts(root):
    """Serve the PyPI JSON API and its archives entirely on loopback."""
    requests = []
    responses = {}

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self):
            requests.append(self.path)
            if self.path not in responses:
                self.send_error(503)
                return
            self.send_response(200)
            self.end_headers()
            self.wfile.write(responses[self.path])

        def log_message(self, *_):
            pass

    with HTTPServer(("127.0.0.1", 0), Handler) as server:
        thread = Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            check_registry(root, f"http://127.0.0.1:{server.server_port}", requests, responses)
        finally:
            server.shutdown()
            thread.join()


def check_registry(root, url, requests, responses):
    (root / "pyproject.toml").write_text('[project]\nname = "private"\n')
    cache = root / "cache"
    package = dict(pm="pypi", name="Demo.Name", version=">=1,<2")
    index = "/pypi/demo-name/json"

    def call(method, **params):
        reply, = rpc(root, ["--registry", url], (method, params), cache=cache)
        return reply

    def publish(path, data):
        responses[path] = data
        return dict(url=url + path, digests=dict(sha256=hashlib.sha256(data).hexdigest()))

    def release(version, file):
        responses[index] = json.dumps({"releases": {version: [file]}}).encode()

    wheel(root, "demo_name", "1.10", plugin="fetched")
    path = next(root.glob("*.whl"))
    good = publish("/" + path.name, path.read_bytes())
    responses[index] = json.dumps({"releases": {
        "1.9": [good], "1.10": [good], "1.11": [dict(good, yanked=True)],
        "1.12rc1": [good], "2.0": [dict(good, url=url + "/native-cp313-linux.whl")],
    }}).encode()
    # Cache misses, project names and failed requirements cannot trigger
    # a public lookup through an offline or a reserved-name request.
    assert call("load_plugin", id=package)["result"]["plugins"] == []
    assert call("search", query="Private")["result"]["plugins"] == []
    assert call("load_plugin", id=dict(package, name="private"), update="check")["result"]["plugins"] == []
    assert requests == [], requests
    hit, = call("search", query="DEMO_Name")["result"]["plugins"]
    assert hit["id"]["version"] == "1.10", hit
    assert requests == [index]
    # Excluding one prerelease doesn't opt in to other prereleases.
    stable = dict(package, version=">=1,!=1.11rc1")
    fetched = call("fetch", id=stable, update="check")["result"]
    assert fetched["id"]["version"] == "1.10"
    payload = Path(fetched["root"])
    assert (payload / "skills/fetched/SKILL.md").is_file()
    assert payload.is_relative_to(cache)
    requests.clear()
    plugin, = call("load_plugin", id=package)["result"]["plugins"]
    assert plugin["id"] == fetched["id"] and plugin["root"] == fetched["root"]
    assert requests == []

    # An explicit fetch must repair a cache entry even if its directory remains.
    (payload / "skills/fetched/SKILL.md").unlink()
    assert call("fetch", id=package, update="fetch")["result"] == fetched
    assert (payload / "skills/fetched/SKILL.md").is_file()

    # A failed update must leave the previous verified release usable offline.
    release("1.10", dict(good, digests={"sha256": "0" * 64}))
    assert "SHA-256 mismatch" in call("fetch", id=package, update="fetch")["error"]["message"]
    assert call("fetch", id=package)["result"] == fetched
    wheel(root, "demo_name", "1.11", plugin="invalid")
    bad = root / "demo_name-1.11-py3-none-any.whl"
    with ZipFile(bad, "a") as archive:
        archive.writestr("demo_name-1.11.dist-info/symposium/Symposium.toml", "[invalid")
    release("1.11", publish("/" + bad.name, bad.read_bytes()))
    assert "error" in call("fetch", id=package, update="check")
    assert call("fetch", id=package)["result"] == fetched
    release("1.8", good)
    assert "version mismatch" in call("fetch", id=package, update="check")["error"]["message"]
    for filename, mode in [("../escape", 0o100644), ("link", 0o120777)]:
        stream = io.BytesIO()
        with ZipFile(stream, "w") as archive:
            entry = ZipInfo(filename)
            entry.create_system = 3
            entry.external_attr = mode << 16
            archive.writestr(entry, "outside")
        release("1.10", publish("/bad.zip", stream.getvalue()))
        error = call("fetch", id=package, update="check")["error"]["message"]
        assert "unsafe archive path" in error or "unsupported zip entry" in error, error

    # A registry response cannot direct the PM to open a local file.
    release("1.10", dict(good, url=path.as_uri()))
    assert call("load_plugin", id=package, update="check")["result"]["plugins"] == []

    # A source distribution needs no wheel or build backend. A prerelease
    # is selectable when the caller explicitly includes it.
    stream = io.BytesIO()
    with tarfile.open(fileobj=stream, mode="w:gz") as archive:
        for name, body in [("PKG-INFO", b"Name: Demo_Name\nVersion: 1.12rc1\n"),
                           ("pyproject.toml", b'[tool.symposium]\ndescription = "source"\n'),
                           ("skills/source/SKILL.md", skill("source").encode())]:
            entry = tarfile.TarInfo("demo-1.12rc1/" + name)
            entry.size = len(body)
            archive.addfile(entry, io.BytesIO(body))
    release("1.12rc1", publish("/demo.tar.gz", stream.getvalue()))
    pre = dict(package, version=">=1.12rc1")
    loaded, = call("load_plugin", id=pre, update="check")["result"]["plugins"]
    assert loaded["manifest"]["description"] == "source"

    # A trusted plugin can load a companion by PM and version. An offline
    # sync reuses that same content without contacting the registry.
    release("1.10", good)
    config = root / "config"
    parent = config / "plugins/parent"
    parent.mkdir(parents=True)
    (parent / "Symposium.toml").write_text("""name = "parent"
predicates = ["project(pypi)"]
[[plugins]]
source.package = { pm = "pypi", name = "demo-name", version = ">=1,<2" }
""")
    (config / "config.toml").write_text(f"""auto-update = "off"
hook-scope = "project"
[[agent]]
name = "codex"
[defaults]
symposium-recommendations = false
[[package-manager]]
name = "pypi"
command = {json.dumps(str(pm))}
args = ["--registry", "{url}"]
""")
    installed = root / ".agents/skills/fetched/SKILL.md"
    requests.clear()
    run(test_sync, config, cwd=root)
    assert not installed.exists() and not requests, requests
    run(test_sync, config, "--check", cwd=root)
    assert installed.is_file() and "/" + path.name in requests, requests
    requests.clear()
    run(test_sync, config, cwd=root)
    assert installed.is_file() and not requests, requests

    # Registry outages at session start must not uninstall working skills.
    # A successful refresh that withdraws the only release must retire them,
    # including on the next offline sync.
    del responses[index]
    run(test_sync, config, "--check", cwd=root)
    assert installed.is_file() and index in requests, requests
    release("1.10", dict(good, yanked=True))
    run(test_sync, config, "--check", cwd=root)
    assert not installed.exists()
    requests.clear()
    run(test_sync, config, cwd=root)
    assert not installed.exists() and not requests, requests


def corpus(work, prepare):
    assert sys.version_info[:2] == (3, 12), "the corpus records Python 3.12 expectations"
    for case in json.loads(Path(__file__).with_name("corpus.json").read_text()):
        checkout = work / case["name"]
        if prepare and not checkout.exists():
            run("git", "clone", "--depth", "1", "--branch", case["tag"], case["url"], checkout)
        assert run("git", "rev-parse", "HEAD", cwd=checkout).strip() == case["revision"]
        root = checkout / case["project"]
        args = ["--backend", case["backend"]]
        if prepare and case["backend"] == "pip":
            run(sys.executable, "-m", "venv", "--without-pip", ".venv", cwd=root)
            run(sys.executable, "-m", "pip", "--python", ".venv", "install", "--only-binary=:all:",
                *[f"{k}=={v}" for k, v in case["dependencies"].items()], cwd=root)
        if prepare and (root / "Cargo.toml").exists():
            run("cargo", "metadata", "--format-version", "1", cwd=root)

        def snapshot():
            return {name: (root / name).stat().st_mtime_ns for name in
                    ("pyproject.toml", "uv.lock", ".venv") if (root / name).exists()}

        before = snapshot()
        nested = root / case["nested"]
        for start in (root, nested):
            info, deps = discover(start, *args)
            assert Path(info["root"]) == root, info
            assert deps == case["dependencies"], (case["name"], deps)
        sync(root, nested, case["skills"], *args)
        assert snapshot() == before, "discovery or sync changed Python project inputs"


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--bin-dir", type=Path, default=Path("target/debug"))
    parser.add_argument("--corpus", type=Path)
    parser.add_argument("--prepare", action="store_true")
    options = parser.parse_args()
    suffix = ".exe" if os.name == "nt" else ""
    test_sync = options.bin_dir.resolve() / ("symposium-test-sync" + suffix)
    pm = options.bin_dir.resolve() / ("symposium-pm-pypi" + suffix)
    for var in ("VIRTUAL_ENV", "CONDA_PREFIX", "UV_PROJECT_ENVIRONMENT", "SYMPOSIUM_PYTHON",
                "UV_PROJECT", "UV_WORKING_DIR"):
        os.environ.pop(var, None)
    with TemporaryDirectory() as temp:
        fixture(Path(temp).resolve())
    with TemporaryDirectory() as temp:
        local_sources(Path(temp).resolve())
    with TemporaryDirectory() as temp:
        artifacts(Path(temp).resolve())
    if options.corpus:
        corpus(options.corpus.resolve(), options.prepare)
