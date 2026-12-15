#!/bin/sh
set -eu
umask 077
if [ "$(id -u)" != 0 ]; then
    exec /usr/local/bin/haas-harness "$@"
fi
# Core bind mounts hide image ownership. Follow the actual data owner's UID.
# A root-owned host directory uses a private child. Never chmod a host mount.
uid=$(stat -c %u /data)
gid=$(stat -c %g /data)
if [ "$uid" = 0 ]; then
    uid=10001
    gid=10001
    if [ ! -e /data/harness.sqlite3 ]; then
        if [ ! -e /data/harness ]; then
            mkdir /data/harness
            chown 10001:10001 /data/harness
        fi
        [ ! -L /data/harness ] && [ -d /data/harness ] || exit 1
        export HOSTY_APP_DATA_DIR=/data/harness
    fi
fi
[ "$gid" != 0 ] || gid=10001
exec setpriv --reuid="$uid" --regid="$gid" --clear-groups --no-new-privs /usr/local/bin/haas-harness "$@"
