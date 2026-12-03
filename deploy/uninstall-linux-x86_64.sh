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
# stopping) after its file is gone. Skip only a unit that is unknown and idle;
# a systemctl error aborts here via set -e.
state=$(systemctl show --property=LoadState --property=ActiveState tube2pod.service)
case "$state" in
    *LoadState=not-found*ActiveState=inactive*|*ActiveState=inactive*LoadState=not-found*) ;;
    *LoadState=not-found*ActiveState=failed*|*ActiveState=failed*LoadState=not-found*) ;;
    *)
        systemctl stop tube2pod.service
        tries=0
        while :; do
            # Assignment keeps systemctl's exit status, so set -e aborts on an error.
            active=$(systemctl show --property=ActiveState --value tube2pod.service)
            if [ "$active" = inactive ]; then
                break
            fi
            tries=$((tries + 1))
            if [ "$tries" -gt 60 ]; then
                echo 'Tube2Pod did not stop within 60 seconds; nothing was removed.' >&2
                exit 1
            fi
            if [ "$active" = failed ]; then
                # Stopped, but left in the failed state; clear it and check again.
                systemctl reset-failed tube2pod.service
                continue
            fi
            sleep 1
        done
        ;;
esac
if [ -e /etc/systemd/system/tube2pod.service ]; then
    systemctl disable tube2pod
fi
# disable cannot run once the unit file is gone, so drop its enable link directly too.
rm -f /etc/systemd/system/tube2pod.service /etc/systemd/system/multi-user.target.wants/tube2pod.service
systemctl daemon-reload
rm -rf /opt/tube2pod /etc/tube2pod /var/lib/tube2pod
if id tube2pod >/dev/null 2>&1; then
    userdel tube2pod
fi
echo 'Tube2Pod has been removed.'
