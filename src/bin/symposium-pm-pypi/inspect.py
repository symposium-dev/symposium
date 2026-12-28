"""Read distribution metadata without importing application packages."""
import importlib.metadata
import json
import os
import platform
import site
import sys
from pathlib import Path

implementation = sys.implementation.version
implementation_version = '.'.join(map(str, implementation[:3]))
if implementation.releaselevel != 'final':
    implementation_version += implementation.releaselevel[0] + str(implementation.serial)

inputs = [sys.executable, str(Path(sys.prefix) / "pyvenv.cfg")]
distributions = []
# With a uv lock only the marker environment matters. Don't consult
# installed packages, even if a project environment happens to exist.
if sys.argv[1:]:
    inputs.extend(site.getsitepackages())
    for name in sorted(set(sys.argv[1:])):
        for dist in importlib.metadata.distributions(name=name):
            distributions.append(dict(name=dist.metadata["Name"], version=dist.version))
            inputs.append(str(dist.locate_file("")))
            for file in dist.files or ():
                if len(file.parts) == 2 and file.name in ("METADATA", "PKG-INFO"):
                    inputs.append(str(dist.locate_file(file)))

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
