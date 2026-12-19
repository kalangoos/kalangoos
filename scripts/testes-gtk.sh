#!/usr/bin/env bash
# The shell's tests that need GTK and a screen (the others skip it: without KALANGO_TESTE_GTK they pass without running).
#   scripts/testes-gtk.sh [filter]      needs xvfb-run and dbus-run-session
# GTK works only on the thread that started it (gtk4 rt.rs), so each test runs in a process of its own, with a screen, a
# session bus and a home folder of its own. New tests are found by their name: `<something>_gtk_<what it checks>`.
set -uo pipefail
cd "$(dirname "$0")/.."
filter=${1:-.}

# The same arguments as the CI's test step, so cargo builds nothing again (-p would choose other features).
binary=$(cargo test --workspace --locked --exclude kalango-agente --no-run --message-format=json |
  python3 -c '
import json, sys
for line in sys.stdin:
    m = json.loads(line) if line.startswith("{") else {}
    if m.get("executable") and m["target"]["name"] == "kalango-shell" and m["target"]["kind"] == ["bin"] and m["profile"]["test"]:
        print(m["executable"])') || exit 1
binary=$(tail -n 1 <<< "$binary")
[ -x "$binary" ] || { echo "the shell's test binary was not built" >&2; exit 1; }

# (the last three are older than the naming rule)
mapfile -t tests < <("$binary" --list --format terse | sed -n 's/: test$//p' |
  grep -E '_gtk_|::release_tests::|::closing_the_window_stops_the_listening$|::down_then_enter_opens_the_first_file$' | grep -E -- "$filter")
[ "${#tests[@]}" -gt 0 ] || { echo "no GTK test matches $filter" >&2; exit 1; }

failed=()
for t in "${tests[@]}"; do
  home=$(mktemp -d)
  mkdir -m 700 "$home/run"
  # (the package's folder, as cargo does; cairo: no GPU on the CI's machines)
  # (xvfb-run joins the command's two outputs, and GTK's warnings would cut the result line: the errors go to their own file)
  (cd crates/kalango-shell && exec env -u WAYLAND_DISPLAY HOME="$home" XDG_CONFIG_HOME="$home/config" \
    XDG_DATA_HOME="$home/data" XDG_STATE_HOME="$home/state" XDG_CACHE_HOME="$home/cache" XDG_RUNTIME_DIR="$home/run" \
    GDK_BACKEND=x11 GSK_RENDERER=cairo KALANGO_TESTE_GTK=1 timeout -k 5 120 \
    dbus-run-session -- xvfb-run -a bash -c 'exec "$@" 2> "$HOME/errors"' _ \
    "$binary" --test-threads=1 --exact "$t") > "$home/out" 2>&1
  code=$?
  if [ $code -eq 0 ] && grep -qa "test result: ok. 1 passed" "$home/out"; then
    echo "ok      $t"
  else
    echo "FAILED  $t (exit $code)"
    tail -n 40 "$home/out"
    grep -av "16bit keyvals\|^$" "$home/errors" | tail -n 40
    failed+=("$t")
  fi
  rm -rf "$home"
done
echo "${#tests[@]} GTK tests, ${#failed[@]} failed"
[ "${#failed[@]}" -eq 0 ]
