"""Read distribution metadata without importing application packages."""
import importlib.metadata
import json
import os
import platform
import re
import site
import sys
from pathlib import Path

implementation = sys.implementation.version
implementation_version = '.'.join(map(str, implementation[:3]))
if implementation.releaselevel != 'final':
    implementation_version += implementation.releaselevel[0] + str(implementation.serial)

inputs = [sys.executable, str(Path(sys.prefix) / "pyvenv.cfg")]


def installed(name, dist):
    # Anchor the payload to the distribution's own metadata directory.
    # RECORD can contain paths outside the distribution, and locate_file("")
    # would return a shared site-packages directory.
    info = getattr(dist, "_path", None)
    if isinstance(info, Path):
        inputs.extend(map(str, (info.parent, info / "METADATA", info / "PKG-INFO")))

    # A broken installation must not prevent reading a uv lock. Keep its
    # metadata in the inputs so repairing it invalidates the snapshot.
    try:
        metadata = dist.metadata
        if not metadata or not metadata.get("Version"):
            return None
        if re.sub(r"[-_.]+", "-", metadata.get("Name", "")).lower() != name:
            return None
        result = dict(name=name, version=metadata["Version"])
    except (OSError, UnicodeError):
        return None

    if not isinstance(info, Path) or info.is_symlink():
        return result
    # A virtualenv can itself live inside the editable checkout. Its
    # installed packages are never the checkout's own source metadata.
    if info.suffix == ".egg-info" and str(info.parent) not in site.getsitepackages():
        result["egg"] = info
    if info.suffix != ".dist-info":
        return result
    direct = info / "direct_url.json"
    payload = info / "symposium"
    inputs.extend(map(str, (direct, payload)))
    if payload.is_dir() and not payload.is_symlink():
        result["payload"] = str(payload.resolve())
    if direct.is_file():
        result["direct"] = True
        try:
            origin = json.loads(direct.read_text(encoding="utf-8"))
            if origin.get("dir_info", {}).get("editable") is True and isinstance(origin.get("url"), str):
                result["editable"] = origin["url"]
        except (OSError, ValueError, AttributeError):
            pass  # Unknown provenance never qualifies as an index install.
    return result


def installations(name):
    matches = [result for dist in importlib.metadata.distributions(name=name)
               if (result := installed(name, dist))]
    # Setuptools can expose the editable source's own .egg-info through
    # a .pth file. Only that copy is redundant, not a second installation.
    editable = {(d["editable"].rstrip("/"), d["version"]) for d in matches if "editable" in d}
    for result in matches:
        egg = result.pop("egg", None)
        if egg and editable and any((p.as_uri(), result["version"]) in editable
                                    for p in egg.resolve().parents):
            continue
        yield result


distributions = []
if sys.argv[1:]:
    inputs.extend(site.getsitepackages())
    for name in sorted(set(sys.argv[1:])):
        distributions.extend(installations(name))

print(json.dumps(dict(
    executable=sys.executable, inputs=inputs, distributions=distributions,
    markers=dict(
        implementation_name=sys.implementation.name,
        implementation_version=implementation_version,
        os_name=os.name, platform_machine=platform.machine(),
        platform_python_implementation=platform.python_implementation(),
        platform_release=platform.release(), platform_system=platform.system(),
        platform_version=platform.version(), python_full_version=platform.python_version(),
        python_version='.'.join(map(str, sys.version_info[:2])), sys_platform=sys.platform,
    ),
)))
