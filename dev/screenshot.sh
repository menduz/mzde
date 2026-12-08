# Takes a screenshot of mzde: river with the headless backend of wlroots, kwm
# with the configuration of the demo system, three tray items, and the
# windows of the variant:
#
#   - dark, light: Thunar and Ghostty.
#   - sandbox: two Ghostty windows on the host, and a floating Ghostty in the
#     sandbox "code", with the Ghostty configuration, the GTK theme and the
#     GSettings of that sandbox.
#   - notifications: Thunar and Ghostty, and three notifications of kwm: a
#     critical one, one of the host, and one of a program of the sandbox
#     "code" with a progress bar: kwm shows the tag of the sandbox.
#
# Run it with the environment of `mzde-screenshot` in screenshots.nix.
#
# Usage: mzde-screenshot <output directory> <variant> <settings file>
#
# The settings file gives HOME_FILES, GSETTINGS_KEYFILE, HOME_PATH, THEME_NAME
# and GHOSTTY_THEME of the variant, and the SANDBOX_* values of the sandbox
# variant. The script writes <output directory>/<variant>.png.
#
# The bar shows fixed values: the clock is 12:00, the CPU meter 25%, the
# memory meter 40%, and there is no battery. Thus the image changes only when
# the desktop changes.
set -euo pipefail

out=${1:?usage: mzde-screenshot <output directory> <variant> <settings file>}
variant=${2:?usage: mzde-screenshot <output directory> <variant> <settings file>}
settings=${3:?usage: mzde-screenshot <output directory> <variant> <settings file>}
# shellcheck source=/dev/null
. "$settings"
mkdir -p "$out"

# The places are always the same, so Thunar always shows the same path.
work=${TMPDIR:-/tmp}/mzde
rm -rf "$work"
mkdir -p "$work"

pids=()
cleanup() {
  local pid
  for pid in "${pids[@]}"; do
    kill "$pid" 2>/dev/null || true
  done
  wait 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

# No setting of a desktop session comes in, so each run gives the same pixels.
unset GTK_THEME GTK2_RC_FILES XCURSOR_THEME XCURSOR_SIZE XCURSOR_PATH \
  DISPLAY WAYLAND_DISPLAY XDG_CURRENT_DESKTOP XDG_SESSION_TYPE \
  LD_PRELOAD LD_LIBRARY_PATH FAKETIME QT_QPA_PLATFORMTHEME QT_STYLE_OVERRIDE

# The home directory of the demo user: the files of Home Manager, and some
# folders and files for Thunar and ls.
export HOME=$work/demo
export XDG_CONFIG_HOME=$HOME/.config
export XDG_DATA_HOME=$HOME/.local/share
export XDG_STATE_HOME=$HOME/.local/state
export XDG_CACHE_HOME=$work/cache
export XDG_RUNTIME_DIR=$work/run
mkdir -p "$HOME" "$XDG_CACHE_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
cp -rL --no-preserve=mode "$HOME_FILES/." "$HOME/"
mkdir -p "$HOME"/{Documents,Downloads,Music,Pictures,Projects}
printf 'Buy milk\n' >"$HOME/notes.txt"
printf '# To do\n' >"$HOME/todo.md"

# The packages of the user: the theme, its icon themes, kwm and kwim. The
# system has the themes of the sandboxes: kwm draws the title bar of a window
# of a sandbox in the scheme of the sandbox.
export XDG_DATA_DIRS=$HOME_PATH/share:$EXTRA_DATA_DIRS${SANDBOX_DATA_DIR:+:$SANDBOX_DATA_DIR}
export PATH=$HOME_PATH/bin:$PATH

# The GTK programs read the theme, the icon theme and the font from GSettings,
# as in a session: the values that Home Manager writes into dconf. The keyfile
# backend of GLib reads them from a file, without dconf.
export GSETTINGS_BACKEND=keyfile
mkdir -p "$XDG_CONFIG_HOME/glib-2.0/settings"
cp "$GSETTINGS_KEYFILE" "$XDG_CONFIG_HOME/glib-2.0/settings/keyfile"
export GTK_A11Y=none
export GTK_USE_PORTAL=0
export NO_AT_BRIDGE=1
export TZ=UTC
export LANG=C.UTF-8

# One output of 1280x720 pixels, without a GPU and without input devices.
export WLR_BACKENDS=headless
export WLR_RENDERER=pixman
export WLR_HEADLESS_OUTPUTS=1
export WLR_LIBINPUT_NO_DEVICES=1

# The session bus of the tray and of Xfconf.
dbus-daemon --config-file="$DBUS_SESSION_CONF" --fork \
  --print-address=3 --print-pid=4 3>"$work/bus-address" 4>"$work/bus-pid"
pids+=("$(cat "$work/bus-pid")")
DBUS_SESSION_BUS_ADDRESS=$(cat "$work/bus-address")
export DBUS_SESSION_BUS_ADDRESS

# Thunar without the status bar: it shows the free space of the disk.
mkdir -p "$XDG_CONFIG_HOME/xfce4/xfconf/xfce-perchannel-xml"
cat >"$XDG_CONFIG_HOME/xfce4/xfconf/xfce-perchannel-xml/thunar.xml" <<'XML'
<?xml version="1.0" encoding="UTF-8"?>
<channel name="thunar" version="1.0">
  <property name="last-statusbar-visible" type="bool" value="false"/>
  <property name="last-view" type="string" value="ThunarIconView"/>
</channel>
XML

# kwm gets a fixed clock, and fixed values for the CPU, the memory and the
# disks. In the sandbox variant, kwm reads the configuration of the sandboxes,
# and a process with SANDBOX_NAME is in the slice of its sandbox. Refer to
# screenshot-preload.c. The widgets get the same values. The clock starts at
# 12:00:00 and runs, but the bar shows only the minutes. The other programs
# have the real clock.
# kwm reads the scheme from GTK_THEME here. In a session, it reads the scheme
# from the settings portal.
cat >"$work/kwm" <<KWM
#!/bin/sh
export GTK_THEME="$THEME_NAME"
export LD_PRELOAD="$FAKETIME_LIB:$PRELOAD_LIB:$MZDE_PRELOAD_LIB"
${SANDBOXES_CONFIG:+export MZDE_SANDBOXES_CONFIG="$SANDBOXES_CONFIG"}
export FAKETIME="@2026-10-04 12:00:00"
export FAKETIME_DONT_FAKE_MONOTONIC=1
exec kwm
KWM
chmod +x "$work/kwm"

river -no-xwayland -c "$work/kwm" >"$work/river.log" 2>&1 &
pids+=("$!")

# river makes the socket of the Wayland display.
for _ in $(seq 100); do
  socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' -print -quit)
  [ -n "$socket" ] && break
  sleep 0.1
done
if [ -z "${socket:-}" ]; then
  echo "mzde-screenshot: river did not start" >&2
  cat "$work/river.log" >&2
  exit 1
fi
WAYLAND_DISPLAY=$(basename "$socket")
export WAYLAND_DISPLAY
sleep 1

# Three tray items, with the icons of the icon theme of the tray.
python3 "$TRAY_SCRIPT" audio-volume-high network-wireless-signal-excellent bluetooth-active &
pids+=("$!")

# Ghostty needs OpenGL: Mesa draws with the processor (llvmpipe).
ghostty_llvmpipe() {
  __EGL_VENDOR_LIBRARY_FILENAMES=$MESA_EGL_VENDOR LIBGL_DRIVERS_PATH=$MESA_DRIVERS \
    LIBGL_ALWAYS_SOFTWARE=1 GALLIUM_DRIVER=llvmpipe ghostty "$@"
}

# Ghostty with the colors of mz-term-colors for the accent color of mzde. The
# shell prints a fixed text and waits.
mkdir -p "$XDG_CONFIG_HOME/ghostty"
cat >"$XDG_CONFIG_HOME/ghostty/config" <<GHOSTTY
theme = $GHOSTTY_THEME
window-decoration = none
title = Ghostty
font-size = 10
cursor-style-blink = false
shell-integration = none
confirm-close-surface = false
gtk-single-instance = false
GHOSTTY
cat >"$work/shell.sh" <<'SHELL'
cd "$HOME"
prompt() { printf '\033[1;32mdemo@mzde\033[0m \033[1;34m~\033[0m $ %s\n' "$1"; }
prompt ls
ls --color=always
prompt colors
for row in 0 8; do
  for i in $(seq "$row" $((row + 7))); do
    printf '\033[48;5;%sm    \033[0m ' "$i"
  done
  printf '\n'
done
printf '\033[1;32mdemo@mzde\033[0m \033[1;34m~\033[0m $ '
exec sleep infinity
SHELL

# kwm puts each new window in the master area, at the left. The last window
# has the focus.
if [ "$variant" = sandbox ]; then
  # The second terminal of the host shows the sandboxes. The sandbox command
  # reads the configuration of the demo system.
  cat >"$work/sandboxes.sh" <<'SHELL'
cd "$HOME"
prompt() { printf '\033[1;32mdemo@mzde\033[0m \033[1;34m~\033[0m $ %s\n' "$1"; }
prompt "sandbox current"
"$SANDBOX_BIN" current
prompt "sandbox list --names"
"$SANDBOX_BIN" list --names
printf '\033[1;32mdemo@mzde\033[0m \033[1;34m~\033[0m $ '
exec sleep infinity
SHELL
  SANDBOX_CONFIG=$SANDBOXES_CONFIG SANDBOX_BIN=$SANDBOX_BIN \
    ghostty_llvmpipe -e sh "$work/sandboxes.sh" >"$work/ghostty-sandboxes.log" 2>&1 &
  pids+=("$!")
  sleep 2
else
  thunar "$HOME" >"$work/thunar.log" 2>&1 &
  pids+=("$!")
  sleep 2
fi

ghostty_llvmpipe -e sh "$work/shell.sh" >"$work/ghostty.log" 2>&1 &
pids+=("$!")

# The terminal of the sandbox "code": the home directory of the sandbox with
# its Ghostty configuration and its GSettings, and the GTK theme of the
# sandbox. The title "~/code" has a float rule in demo.nix. SANDBOX_NAME puts
# the process in the slice of the sandbox for kwm (screenshot-preload.c).
if [ "$variant" = sandbox ]; then
  sleep 2
  sandbox_home=$work/sandbox-code
  mkdir -p "$sandbox_home/code" "$sandbox_home/.config/ghostty" \
    "$sandbox_home/.config/glib-2.0/settings"
  cp "$SANDBOX_GHOSTTY_CONFIG" "$sandbox_home/.config/ghostty/config"
  chmod u+w "$sandbox_home/.config/ghostty/config"
  cat >>"$sandbox_home/.config/ghostty/config" <<GHOSTTY
window-decoration = none
title = ~/code
font-size = 10
window-width = 72
window-height = 12
cursor-style-blink = false
shell-integration = none
confirm-close-surface = false
gtk-single-instance = false
GHOSTTY
  cp "$SANDBOX_GSETTINGS" "$sandbox_home/.config/glib-2.0/settings/keyfile"
  printf 'project\n' >"$sandbox_home/code/README.md"
  mkdir -p "$sandbox_home/code/"{kwm,mzde,river}
  cat >"$work/sandbox-shell.sh" <<'SHELL'
cd "$HOME/code"
color=${SANDBOX_COLOR#\#}
badge=$(printf '\033[48;2;%d;%d;%dm\033[97m %s \033[0m' \
  "0x${color:0:2}" "0x${color:2:2}" "0x${color:4:2}" "$SANDBOX_NAME")
prompt() { printf '%s \033[1;34m~/code\033[0m $ %s\n' "$badge" "$1"; }
prompt "sandbox current"
"$SANDBOX_BIN" current
prompt ls
ls --color=always
printf '%s \033[1;34m~/code\033[0m $ ' "$badge"
exec sleep infinity
SHELL
  # The Wayland socket of the sandbox, with its security context.
  python3 "$SECURITY_CONTEXT_SCRIPT" "$XDG_RUNTIME_DIR/code.sock" code "$work/code.ready" &
  pids+=("$!")
  for _ in $(seq 50); do
    [ -s "$work/code.ready" ] && break
    sleep 0.1
  done
  if [ ! -s "$work/code.ready" ]; then
    echo "mzde-screenshot: test-security-context.py did not start" >&2
    exit 1
  fi
  HOME=$sandbox_home XDG_CONFIG_HOME=$sandbox_home/.config \
    WAYLAND_DISPLAY=$XDG_RUNTIME_DIR/code.sock GTK_THEME=$SANDBOX_THEME \
    SANDBOX_NAME=code SANDBOX_COLOR=$SANDBOX_COLOR SANDBOX_BIN=$SANDBOX_BIN \
    ghostty_llvmpipe -e bash "$work/sandbox-shell.sh" >"$work/ghostty-code.log" 2>&1 &
  pids+=("$!")
fi

# The notifications: kwm is the notification server when its tray is on the
# bus. They do not expire (-t 0), so the screen becomes stable. The icons are
# files of the icon themes of the demo: without the settings portal, kwm
# looks names up only in hicolor. SANDBOX_NAME puts notify-send in the slice
# of the sandbox "code" (screenshot-preload.c), as the bridge of a sandbox.
if [ "$variant" = notifications ]; then
  icon() {
    find -L "$HOME_PATH/share/icons" -path '*/32/*' -name "$1.png" 2>/dev/null | sort | head -n 1
  }
  for _ in $(seq 50); do
    notify-send -t 0 -a Thunar -i "$(icon folder)" "Copy finished" \
      "3 files copied to ~/Projects" 2>/dev/null && break
    sleep 0.2
  done
  # With actions notify-send waits for one: it runs in the background. kwm
  # shows a button for each action.
  notify-send -t 0 -u critical -a power -i "$(icon battery-caution)" \
    -A suspend=Suspend -A settings="Power settings" \
    "Battery low" "10% left. Connect the charger." &
  sleep 0.5
  SANDBOX_NAME=code notify-send -t 0 -a "code: zig build" \
    -i "$(icon utilities-terminal)" -h int:value:70 "Build" "kwm: 70%"
fi

# alert_shown <png>: the critical notification, the first one, shows in
# the phase with the colors of the alert (it flashes as a widget of the bar
# with the class "blink"), or the variant has no ALERT_COLOR. The pixel is in
# the right padding of its body, away from the close button, the edges and
# the text.
alert_shown() {
  [ -z "${ALERT_COLOR:-}" ] && return 0
  python3 - "$1" "$ALERT_COLOR" <<'PY'
import sys
from PIL import Image
r, g, b = Image.open(sys.argv[1]).convert("RGB").getpixel((1265, 70))
sys.exit(0 if "#%02x%02x%02x" % (r, g, b) == sys.argv[2].lower() else 1)
PY
}

# The screenshot when two screenshots in a row are equal: the windows have
# drawn, the widgets have updated, and the tray has its icons. With a
# flashing notification, only the screenshots in the phase of the alert
# count, so the screenshot is always the same. 1 s is a multiple of the
# period of the flashing (2 x 150 ms): such screenshots can stay in the
# phase off for many seconds.
interval=1
[ -n "${ALERT_COLOR:-}" ] && interval=0.37
sleep 3
grim "$work/previous.png"
stable=
for _ in $(seq 60); do
  sleep "$interval"
  grim "$work/current.png"
  alert_shown "$work/current.png" || continue
  if cmp -s "$work/previous.png" "$work/current.png"; then
    stable=1
    break
  fi
  mv "$work/current.png" "$work/previous.png"
done
if [ -z "$stable" ]; then
  echo "mzde-screenshot: the screen did not become stable" >&2
  tail -n 20 "$work"/*.log >&2
  exit 1
fi

install -m 644 "$work/current.png" "$out/$variant.png"
echo "mzde-screenshot: wrote $out/$variant.png"
