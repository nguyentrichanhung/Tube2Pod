#!/bin/sh
# Remove the systemd server install: service, program, config and all data.
set -eu

if [ "$(id -u)" -ne 0 ] || [ "$(uname -s)" != Linux ]; then
    echo 'Run as root on Linux.' >&2
    exit 1
fi
if [ "$#" -gt 1 ] || { [ "$#" -eq 1 ] && [ "$1" != --yes ]; }; then
    echo "Usage: sudo $0 [--yes]" >&2
    exit 1
fi
if [ "$#" -eq 0 ]; then
    printf '%s\n' 'This removes Tube2Pod, its settings and ALL data in /var/lib/tube2pod.'
    printf '%s' 'Type YES to continue: '
    read -r answer
    if [ "$answer" != YES ]; then
        echo 'Cancelled; nothing was removed.' >&2
        exit 1
    fi
fi

# Stop first and wait for it: a loaded unit can keep running (or still be
# stopping) after its file is gone. A systemctl error aborts here via set -e.
load_state=$(systemctl show --property=LoadState --value tube2pod.service)
if [ "$load_state" != not-found ]; then
    systemctl stop tube2pod.service
fi
if [ -e /etc/systemd/system/tube2pod.service ]; then
    systemctl disable tube2pod
fi
rm -f /etc/systemd/system/tube2pod.service
systemctl daemon-reload
rm -rf /opt/tube2pod /etc/tube2pod /var/lib/tube2pod
if id tube2pod >/dev/null 2>&1; then
    userdel tube2pod
fi
echo 'Tube2Pod has been removed.'
