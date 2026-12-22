# Tests the status line of waylock (-status-fd): river with the headless
# backend of wlroots, kwm, and waylock with a FIFO on file descriptor 3.
#
# A line on the FIFO shows below the password line and blinks between white
# and gray. The title does not move. An empty line removes the status, and the
# end of the file too. Run it with the environment of lock-prompt.nix.
set -euo pipefail

work=$(mktemp -d)
cleanup() {
  # shellcheck disable=SC2046 # one argument for each job
  kill $(jobs -p) 2>/dev/null || true
  wait 2>/dev/null || true
  rm -rf "$work"
}
trap cleanup EXIT

unset DISPLAY WAYLAND_DISPLAY
export HOME=$work/home
export XDG_CONFIG_HOME=$work/config
export XDG_RUNTIME_DIR=$work/run
mkdir -p "$HOME" "$XDG_CONFIG_HOME" "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"

export WLR_BACKENDS=headless
export WLR_RENDERER=pixman
export WLR_HEADLESS_OUTPUTS=1
export WLR_LIBINPUT_NO_DEVICES=1

river -no-xwayland -c kwm >"$work/river.log" 2>&1 &
for _ in $(seq 100); do
  socket=$(find "$XDG_RUNTIME_DIR" -maxdepth 1 -name 'wayland-*' ! -name '*.lock' -print -quit)
  [ -n "$socket" ] && break
  sleep 0.1
done
if [ -z "${socket:-}" ]; then
  echo "lock-status: river did not start" >&2
  cat "$work/river.log" >&2
  exit 1
fi
WAYLAND_DISPLAY=$(basename "$socket")
export WAYLAND_DISPLAY
sleep 1

mkfifo "$work/status"
waylock -init-color 0x000000 -status-fd 3 3<"$work/status" >"$work/waylock.log" 2>&1 &
exec 4>"$work/status"

failed=0

# measure: the rows and the colors of the prompt, as lock_status.py prints
# them.
measure() {
  grim "$work/shot.png"
  python3 "$LOCK_STATUS" "$work/shot.png"
}

# The prompt without a status: two lines.
base=none
for _ in $(seq 25); do
  sleep 0.2
  base=$(measure)
  [ "$base" != none ] && break
done
if [ "$base" = none ]; then
  echo "lock-status: waylock shows no prompt" >&2
  cat "$work/waylock.log" >&2
  exit 1
fi
read -r base_top base_bottom _ base_gray <<<"$base"
if [ "$base_gray" -eq 0 ]; then
  echo "ok: without a status, the prompt has no gray"
else
  echo "FAIL: without a status, the prompt has $base_gray gray pixels"
  failed=1
fi

printf 'Sleep is blocked by: test\n' >&4

# In 2 seconds the status blinks: some screenshots have gray glyphs, some
# have only white glyphs, and all have a third line below the prompt.
saw_gray=0
saw_white=0
lower=1
moved=0
for _ in $(seq 20); do
  sleep 0.1
  read -r top bottom _ gray <<<"$(measure)"
  [ "$top" -ne "$base_top" ] && moved=1
  [ "$bottom" -le "$base_bottom" ] && lower=0
  if [ "$gray" -gt 0 ]; then saw_gray=1; else saw_white=1; fi
done
if [ "$lower" -eq 1 ]; then
  echo "ok: the status is a third line below the prompt"
else
  echo "FAIL: the status is not below the prompt"
  failed=1
fi
if [ "$moved" -eq 0 ]; then
  echo "ok: the status does not move the title"
else
  echo "FAIL: the status moves the title"
  failed=1
fi
if [ "$saw_gray" -eq 1 ] && [ "$saw_white" -eq 1 ]; then
  echo "ok: the status blinks between white and gray"
else
  echo "FAIL: the status does not blink (gray: $saw_gray, white only: $saw_white)"
  failed=1
fi

# expect_no_status <description>: the prompt has two lines again, without
# gray, for 1.5 seconds (3 times the time of one color).
expect_no_status() {
  local result=fail
  for _ in $(seq 25); do
    sleep 0.2
    read -r top bottom _ gray <<<"$(measure)"
    if [ "$bottom" -eq "$base_bottom" ] && [ "$gray" -eq 0 ]; then
      result=ok
      for _ in $(seq 15); do
        sleep 0.1
        read -r top bottom _ gray <<<"$(measure)"
        if [ "$bottom" -ne "$base_bottom" ] || [ "$gray" -ne 0 ]; then result=fail; fi
      done
      break
    fi
  done
  if [ "$result" = ok ]; then
    echo "ok: $1"
  else
    echo "FAIL: $1"
    failed=1
  fi
}

printf '\n' >&4
expect_no_status "an empty line removes the status"

printf 'Sleep is blocked by: test\n' >&4
sleep 0.5
exec 4>&-
expect_no_status "at the end of the file, the status goes"

if ! kill -0 %2 2>/dev/null; then
  echo "FAIL: waylock stopped at the end of the status file"
  failed=1
fi

if [ "$failed" -ne 0 ]; then
  echo "lock-status: the log of waylock:" >&2
  cat "$work/waylock.log" >&2
  exit 1
fi
echo "lock-status: all tests passed"
