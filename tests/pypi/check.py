"""Exercise the real Python PM and registry selection with uv and pip.

Run after cargo build --bins -p symposium -p symposium-testlib.
Pass --corpus DIR --prepare with Python 3.12 to clone pinned projects
into DIR and install the Flask dependencies.
Omit --prepare to rerun against existing checkouts offline.
"""

import argparse
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory
from zipfile import ZipFile


def run(*args, **kwargs):
    result = subprocess.run(args, text=True, capture_output=True, timeout=300, **kwargs)
    if result.returncode:
        raise RuntimeError(f"{args}\n{result.stdout}\n{result.stderr}")
    return result.stdout


def discover(start, *args, error=None, env=None):
    requests = [
        ("initialize", {"protocol_version": 1, "workspace": str(start)}),
        ("project_info", {}),
        ("list_deps", {}),
    ]
    wire = "".join(
        json.dumps(dict(jsonrpc="2.0", id=i, method=m, params=p)) + "\n"
        for i, (m, p) in enumerate(requests)
    )
    replies = run(pm, *args, input=wire, cwd=start, env=env)
    _, info, deps = map(json.loads, replies.splitlines())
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


def sync(root, start, expected, *args):
    with TemporaryDirectory() as config:
        for name, predicate in plugins.items():
            plugin = Path(config) / "plugins" / name
            skill = plugin / "skills" / name
            skill.mkdir(parents=True)
            (plugin / "Symposium.toml").write_text(f'name = "{name}"\n{predicate}\n[[skills]]\nsource.path = "skills"\n')
            (skill / "SKILL.md").write_text(f"---\nname: {name}\ndescription: Example\n---\nExample\n")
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
""")
        # Keep global hook cleanup inside the fixture on every platform.
        env = dict(os.environ, CARGO_NET_OFFLINE="true")
        active = set(json.loads(run(test_sync, config, cwd=start, env=env)))
        assert active.intersection(plugins) == set(expected), (active, expected)
        skills = root / ".agents/skills"
        installed = {name for name in plugins if (skills / name / "SKILL.md").is_file()}
        assert installed == set(expected), (installed, expected, list(skills.glob("*")))


def wheel(directory, name, version, requires=""):
    stem = f"{name}-{version}"
    info = f"{stem}.dist-info"
    with ZipFile(directory / f"{stem}-py3-none-any.whl", "w") as archive:
        archive.writestr(f"{info}/WHEEL", "Wheel-Version: 1.0\nRoot-Is-Purelib: true\nTag: py3-none-any\n")
        archive.writestr(f"{info}/METADATA", f"Metadata-Version: 2.1\nName: {name}\nVersion: {version}\n{requires}\n")
        archive.writestr(f"{info}/RECORD", "".join(f"{info}/{f},,\n" for f in ("METADATA", "WHEEL", "RECORD")))


def fixture(root):
    wheels = root / "wheels"
    wheels.mkdir()
    wheel(wheels, "demo_name", "2.1", "Requires-Dist: indirect")
    wheel(wheels, "indirect", "1.0")
    wheel(wheels, "optional", "1.2")
    wheel(wheels, "testtool", "3.0")
    run(sys.executable, "-m", "venv", "--without-pip", ".venv", cwd=root)
    run(sys.executable, "-m", "pip", "--python", ".venv", "install", "--no-index",
        "--find-links", wheels, "demo-name", cwd=root)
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
    assert any(Path(p).name == "METADATA" for p in info["inputs"])
    sync(root, root, ["python-guidance", "demo-guidance"])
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
    wheel(wheels, "demo_name", "2.2")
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
    sync(root, start, ["python-guidance", "demo-guidance", "test-guidance"])
    manifest.write_text(manifest.read_text().replace('["testtool"]', '["optional"]'))
    discover(start, "--no-default-groups", error="uv lock")
    assert lock.read_bytes() == before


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
    if options.corpus:
        corpus(options.corpus.resolve(), options.prepare)
