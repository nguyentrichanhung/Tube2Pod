"""Exercise archive builders with paths containing spaces and missing input."""
import os
from pathlib import Path
import subprocess
import sys
import tempfile

repo = Path(__file__).resolve().parent.parent
with tempfile.TemporaryDirectory(prefix='package self check ') as tmp:
    root = Path(tmp)
    binary = root / 'fake binary'
    binary.write_bytes(b'package fixture only')
    out = root / 'output archives'
    if os.name == 'nt':
        command = ['powershell', '-NoProfile', '-NonInteractive', '-File', str(repo / 'deploy/package.ps1')]
        targets = ['x86_64-pc-windows-msvc']
    else:
        command = [str(repo / 'deploy/package.sh')]
        targets = ['x86_64-unknown-linux-gnu', 'aarch64-apple-darwin', 'x86_64-apple-darwin']
    assert subprocess.run(command, capture_output=True).returncode != 0
    for target in targets:
        def invocation(source):
            return command + (['-Target', target, '-Binary', str(source), '-OutDir', str(out)] if os.name == 'nt'
                              else [target, str(source), str(out)])
        assert subprocess.run(invocation(root / 'missing'), capture_output=True).returncode != 0
        subprocess.run(invocation(binary), check=True)
        archive = out / f'tube2pod-{target}.{ "zip" if os.name == "nt" else "tar.gz" }'
        subprocess.run([sys.executable, str(repo / 'tests/package_smoke.py'), str(archive),
                        '--archive-only', '--work-dir', str(root / target)], check=True)

# Full uninstall: systemd script and the Windows data prompt.
uninstall = (repo / 'deploy/uninstall-linux-x86_64.sh').read_text()
assert 'set -eu' in uninstall and '$(id -u)' in uninstall
removed = [line.split('rm -rf', 1)[1].split() for line in uninstall.splitlines()
           if 'rm -rf' in line and not line.lstrip().startswith('#')]
assert removed == [['/opt/tube2pod', '/etc/tube2pod', '/var/lib/tube2pod']], removed
assert 'rm -f /etc/systemd/system/tube2pod.service' in uninstall
assert '|| true' not in uninstall
assert 'uninstall-linux-x86_64.sh' in (repo / 'deploy/install-linux-x86_64.sh').read_text()
assert 'uninstall-linux-x86_64.sh' in (repo / 'deploy/package.sh').read_text()
iss = (repo / 'deploy/installers/tube2pod.iss').read_text()
assert '--uninstall-data --yes' in iss and 'MB_DEFBUTTON2' in iss and 'UninstallSilent' in iss
print('Package script self-check passed')
