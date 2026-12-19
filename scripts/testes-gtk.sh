#!/usr/bin/env bash
# The tests of the shell and of the approval screen that need GTK and a screen (cargo test skips them: without
# KALANGO_TESTE_GTK they pass without running; with it, GTK not starting is a failure).
#   scripts/testes-gtk.sh [filter]      needs xvfb-run and dbus-run-session
# GTK works only on the thread that started it (gtk4 rt.rs), so each test runs in a process of its own, with a screen, a
# session bus and a home folder of its own. New tests are found by their name: `<something>_gtk_<what it checks>`.
set -uo pipefail
cd "$(dirname "$0")/.."
filter=${1:-.}

# The same arguments as the CI's test step, so cargo builds nothing again (-p would choose other features).
built=$(cargo test --workspace --locked --exclude kalango-agente --no-run --message-format=json) || exit 1
tests=()
for crate in kalango-shell kalango-aprovacao; do
  binary=$(python3 -c '
import json, sys
for line in sys.stdin:
    m = json.loads(line) if line.startswith("{") else {}
    if m.get("executable") and m["target"]["name"] == sys.argv[1] and m["target"]["kind"] == ["bin"] and m["profile"]["test"]:
        print(m["executable"])' "$crate" <<< "$built" | tail -n 1)
  [ -x "$binary" ] || { echo "the test binary of $crate was not built" >&2; exit 1; }
  # (the last four are older than the naming rule)
  mapfile -t found < <("$binary" --list --format terse | sed -n 's/: test$//p' |
    grep -E '_gtk_|::release_tests::|::closing_the_window_stops_the_listening$|::down_then_enter_opens_the_first_file$|::requests_retry_and_pages_freed$')
  [ "${#found[@]}" -gt 0 ] || { echo "$crate has no GTK test" >&2; exit 1; }
  for t in "${found[@]}"; do
    [[ $t =~ $filter ]] && tests+=("$crate $binary $t")
  done
done
[ "${#tests[@]}" -gt 0 ] || { echo "no GTK test matches $filter" >&2; exit 1; }

failed=()
for line in "${tests[@]}"; do
  read -r crate binary t <<< "$line"
  home=$(mktemp -d)
  mkdir -m 700 "$home/run"
  # Nothing of who runs it goes in (`env -i`): no sound server, no KALANGO_* setting, no session; the system's bus is a
  # socket that does not exist. LD_LIBRARY_PATH: GTK's libraries from a folder, where they are not installed.
  # (the package's folder, as cargo does; cairo: no GPU on the CI's machines)
  # (xvfb-run joins the command's two outputs, and GTK's warnings would cut the result line: the errors go to their own file)
  (cd "crates/$crate" && exec env -i PATH="$PATH" LANG=C.UTF-8 ${LD_LIBRARY_PATH:+LD_LIBRARY_PATH="$LD_LIBRARY_PATH"} HOME="$home" \
    XDG_CONFIG_HOME="$home/config" XDG_DATA_HOME="$home/data" XDG_STATE_HOME="$home/state" XDG_CACHE_HOME="$home/cache" \
    XDG_RUNTIME_DIR="$home/run" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$home/run/no-system-bus" \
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
