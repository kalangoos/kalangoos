#!/bin/bash
# KalangoOS · imagem/niri-confere.sh tried on invented niri folders and binaries (a "niri" that only answers --version,
# as the real one does): the fork at the pinned commit is accepted, the upstream with the patches by hand is accepted,
# and every wrong niri is refused. Needs only git; touches nothing outside its temporary folder.
#
#   imagem/testar-niri-confere.sh
set -u
cd "$(dirname "$0")/.."
T=$(mktemp -d) || exit 1
trap 'rm -rf "$T"' EXIT
export GIT_AUTHOR_NAME=teste GIT_AUTHOR_EMAIL=teste@example.invalid GIT_COMMITTER_NAME=teste GIT_COMMITTER_EMAIL=teste@example.invalid
falhas=0
bin() { printf '#!/bin/sh\n[ "$1" = --version ] && echo "niri 26.04 (%s)"\n' "$2" > "$1"; chmod +x "$1"; }
# espera <ok|recusa> <what the first line says, or -> <description> <binary> <folder>
espera() {
  local want=$1 first=$2 what=$3 out rc
  out=$(imagem/niri-confere.sh "$4" "$5" 2>"$T/erro"); rc=$?
  if { [ "$want" = ok ] && [ $rc = 0 ] && [ "${out%% *}" = "$first" ]; } || { [ "$want" = recusa ] && [ $rc != 0 ] && [ -z "$out" ] && [ -s "$T/erro" ]; }; then
    echo "ok    $what"
  else
    echo "FALHOU $what (saiu $rc, disse \"$out\"; erro: $(cat "$T/erro"))"; falhas=$((falhas + 1))
  fi
}
# an "upstream" with one file, a patch over it, and a "fork" that already carries the patch and one more change
mkdir -p "$T/up" "$T/patches"
git init -q "$T/up" && printf 'um\ndois\n' > "$T/up/a.txt" && git -C "$T/up" add a.txt && git -C "$T/up" commit -q -m base
printf 'um\ndois\ntres\n' > "$T/up/a.txt" && printf 'novo\n' > "$T/up/b.txt" && git -C "$T/up" add -N b.txt
git -C "$T/up" diff > "$T/patches/0001-teste.patch"
git -C "$T/up" reset -q --hard && rm -f "$T/up/b.txt"
UP=$(git -C "$T/up" rev-parse HEAD)
git clone -q "$T/up" "$T/fork" && git -C "$T/fork" apply "$T/patches/0001-teste.patch" && printf 'mais\n' >> "$T/fork/a.txt" \
  && git -C "$T/fork" add -A && git -C "$T/fork" commit -q -m "o fork, com o patch e mais"
PIN=$(git -C "$T/fork" rev-parse HEAD)
export KALANGO_NIRI_FIXADO=$PIN KALANGO_NIRI_PATCHES=$T/patches
bin "$T/niri-fork" "${PIN:0:7}"; bin "$T/niri-mexido" "${PIN:0:7}-modified"; bin "$T/niri-outro" "${UP:0:7}"
bin "$T/niri-sem" "unknown commit"; bin "$T/niri-curto" "${PIN:0:4}"; bin "$T/niri-up-mexido" "${UP:0:7}-modified"

espera ok fork "o fork no commit fixado, com a pasta do fonte" "$T/niri-fork" "$T/fork"
espera ok fork "o fork no commit fixado, só com o binário (a montagem da CI não tem a pasta)" "$T/niri-fork" "$T/nao-existe"
[ "$(imagem/niri-confere.sh "$T/niri-fork" "$T/fork")" = "fork $PIN $(sed -n 's/^NIRI_REPO=//p' imagem/dependencias.sh)" ] \
  && echo "ok    o fork: a resposta traz o commit inteiro e o repositório" || { echo "FALHOU a resposta do fork"; falhas=$((falhas + 1)); }
espera recusa - "um binário de outro commit, sem a pasta" "$T/niri-outro" "$T/nao-existe"
espera recusa - "um binário compilado com mudanças sobre o commit fixado" "$T/niri-mexido" "$T/nao-existe"
espera recusa - "um binário que não sabe o commit" "$T/niri-sem" "$T/nao-existe"
espera recusa - "um binário com um commit curto demais para valer" "$T/niri-curto" "$T/nao-existe"
espera recusa - "o binário de outro commit com a pasta do fork (os patches não aplicam sobre ele)" "$T/niri-outro" "$T/fork"
printf 'x\n' >> "$T/fork/a.txt"
espera recusa - "o fork com um arquivo mudado na pasta" "$T/niri-fork" "$T/fork"
git -C "$T/fork" checkout -q -- a.txt && printf 'x\n' > "$T/fork/c.txt"
espera recusa - "o fork com um arquivo novo na pasta" "$T/niri-fork" "$T/fork"
rm -f "$T/fork/c.txt"
espera recusa - "o binário do commit fixado com a pasta em outro commit" "$T/niri-fork" "$T/up"
# the development folder: the upstream with the patch applied by hand
espera recusa - "o upstream sem os patches" "$T/niri-outro" "$T/up"
git -C "$T/up" apply "$T/patches/0001-teste.patch"
espera ok patches "o upstream com os patches aplicados à mão" "$T/niri-up-mexido" "$T/up"
printf 'x\n' >> "$T/up/b.txt"
espera recusa - "o upstream com os patches e mais uma mudança" "$T/niri-up-mexido" "$T/up"
[ $falhas = 0 ] && echo "niri-confere: tudo certo" || { echo "niri-confere: $falhas falha(s)"; exit 1; }
