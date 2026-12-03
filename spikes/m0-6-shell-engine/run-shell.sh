#!/bin/sh
# Launch the spike shell under the user-local sysroot on the spike's Xvfb.
H="$(cd "$(dirname "$0")" && pwd)"
[ -f /tmp/m06-dbus.env ] && . /tmp/m06-dbus.env
export DISPLAY=${DISPLAY:-:471} GSETTINGS_SCHEMA_DIR="$H/schemas" GST_REGISTRY=/tmp/m06-gst-registry.bin
export PATTERM_SHELL_DATA=${PATTERM_SHELL_DATA:-/tmp/m06-shell-data}
export PATTERM_SHELL_CONTROL=${PATTERM_SHELL_CONTROL:-/tmp/m06-ctl.sock} PATTERM_SHELL_INSTANCE=${PATTERM_SHELL_INSTANCE:-/tmp/m06-inst.sock}
exec "$H/sysroot/enter.sh" "$H/shell/target/release/patterm-shell-spike" "$@"
