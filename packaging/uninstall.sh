#!/usr/bin/env bash
# Apricott uninstaller: removes Apricott and gives audio back to your normal
# PipeWire/WirePlumber setup.
#
#   ~/.local/opt/apricott/uninstall.sh                 remove, ask about racks
#   ~/.local/opt/apricott/uninstall.sh --keep-racks    remove, keep racks (default)
#   ~/.local/opt/apricott/uninstall.sh --remove-racks  remove, delete racks too
#   ~/.local/opt/apricott/uninstall.sh --keep-udev     leave the Stream Deck rule
#
# Your racks (~/.local/share/apricott) are kept unless you say otherwise.
set -euo pipefail

main() {
  local racks=ask udev=ask a
  for a in "$@"; do
    case "$a" in
      --keep-racks) racks=keep ;;
      --remove-racks) racks=remove ;;
      --keep-udev) udev=keep ;;
      -h|--help) awk 'NR == 1 { next } /^#/ { sub(/^# ?/, ""); print; next } { exit }' "${BASH_SOURCE[0]}"; exit 0 ;;
      *) die "unknown option '$a' (see --help)" ;;
    esac
  done
  [[ $EUID -ne 0 ]] || die "run this as your normal user, not as root."
  [[ -n "${HOME:-}" && -d "$HOME" ]] || die "HOME is not set."

  local data="${XDG_DATA_HOME:-$HOME/.local/share}"
  local conf="${XDG_CONFIG_HOME:-$HOME/.config}"
  local state="${XDG_STATE_HOME:-$HOME/.local/state}"
  local dest="$HOME/.local/opt/apricott"
  local unit="$conf/systemd/user/apricott.service"

  local systemd=0
  have_user_systemd && systemd=1

  # 1. Stop the service.
  if [[ $systemd -eq 1 ]]; then
    say "Stopping and disabling the Apricott service"
    systemctl --user disable --now apricott.service >/dev/null 2>&1 || true
  else
    warn "systemctl --user is not available; stop apricott-service yourself if it is running."
  fi
  # Also stop copies started by hand from the installed folder (only those).
  stop_installed apricott-service "$dest"
  stop_installed apricott-gui "$dest"

  # 2. Remove the files Apricott installed.
  say "Removing the service, WirePlumber hook, icons and menu entry"
  rm -f -- "$unit"
  rm -f -- "$conf/wireplumber/wireplumber.conf.d/90-apricott-handover.conf"
  rm -f -- "$data/wireplumber/scripts/apricott/apricott-audio-handover.lua"
  rmdir -- "$data/wireplumber/scripts/apricott" 2>/dev/null || true
  rm -f -- "$data/applications/apricott.desktop"
  local size
  for size in 32 64 128 256 512; do
    rm -f -- "$data/icons/hicolor/${size}x${size}/apps/apricott.png"
  done
  command -v update-desktop-database >/dev/null && update-desktop-database -q "$data/applications" 2>/dev/null || true
  command -v gtk-update-icon-cache >/dev/null && gtk-update-icon-cache -q -t "$data/icons/hicolor" 2>/dev/null || true
  if [[ $systemd -eq 1 ]]; then
    systemctl --user daemon-reload || true
    systemctl --user reset-failed apricott.service 2>/dev/null || true
  fi

  # 3. Give audio back to WirePlumber.
  restore_audio "$systemd" "$state"

  # 4. Stream Deck udev rule.
  remove_udev "$udev"

  # 5. Racks.
  local racks_dir="$data/apricott"
  if [[ -d "$racks_dir" ]]; then
    if [[ "$racks" == ask ]]; then
      racks=keep
      if [[ -t 0 ]]; then
        local ans
        read -r -p "Also delete your racks in $racks_dir? [y/N] " ans || ans=
        [[ "$ans" == [yY]* ]] && racks=remove
      fi
    fi
    if [[ "$racks" == remove ]]; then
      rm -rf -- "$racks_dir"
      say "Deleted your racks ($racks_dir)"
    else
      say "Kept your racks in $racks_dir"
    fi
  fi

  # 6. The program itself (this script may live inside it: bash has already
  # read this whole function, so removing the file is safe).
  if [[ -d "$dest" ]]; then
    chmod -R u+w -- "$dest" 2>/dev/null || true
    rm -rf -- "$dest"
    rmdir -- "$HOME/.local/opt" 2>/dev/null || true
    say "Removed $dest"
  fi

  if [[ $RESTORED -eq 1 ]]; then
    printf '\nApricott is uninstalled. Audio is back to your normal PipeWire/WirePlumber setup.\n'
  else
    printf '\nApricott is uninstalled, but audio could not be fully handed back (see the warnings above).\n'
    printf 'Log out and back in (or restart WirePlumber), then pick your output in the sound settings.\n'
  fi
}

say()  { printf '==> %s\n' "$*"; }
warn() { printf 'WARNING: %s\n' "$*" >&2; }
die()  { printf 'ERROR: %s\n' "$*" >&2; exit 1; }

# Stop processes of this user running the program $2/bin/$1 (only those:
# another copy of Apricott elsewhere is left alone). Process names are cut to
# 15 characters by the kernel, so match the executable path in /proc instead.
stop_installed() {
  local name="$1" dir="$2" d exe pids=() pid alive
  for d in /proc/[0-9]*; do
    [[ -O "$d" ]] || continue
    exe="$(readlink "$d/exe" 2>/dev/null)" || continue
    if [[ "$exe" == "$dir/bin/$name" || "$exe" == "$dir/bin/$name (deleted)" ]]; then
      pids+=("${d#/proc/}")
    fi
  done
  [[ ${#pids[@]} -gt 0 ]] || return 0
  say "Stopping $name (pid ${pids[*]})"
  kill "${pids[@]}" 2>/dev/null || true
  for _ in 1 2 3 4 5 6 7 8 9 10; do
    alive=0
    for pid in "${pids[@]}"; do
      kill -0 "$pid" 2>/dev/null && alive=1
    done
    [[ $alive -eq 1 ]] || return 0
    sleep 0.5
  done
  for pid in "${pids[@]}"; do kill -0 "$pid" 2>/dev/null && kill -9 "$pid" 2>/dev/null; done
  return 0
}

have_user_systemd() {
  command -v systemctl >/dev/null && systemctl --user show-environment >/dev/null 2>&1
}

# PipeWire object ids (one per line) whose type ends with $1 and whose props
# match: $2 = "prefix" (node.name starts with apricott_) or "managed"
# (apricott.managed=true). Uses pw-dump + python3 if present.
pw_ids() {
  command -v pw-dump >/dev/null && command -v python3 >/dev/null || return 0
  pw-dump 2>/dev/null | python3 -c '
import json, sys
kind, mode = sys.argv[1], sys.argv[2]
try:
    objs = json.load(sys.stdin)
except Exception:
    sys.exit(0)
for o in objs:
    if not str(o.get("type", "")).endswith(kind):
        continue
    p = (o.get("info") or {}).get("props") or {}
    if mode == "prefix" and str(p.get("node.name", "")).startswith("apricott_"):
        print(o["id"])
    elif mode == "managed" and (p.get("apricott.managed") == "true" or p.get("apricott.virtual") == "true"):
        print(o["id"])
' "$1" "$2" || true
}

# Prints the node name stored under default metadata KEY, if any.
meta_value() {
  command -v pw-metadata >/dev/null || return 0
  pw-metadata -n default 0 "$1" 2>/dev/null \
    | sed -n "s/.*key:'$1' value:'\(.*\)' type:.*/\1/p" | head -1 || true
}

# Clear a saved Apricott preference and wait for the metadata update.
forget_apricott_default() {
  local key="$1" attempt
  for attempt in 1 2 3 4 5; do
    [[ "$(meta_value "$key")" == *apricott_* ]] || return 0
    pw-metadata -n default -d 0 "$key" >/dev/null 2>&1 || true
    sleep 0.2
  done
  [[ "$(meta_value "$key")" != *apricott_* ]]
}

# Node name of the current default sink or source ($1), if it can be found.
default_name() {
  local v
  v="$(meta_value "default.audio.$1")"
  if [[ -z "$v" ]] && command -v wpctl >/dev/null; then
    local which=SINK
    [[ "$1" == source ]] && which=SOURCE
    v="$(wpctl inspect "@DEFAULT_AUDIO_$which@" 2>/dev/null \
      | sed -n 's/.*node\.name = "\(.*\)".*/\1/p' | head -1 || true)"
  fi
  printf '%s' "$v"
}

# Set to 0 when some step of handing audio back could not be done.
RESTORED=1

restore_audio() {
  local systemd="$1" state="$2" id key v
  if command -v pw-cli >/dev/null; then
    say "Removing Apricott's audio links and devices"
    for id in $(pw_ids Link managed); do pw-cli destroy "$id" >/dev/null 2>&1 || true; done
    for id in $(pw_ids Node prefix) $(pw_ids Node managed); do pw-cli destroy "$id" >/dev/null 2>&1 || true; done
  else
    warn "pw-cli not found: could not check for leftover Apricott audio devices (they go away when you log out)."
  fi

  # Apricott sets itself as the default output/input. Forget that choice so
  # WirePlumber picks a real device again.
  if command -v pw-metadata >/dev/null; then
    for key in default.configured.audio.sink default.configured.audio.source; do
      forget_apricott_default "$key" || true
    done
    sleep 1
  fi
  # Only edit saved defaults while WirePlumber is stopped.
  local f="$state/wireplumber/default-nodes"
  if [[ $systemd -eq 1 && -f "$f" ]] && grep -q 'apricott_' "$f" \
      && systemctl --user stop wireplumber.service 2>/dev/null; then
    local tmp
    tmp="$(mktemp "$f.XXXXXX")"
    grep -v 'apricott_' "$f" > "$tmp" || true
    mv -- "$tmp" "$f"
  fi

  if [[ $systemd -eq 1 ]] && systemctl --user cat wireplumber.service >/dev/null 2>&1; then
    say "Restarting WirePlumber"
    if systemctl --user restart wireplumber.service 2>/dev/null; then
      sleep 2
    else
      warn "could not restart WirePlumber; log out and back in."
      RESTORED=0
    fi
  else
    warn "could not restart WirePlumber here; restart it (or log out and back in) to finish."
    RESTORED=0
  fi

  # A working fallback can still have Apricott saved as the preferred device.
  for key in default.configured.audio.sink default.configured.audio.source; do
    if ! forget_apricott_default "$key"; then
      warn "could not clear the saved Apricott ${key##*.}; pick another device in your sound settings."
      RESTORED=0
    fi
  done

  # If the default still points at Apricott, or there is none, pick the
  # first real device.
  if ! command -v wpctl >/dev/null; then
    command -v pw-metadata >/dev/null || RESTORED=0
    return 0
  fi
  local kind
  for kind in sink source; do
    v="$(default_name "$kind")"
    if [[ -z "$v" || "$v" == *apricott_* ]]; then
      id="$(first_device "$kind")"
      if [[ -n "$id" ]] && wpctl set-default "$id" >/dev/null 2>&1; then
        say "Default $kind set to device $id"
      elif [[ "$v" == *apricott_* ]]; then
        warn "the default $kind still points at Apricott; pick another one in your sound settings."
        RESTORED=0
      fi
    fi
  done
}

# Id of the first non-Apricott Audio/Sink (or Audio/Source) node.
first_device() {
  command -v pw-dump >/dev/null && command -v python3 >/dev/null || return 0
  pw-dump 2>/dev/null | python3 -c '
import json, sys
cls = "Audio/Sink" if sys.argv[1] == "sink" else "Audio/Source"
try:
    objs = json.load(sys.stdin)
except Exception:
    sys.exit(0)
for o in objs:
    if not str(o.get("type", "")).endswith("Node"):
        continue
    p = (o.get("info") or {}).get("props") or {}
    if p.get("media.class") == cls and not str(p.get("node.name", "")).startswith("apricott_"):
        print(o["id"])
        break
' "$1" || true
}

remove_udev() {
  local mode="$1" target=/etc/udev/rules.d/60-apricott-streamdeck.rules
  [[ -e "$target" ]] || return 0
  if [[ "$mode" == ask ]]; then
    mode=keep
    if [[ -t 0 ]]; then
      local ans
      read -r -p "Remove the Stream Deck udev rule $target? (needs sudo) [y/N] " ans || ans=
      [[ "$ans" == [yY]* ]] && mode=remove
    fi
  fi
  if [[ "$mode" != remove ]]; then
    say "Kept the Stream Deck udev rule (remove it with: sudo rm $target)"
    return 0
  fi
  if command -v sudo >/dev/null && sudo rm -f -- "$target"; then
    sudo udevadm control --reload-rules 2>/dev/null || true
    say "Removed the Stream Deck udev rule"
  else
    warn "could not remove $target; as root run: rm $target"
  fi
}

main "$@"
exit
