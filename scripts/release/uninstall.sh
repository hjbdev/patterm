#!/usr/bin/env bash
# Removes Patterm: its services, launcher, and installed versions. It asks
# before deleting your data, which includes projects, history, and settings.
# Usage: uninstall.sh [--yes] [--keep-data | --delete-data]
set -euo pipefail

DATA_HOME="${XDG_DATA_HOME:-$HOME/.local/share}"
CONFIG_HOME="${XDG_CONFIG_HOME:-$HOME/.config}"
ENV_FILE="$CONFIG_HOME/patterm/patterm.env"
UNIT_DIR="$CONFIG_HOME/systemd/user"

ASSUME_YES=false DATA_CHOICE=ask
for argument in "$@"; do
  case "$argument" in
    --yes) ASSUME_YES=true ;;
    --keep-data) DATA_CHOICE=keep ;;
    --delete-data) DATA_CHOICE=delete ;;
    *) printf 'Usage: uninstall.sh [--yes] [--keep-data | --delete-data]\n' >&2; exit 1 ;;
  esac
done

# Stopping the service or a host kills everything inside it, this script too.
if grep -qE '/patterm(\.service|-terminal@|-integrated-|-host-)' /proc/self/cgroup 2>/dev/null; then
  printf 'error: this terminal runs inside Patterm, so uninstalling would stop it partway. Nothing was changed. Use a terminal outside Patterm.\n' >&2
  exit 1
fi

# Piped through curl, stdin is the script, so questions read the terminal.
ask() {
  local reply=""
  if [[ -r /dev/tty ]]; then read -r -p "$1 [y/N] " reply < /dev/tty || true; fi
  [[ "$reply" == [yY]* ]]
}

# Without PATTERM_HOME, the launcher names an install outside the default place.
# A checkout's launcher can look the same, but its `current` is no release link.
INSTALL_DIRS=("${PATTERM_HOME:-$DATA_HOME/patterm}")
if [[ -z "${PATTERM_HOME:-}" ]]; then
  launcher="$(readlink "$HOME/.local/bin/patterm" 2>/dev/null || true)"
  installed="${launcher%/current/scripts/patterm.sh}"
  if [[ "$installed" != "$launcher" && "$installed" != "$DATA_HOME/patterm" \
    && "$(readlink "$installed/current" 2>/dev/null)" == versions/* ]]; then
    INSTALL_DIRS+=("$installed")
  fi
fi

DATA_DIR="$DATA_HOME/patterm-server"
if [[ -f "$ENV_FILE" ]]; then
  # patterm.env escapes \ " $ and ` with a backslash; undo that, without evaluating anything.
  configured="$(sed -n 's/^PATTERM_DATA_DIR="\(.*\)"$/\1/p' "$ENV_FILE" | tail -n 1 | sed 's/\\\(.\)/\1/g')"
  [[ -z "$configured" ]] || DATA_DIR="$configured"
fi
DATA_DIRS=("$DATA_DIR" "$CONFIG_HOME/patterm-desktop")

printf 'This stops every Patterm agent and terminal and removes:\n'
printf '  %s\n' "${INSTALL_DIRS[@]}"
printf '  %s and %s.previous (earlier from-source installs)\n  ~/.local/bin/patterm, its desktop entry, the server address saved for the app, the systemd user units, and %s\n' \
  "$DATA_HOME/patterm-desktop" "$DATA_HOME/patterm-desktop" "$ENV_FILE"
if ! $ASSUME_YES && ! ask 'Uninstall Patterm?'; then
  printf 'Nothing was changed.\n'
  exit 1
fi

if command -v systemctl >/dev/null 2>&1; then
  # Quit semantics: the web service, then every terminal and Integrated host.
  # A unit that isn't loaded fails to stop, so check what is still running instead.
  systemctl --user stop patterm.service 2>/dev/null || true
  systemctl --user stop 'patterm-terminal@*.service' 'patterm-integrated-*' 'patterm-host-*' 2>/dev/null || true
  if running="$(systemctl --user list-units --plain --no-legend --state=active,activating,deactivating,reloading 'patterm.service' 'patterm-terminal@*' 'patterm-integrated-*' 'patterm-host-*' 2>/dev/null)"; then
    if [[ -n "$running" ]]; then
      printf 'error: these Patterm units are still running, so nothing was removed:\n%s\nStop them, then run uninstall.sh again.\n' "$running" >&2
      exit 1
    fi
  elif [[ -e "$UNIT_DIR/patterm.service" ]]; then
    printf 'error: could not check whether Patterm stopped (no systemd user session?), so nothing was removed.\n' >&2
    exit 1
  fi
  systemctl --user disable patterm.service 2>/dev/null || true
  rm -f "$UNIT_DIR/patterm.service" "$UNIT_DIR/patterm-terminal@.service"
  systemctl --user daemon-reload 2>/dev/null || true
  systemctl --user reset-failed 'patterm*' 2>/dev/null || true
fi
port="$(sed -n 's/^PATTERM_PORT="\(.*\)"$/\1/p' "$ENV_FILE" 2>/dev/null | tail -n 1 || true)"
rm -f "$ENV_FILE"
rmdir "$CONFIG_HOME/patterm" 2>/dev/null || true
# The installer's line for a port other than 8787 would misdirect a later install.
for directory in "$CONFIG_HOME" "$HOME/.config"; do
  file="$directory/patterm-shell/config.json"
  if grep -qxF "{\"server_url\":\"http://127.0.0.1:$port\"}" "$file" 2>/dev/null; then
    rm -f "$file"
    rmdir "$(dirname "$file")" 2>/dev/null || true
  fi
done

rm -f "$HOME/.local/bin/patterm" "$DATA_HOME/applications/patterm.desktop"
if command -v update-desktop-database >/dev/null 2>&1; then update-desktop-database "$DATA_HOME/applications" >/dev/null 2>&1 || true; fi
# PATTERM_HOME may hold other things too, so only Patterm's go.
for directory in "${INSTALL_DIRS[@]}"; do
  # All but versions are single files or links, so a folder with one of these names isn't Patterm's.
  rm -f "$directory"/{current{,.new},previous{,.new},.install.lock} "$directory"/.previous.* 2>/dev/null || true
  rm -rf "$directory/versions"
  [[ ! -e "$directory" ]] || rmdir "$directory" 2>/dev/null \
    || printf 'Kept %s because it has other files in it.\n' "$directory"
done
rm -rf "$DATA_HOME/patterm-desktop" "$DATA_HOME/patterm-desktop.previous"

delete_data=false
case "$DATA_CHOICE" in
  delete) delete_data=true ;;
  ask)
    existing=()
    for directory in "${DATA_DIRS[@]}"; do [[ ! -e "$directory" ]] || existing+=("$directory"); done
    if (( ${#existing[@]} )) && ask "Also delete your Patterm data (${existing[*]})? This cannot be undone."; then delete_data=true; fi
    ;;
esac
if $delete_data; then
  rm -rf "${DATA_DIRS[@]}"
  printf 'Deleted Patterm data.\n'
else
  printf 'Kept Patterm data in %s and %s.\n' "${DATA_DIRS[@]}"
fi

if command -v loginctl >/dev/null 2>&1 && [[ "$(loginctl show-user "$USER" -p Linger --value 2>/dev/null)" == yes ]]; then
  printf 'Lingering is still enabled for %s, which other user services may need. To turn it off: loginctl disable-linger %s\n' "$USER" "$USER"
fi
if command -v tailscale >/dev/null 2>&1; then
  printf 'If you set up Tailscale Serve for Patterm, check it with: tailscale serve status\n'
fi
printf 'Patterm is uninstalled.\n'
