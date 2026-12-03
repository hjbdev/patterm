#!/bin/sh
# Run a command with the spike's user-local WebKitGTK/GTK3 sysroot overlaid on /usr.
R="$(cd "$(dirname "$0")" && pwd)/root"
exec bwrap --dev-bind / / --overlay-src "$R/usr" --overlay-src /usr --ro-overlay /usr -- "$@"
