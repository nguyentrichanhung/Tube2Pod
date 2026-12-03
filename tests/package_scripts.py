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
assert 'rm -f /etc/systemd/system/tube2pod.service /etc/systemd/system/multi-user.target.wants/tube2pod.service' in uninstall
assert '|| true' not in uninstall
assert 'uninstall-linux-x86_64.sh' in (repo / 'deploy/install-linux-x86_64.sh').read_text()
assert 'uninstall-linux-x86_64.sh' in (repo / 'deploy/package.sh').read_text()
iss = (repo / 'deploy/installers/tube2pod.iss').read_text()
assert '--uninstall-data --yes' in iss and 'MB_DEFBUTTON2' in iss and 'UninstallSilent' in iss

def run_uninstall_script(show_states, show_fails=False):
    """Run the systemd uninstall script with fake system commands; return (exit, calls)."""
    with tempfile.TemporaryDirectory(prefix='uninstall script ') as tmp:
        bin_dir = Path(tmp)
        log = bin_dir / 'calls.log'
        states = bin_dir / 'states'
        states.write_text('\n'.join(show_states) + '\n')
        fake = {
            'id': 'if [ "$1" = -u ]; then echo 0; else exit 1; fi',
            'uname': 'echo Linux',
            'rm': 'echo "rm $*" >> "$LOG"',
            'userdel': 'echo "userdel $*" >> "$LOG"',
            'systemctl': (
                'echo "systemctl $*" >> "$LOG"\n'
                'if [ "$1" = show ]; then\n'
                + ('  exit 1\n' if show_fails else '') +
                '  state=$(head -n1 "$STATES"); [ "$(wc -l < "$STATES")" -gt 1 ] && tail -n +2 "$STATES" > "$STATES.next" && mv "$STATES.next" "$STATES"\n'
                '  [ "$state" = ERROR ] && exit 1\n'
                '  case "$*" in *--value*) echo "${state#*ActiveState=}";; *) echo "LoadState=${state%% *}"; echo "ActiveState=${state#*ActiveState=}";; esac\n'
                'fi'),
        }
        for name, body in fake.items():
            path = bin_dir / name
            path.write_text('#!/bin/sh\n' + body + '\n')
            path.chmod(0o755)
        env = {**os.environ, 'PATH': f'{bin_dir}:/usr/bin:/bin', 'LOG': str(log), 'STATES': str(states)}
        result = subprocess.run(['sh', str(repo / 'deploy/uninstall-linux-x86_64.sh'), '--yes'],
                                env=env, capture_output=True, text=True)
        calls = log.read_text().splitlines() if log.exists() else []
        return result.returncode, calls

if os.name != 'nt':
    # Unit file gone but the service is still stopping: stop and wait before deleting.
    code, calls = run_uninstall_script(['not-found ActiveState=deactivating', 'not-found ActiveState=deactivating', 'not-found ActiveState=inactive'])
    assert code == 0, calls
    stop = calls.index('systemctl stop tube2pod.service')
    deletes = [i for i, call in enumerate(calls) if call.startswith('rm -rf')]
    assert deletes and min(deletes) > stop, calls
    # Unknown and idle: nothing to stop.
    code, calls = run_uninstall_script(['not-found ActiveState=inactive'])
    assert code == 0 and not any('stop' in call for call in calls), calls
    # systemctl error: abort before deleting anything.
    code, calls = run_uninstall_script(['loaded ActiveState=active'], show_fails=True)
    assert code != 0 and not any(call.startswith('rm') for call in calls), calls
    # An error while polling after stop also aborts before deleting.
    code, calls = run_uninstall_script(['loaded ActiveState=active', 'ERROR', 'loaded ActiveState=inactive'])
    assert code != 0 and not any(call.startswith('rm') for call in calls), calls
    # Failed after stop: reset it and wait for inactive before deleting.
    code, calls = run_uninstall_script(['loaded ActiveState=active', 'loaded ActiveState=failed', 'loaded ActiveState=inactive'])
    assert code == 0, calls
    reset = calls.index('systemctl reset-failed tube2pod.service')
    first_rm = min(i for i, call in enumerate(calls) if call.startswith('rm -rf'))
    assert any(call.startswith('systemctl show') for call in calls[reset:first_rm]), calls
print('Package script self-check passed')
