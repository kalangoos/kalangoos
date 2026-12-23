#!/bin/bash
# KalangoOS · what the GPL source offer of the image says about niri has to be what was compiled. Two ways to be true:
#
#   fork      the niri binary says it was built from the commit pinned in imagem/dependencias.sh, with nothing changed
#             (niri --version carries the commit, and "-modified" when the tree had changes); if the source folder is
#             there, it is that commit too, with no change and no new file. The fork already carries the KalangoOS
#             changes: sessao/niri/*.patch do not apply over it.
#   patches   a development folder with the upstream niri and sessao/niri/*.patch applied by hand: the tree (new files
#             included) is the folder's commit plus the patches, applied in order, and the binary says it was built
#             from that commit with changes ("<commit or tag>-modified": a binary of another commit, or of the clean
#             commit, is refused). This does NOT show that the binary was built with these patches: "-modified" says
#             only that the tree had some change when it was compiled, so a binary built with part of the patches, or
#             before the last one, looks the same. That is good enough for a local image and for nothing else: with
#             KALANGO_IMAGEM_PUBLICAVEL=1 this mode is refused, and only the fork is accepted.
#
# In both, a file git was told not to look at (assume-unchanged, skip-worktree) or an ignored file other than the build's
# own target folder is refused, and so is a source folder that is not a git checkout (anything in it beyond the binary's
# target folder and the three session files the CI keeps): its content cannot be compared.
# What identifies the binary is what it prints: a niri built with NIRI_BUILD_COMMIT set by hand says what it was told.
#
#   imagem/niri-confere.sh <niri binary> <niri source folder> [<folder of libdisplay-info.so.1>]
#
# With KALANGO_SEM_BINARIOS=1 nothing is run: what the binary says is the line "# versão:" of the manifest written by the job
# that compiled it (imagem/manifesto-pecas.sh), for the binary with the SHA-256 that is there. The job that makes the ISO
# had the key of a private repository, and runs nothing that was compiled by us or comes from third parties.
#
# Prints "fork <commit> <repository>" or "patches <commit>" and exits 0; says why and exits 1 otherwise.
# (KALANGO_NIRI_FIXADO / KALANGO_NIRI_PATCHES: another pinned commit and another patches folder, for the tests.)
set -u
ROOT=$(cd "$(dirname "$0")/.." && pwd)
BIN=${1:?niri binary}; SRC=${2:?niri source folder}; LIBS=${3:-}
PIN=${KALANGO_NIRI_FIXADO:-$(sed -n 's/^NIRI_COMMIT=//p' "$ROOT/imagem/dependencias.sh")}
REPO=$(sed -n 's/^NIRI_REPO=//p' "$ROOT/imagem/dependencias.sh")
PATCHES=${KALANGO_NIRI_PATCHES:-$ROOT/sessao/niri}
case "$PIN" in *[!0-9a-f]*|"") echo "niri: sem commit fixado em imagem/dependencias.sh" >&2; exit 1 ;; esac
# the niri has images in git-lfs that the build does not use and the clone does not download: lfs stays off
export GIT_CONFIG_COUNT=4 GIT_CONFIG_KEY_0=filter.lfs.smudge GIT_CONFIG_VALUE_0=cat GIT_CONFIG_KEY_1=filter.lfs.clean GIT_CONFIG_VALUE_1=cat \
       GIT_CONFIG_KEY_2=filter.lfs.process GIT_CONFIG_VALUE_2= GIT_CONFIG_KEY_3=filter.lfs.required GIT_CONFIG_VALUE_3=false
HEAD=
[ -e "$SRC/.git" ] && HEAD=$(git -C "$SRC" rev-parse HEAD 2>/dev/null)
# (the image build of the CI has only the binary and three session files in this folder, from the cache: nothing to compare.
# A folder with sources and no .git is something else)
if [ -z "$HEAD" ] && [ -d "$SRC" ]; then
  extra=$(cd "$SRC" && find . -mindepth 1 -path ./target -prune -o \( -type f -o -type l -o -type d -empty \) -print 2>/dev/null \
    | grep -v -x -E '\./resources/(niri-session|niri\.service|niri-shutdown\.target)' | head -3)
  [ -z "$extra" ] || { echo "niri: a pasta $SRC tem mais que o binário e os arquivos da sessão e não é um checkout do git: não dá para conferir o que foi compilado ($(echo $extra))" >&2; exit 1; }
fi
if [ -n "$HEAD" ]; then
  hidden=$(git -C "$SRC" ls-files -v 2>/dev/null | grep -E '^([a-z]|S) ' | head -3)
  [ -z "$hidden" ] || { echo "niri: a pasta $SRC tem arquivos que o git foi mandado não olhar (assume-unchanged ou skip-worktree): $hidden" >&2; exit 1; }
  ignored=$(git -C "$SRC" ls-files --others --ignored --exclude-standard --directory 2>/dev/null | grep -v -E '^(target|\.codegraph)(/|$)' | head -3)
  [ -z "$ignored" ] || { echo "niri: a pasta $SRC tem arquivos ignorados fora da pasta target: $ignored" >&2; exit 1; }
fi
# "niri 26.04 (cfc21a0)": what is between the parentheses is the commit, "-modified" after it when the tree had changes
if [ "${KALANGO_SEM_BINARIOS:-0}" = 1 ]; then
  MANIFEST=${KALANGO_NIRI_MANIFESTO:-$ROOT/pecas-manifesto/niri.txt}
  SUM=$(sha256sum < "$BIN" | cut -d' ' -f1)
  grep -q "^$SUM " "$MANIFEST" 2>/dev/null || { echo "niri: o binário não é o do manifesto $MANIFEST" >&2; exit 1; }
  SAID=$(sed -n 's/^# versão: .*(\(.*\))[[:space:]]*$/\1/p' "$MANIFEST" | head -1)
else
SAID=$(LD_LIBRARY_PATH="$LIBS${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}" "$BIN" --version 2>/dev/null | sed -n '1s/^.*(\(.*\))[[:space:]]*$/\1/p')
fi
case "$SAID" in
  *[!0-9a-f]*|"") built= ;;
  *) [ "${#SAID}" -ge 7 ] && [ "${PIN#"$SAID"}" != "$PIN" ] && built=1 || built= ;;
esac
if [ -n "$built" ]; then
  if [ -n "$HEAD" ]; then
    [ "$HEAD" = "$PIN" ] || { echo "niri: o binário diz o commit fixado ($SAID), mas a pasta $SRC está em $HEAD" >&2; exit 1; }
    git -C "$SRC" diff --quiet HEAD -- . ':!.codegraph' 2>/dev/null && [ -z "$(git -C "$SRC" ls-files --others --exclude-standard -- . ':!.codegraph')" ] \
      || { echo "niri: a pasta $SRC tem mudanças ou arquivos novos sobre o commit fixado" >&2; exit 1; }
  fi
  echo "fork $PIN $REPO"; exit 0
fi
[ -n "$HEAD" ] || { echo "niri: o binário diz \"${SAID:-nada}\", não o commit fixado ${PIN:0:7}, e não há a pasta do fonte para conferir os patches" >&2; exit 1; }
# the binary of a folder with the patches by hand says "<commit or tag>-modified", and that commit is the folder's
case "$SAID" in
  *-modified) ;;
  *) echo "niri: o binário diz \"${SAID:-nada}\": não foi compilado com os patches aplicados (diria \"...-modified\")" >&2; exit 1 ;;
esac
# what comes before "-modified" is the folder's commit (7 hex digits or more of it) or a tag of exactly that commit; a
# name git would also resolve (HEAD, a branch, a shorter hash) says nothing about what was compiled
NAME=${SAID%-modified}; FROM=
case "$NAME" in
  *[!0-9a-f]*|"") ;;
  *) [ "${#NAME}" -ge 7 ] && [ "${HEAD#"$NAME"}" != "$HEAD" ] && FROM=$HEAD ;;
esac
[ -n "$FROM" ] || { git -C "$SRC" show-ref --verify -q "refs/tags/$NAME" 2>/dev/null && FROM=$(git -C "$SRC" rev-parse --verify -q "refs/tags/$NAME^{commit}" 2>/dev/null); }
[ "$FROM" = "$HEAD" ] || { echo "niri: o binário diz \"$SAID\", que não é o commit $HEAD da pasta $SRC nem uma tag dele" >&2; exit 1; }
if [ "${KALANGO_IMAGEM_PUBLICAVEL:-0}" = 1 ]; then
  echo "niri: pasta de desenvolvimento com patches à mão: \"-modified\" não prova com quais patches o binário foi compilado. Uma imagem publicável aceita só o fork no commit fixado ${PIN:0:7}" >&2; exit 1
fi
t=$(mktemp -d) || exit 1
trap 'rm -rf "$t"' EXIT
git clone -q --shared "$SRC" "$t/limpo" 2>/dev/null && git -C "$t/limpo" checkout -q "$HEAD" || { echo "niri: não deu para copiar $SRC" >&2; exit 1; }
for p in "$PATCHES"/*.patch; do
  git -C "$t/limpo" apply "$p" 2>/dev/null || { echo "niri: o binário diz \"${SAID:-nada}\", não o commit fixado ${PIN:0:7}, e $(basename "$p") não aplica sobre $HEAD" >&2; exit 1; }
done
a=$(GIT_INDEX_FILE="$t/i1" git -C "$t/limpo" add -A -- . ':!.codegraph' >/dev/null 2>&1 && GIT_INDEX_FILE="$t/i1" git -C "$t/limpo" diff --cached "$HEAD" -- . ':!.codegraph' | sha256sum)
b=$(GIT_INDEX_FILE="$t/i2" git -C "$SRC" add -A -- . ':!.codegraph' >/dev/null 2>&1 && GIT_INDEX_FILE="$t/i2" git -C "$SRC" diff --cached "$HEAD" -- . ':!.codegraph' | sha256sum)
[ -n "$a" ] && [ "$a" = "$b" ] || { echo "niri: a pasta $SRC não é o commit $HEAD com os patches de sessao/niri" >&2; exit 1; }
echo "patches $HEAD"
