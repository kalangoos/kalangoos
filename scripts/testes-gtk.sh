#!/usr/bin/env bash
# The tests of the shell and of the approval screen that need GTK and a screen (cargo test skips them: without
# KALANGO_TESTE_GTK they pass without running; with it, GTK not starting is a failure).
#   scripts/testes-gtk.sh [filter]      needs xvfb-run and dbus-run-session
# GTK works only on the thread that started it (gtk4 rt.rs), so each test runs in a process of its own, with a screen, a
# session bus and a home folder of its own. New tests are found by their name: `<something>_gtk_<what it checks>`.
set -uo pipefail
cd "$(dirname "$0")/.."
filter=${1:-.}

# GTK starts only in gtk_test.rs: anywhere else a test could go back in silence, and pass without running.
elsewhere=$(grep -rnE '\b(gtk|gtk4|adw)::init\(' crates --include='*.rs' | grep -v '^crates/kalango-shell/src/gtk_test\.rs:')
[ -z "$elsewhere" ] || { printf 'start GTK with gtk_test::started():\n%s\n' "$elsewhere" >&2; exit 1; }

# The two that compare with captures of the design: they need fonts and files the CI's machines do not have.
left_out='::the_card_matches_the_design$|::the_mind_card_matches_the_design$'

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
  # Every test that asks for GTK is in the list: each one is asked for its name, with nothing on a screen (the threads have the
  # tests' names, but not with --test-threads=1).
  asked=$(mktemp -d)
  (cd "crates/$crate" && env -i PATH="$PATH" LANG=C.UTF-8 ${LD_LIBRARY_PATH:+LD_LIBRARY_PATH="$LD_LIBRARY_PATH"} HOME="$asked" \
    KALANGO_TESTE_GTK_LISTA="$asked/list" timeout -k 5 300 "$binary" --test-threads=4) > "$asked/out" 2>&1
  missing=$(sort -u "$asked/list" | grep -vE "$left_out" | grep -vxF -f <(printf '%s\n' "${found[@]}"))
  [ -s "$asked/list" ] || missing="(no test of $crate asked for GTK)"
  rm -rf "$asked"
  [ -z "$missing" ] || { printf 'GTK tests that would never run, name them <something>_gtk_<what it checks>:\n%s\n' "$missing" >&2; exit 1; }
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
