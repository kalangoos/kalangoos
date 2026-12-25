#!/usr/bin/env bash
# The tests that need GTK and a screen, of every crate (cargo test skips them: without KALANGO_TESTE_GTK they pass without
# running; with it, GTK not starting is a failure).
#   scripts/testes-gtk.sh [filter]      needs xvfb-run and dbus-run-session
# GTK works only on the thread that started it (gtk4 rt.rs), so each test runs in a process of its own, with a screen, a
# session bus and a home folder of its own. New tests are found by their name: `<something>_gtk_<what it checks>`.
set -uo pipefail
cd "$(dirname "$0")/.."
filter=${1:-.}

# GTK starts only in gtk_test.rs, whatever the spelling: anywhere else a test could go back in silence, and pass without
# running. Out of reach here: a test that looks at KALANGO_TESTE_GTK by itself and goes back before it calls started().
python3 - <<'PY' || exit 1
import pathlib, re, sys
spellings = re.compile(r"\b(?:gtk4?|adw|libadwaita)\s*::\s*(?:init\b|\{[^;]*\binit\b)|\b(?:gtk|adw)_init\b|\binit\s+as\b"
                       r"|\b(?:gtk4?|adw|libadwaita)\s+as\s+\w|\b(?:gtk4?|adw|libadwaita)\s*::\s*\{[^;]*\bself\s+as\b"
                       # (everything of GTK in scope: a bare init() would start it)
                       r"|\b(?:gtk4?|adw|libadwaita)\s*::\s*(?:\*|\{(?:[^;{}]*,)?\s*\*)")
found = []
for f in sorted(pathlib.Path("crates").rglob("*.rs")):
    if str(f) != "crates/kalango-shell/src/gtk_test.rs":
        text = f.read_text()
        found += [f"{f}:{text.count(chr(10), 0, m.start()) + 1}: {m[0].splitlines()[0]}" for m in spellings.finditer(text)]
if found:
    sys.exit("start GTK with gtk_test::started():\n" + "\n".join(found))
PY

# The two that compare with captures of the design do not run here: they need fonts and files the CI's machines do not have.
left_out='::the_card_matches_the_design$|::the_mind_card_matches_the_design$'

# The same arguments as the CI's test step, so cargo builds nothing again (-p would choose other features).
built=$(cargo test --workspace --locked --exclude kalango-agente --no-run --message-format=json) || exit 1
# Every test binary of the workspace: its package, the package's folder and its path.
mapfile -t binaries < <(python3 -c '
import json, os, sys
for line in sys.stdin:
    m = json.loads(line) if line.startswith("{") else {}
    if m.get("executable") and m["profile"]["test"]:
        folder = os.path.dirname(m["manifest_path"])
        print(os.path.basename(folder), folder, m["executable"])' <<< "$built")
tests=()
for line in "${binaries[@]}"; do
  read -r crate folder binary <<< "$line"
  # (a test starts GTK only in a binary linked to it)
  ldd "$binary" | grep 'libgtk-4' > /dev/null || continue
  names=$("$binary" --list --format terse) || { echo "$binary does not list its tests" >&2; exit 1; }
  # (the last four are older than the naming rule)
  mapfile -t found < <(sed -n 's/: test$//p' <<< "$names" |
    grep -E '_gtk_|::release_tests::|::closing_the_window_stops_the_listening$|::down_then_enter_opens_the_first_file$|::requests_retry_and_pages_freed$')
  # Every test that asks for GTK is in the list: each one is asked for its name, with nothing on a screen (the threads have the
  # tests' names, but not with --test-threads=1). All of them have to end well, or names could be missing.
  asked=$(mktemp -d)
  mkdir -m 700 "$asked/run"
  (cd "$folder" && env -i PATH="$PATH" LANG=C.UTF-8 ${LD_LIBRARY_PATH:+LD_LIBRARY_PATH="$LD_LIBRARY_PATH"} HOME="$asked" \
    XDG_RUNTIME_DIR="$asked/run" DBUS_SYSTEM_BUS_ADDRESS="unix:path=$asked/run/no-system-bus" \
    KALANGO_TESTE_GTK_LISTA="$asked/list" timeout -k 5 300 "$binary" --test-threads=4) > "$asked/out" 2>&1
  code=$?
  touch "$asked/list"
  missing=$(sort -u "$asked/list" | grep -vE "$left_out" | grep -vxF -f <(printf '%s\n' "${found[@]}"))
  if [ $code -ne 0 ]; then
    echo "the tests of $crate did not say which of them need GTK (exit $code)" >&2
    tail -n 40 "$asked/out" >&2
  fi
  said=$(wc -l < "$asked/list")
  rm -rf "$asked"
  [ $code -eq 0 ] || exit 1
  # (these two have GTK tests: an empty list means that asking them stopped working, not that nothing is missing)
  case $crate in kalango-shell | kalango-aprovacao)
    [ "$said" -gt 0 ] || { echo "$crate did not say that any test needs GTK" >&2; exit 1; } ;;
  esac
  [ -z "$missing" ] || { printf 'GTK tests of %s that would never run, name them <something>_gtk_<what it checks>:\n%s\n' "$crate" "$missing" >&2; exit 1; }
  for t in "${found[@]}"; do
    tests+=("$crate $folder $binary $t")
  done
done
for crate in kalango-shell kalango-aprovacao; do
  printf '%s\n' "${tests[@]}" | grep "^$crate " > /dev/null || { echo "$crate has no GTK test" >&2; exit 1; }
done
mapfile -t tests < <(printf '%s\n' "${tests[@]}" | while read -r _ folder binary t; do [[ $t =~ $filter ]] && echo "$folder $binary $t"; done)
[ "${#tests[@]}" -gt 0 ] || { echo "no GTK test matches $filter" >&2; exit 1; }

failed=()
for line in "${tests[@]}"; do
  read -r folder binary t <<< "$line"
  home=$(mktemp -d)
  mkdir -m 700 "$home/run"
  # Nothing of who runs it goes in (`env -i`): no sound server, no KALANGO_* setting, no session; the system's bus is a
  # socket that does not exist. LD_LIBRARY_PATH: GTK's libraries from a folder, where they are not installed.
  # (the package's folder, as cargo does; cairo: no GPU on the CI's machines)
  # (xvfb-run joins the command's two outputs, and GTK's warnings would cut the result line: the errors go to their own file)
  (cd "$folder" && exec env -i PATH="$PATH" LANG=C.UTF-8 ${LD_LIBRARY_PATH:+LD_LIBRARY_PATH="$LD_LIBRARY_PATH"} HOME="$home" \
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
