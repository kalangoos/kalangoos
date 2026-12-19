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
git -C "$T/up" tag -a v26.04 -m v26.04 "$UP"; bin "$T/niri-up-tag" "v26.04-modified"
git clone -q "$T/up" "$T/terceiro" && printf 'outro\n' > "$T/terceiro/z.txt" && git -C "$T/terceiro" add z.txt && git -C "$T/terceiro" commit -q -m outro
OUTRO=$(git -C "$T/terceiro" rev-parse HEAD); bin "$T/niri-terceiro" "${OUTRO:0:7}-modified"
printf '#!/bin/sh\n[ "$1" = --version ] && echo "niri 26.04 ()"\n' > "$T/niri-vazio"; chmod +x "$T/niri-vazio"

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
espera ok patches "o mesmo, com o binário dizendo a tag do commit (v26.04-modified)" "$T/niri-up-tag" "$T/up"
# "-modified" does not say which patches were compiled: a publishable image takes the fork and nothing else
KALANGO_IMAGEM_PUBLICAVEL=1 espera recusa - "imagem publicável: o upstream com os patches à mão é recusado" "$T/niri-up-mexido" "$T/up"
KALANGO_IMAGEM_PUBLICAVEL=1 espera recusa - "imagem publicável: o mesmo com a tag" "$T/niri-up-tag" "$T/up"
KALANGO_IMAGEM_PUBLICAVEL=1 espera ok fork "imagem publicável: o fork no commit fixado é aceito" "$T/niri-fork" "$T/fork"
# names git would resolve to the folder's commit, and that no build prints
git -C "$T/up" branch -q ramo; RAMO=$(git -C "$T/up" symbolic-ref --short HEAD)
bin "$T/niri-head" "HEAD-modified"; bin "$T/niri-ramo" "ramo-modified"; bin "$T/niri-ramo-atual" "$RAMO-modified"; bin "$T/niri-up-curto" "${UP:0:4}-modified"
bin "$T/niri-up-inteiro" "$UP-modified"; git -C "$T/up" tag outra-tag "$UP~0" 2>/dev/null; git -C "$T/terceiro" tag de-outro; git -C "$T/up" fetch -q "$T/terceiro" refs/tags/de-outro:refs/tags/de-outro
bin "$T/niri-tag-de-outro" "de-outro-modified"
espera recusa - "a pasta certa com o binário dizendo HEAD-modified" "$T/niri-head" "$T/up"
espera recusa - "a pasta certa com o binário dizendo o nome de um ramo" "$T/niri-ramo" "$T/up"
espera recusa - "a pasta certa com o binário dizendo o ramo atual" "$T/niri-ramo-atual" "$T/up"
espera recusa - "a pasta certa com o binário dizendo um commit de 4 letras" "$T/niri-up-curto" "$T/up"
espera recusa - "a pasta certa com o binário dizendo a tag de outro commit" "$T/niri-tag-de-outro" "$T/up"
espera ok patches "a pasta certa com o binário dizendo o commit inteiro" "$T/niri-up-inteiro" "$T/up"
# with the folder right, the binary still has to be the one built from it
espera recusa - "a pasta certa com o binário de outro commit" "$T/niri-terceiro" "$T/up"
espera recusa - "a pasta certa com o binário do commit fixado com mudanças" "$T/niri-mexido" "$T/up"
espera recusa - "a pasta certa com o binário do original sem os patches compilados" "$T/niri-outro" "$T/up"
espera recusa - "a pasta certa com um binário de versão vazia" "$T/niri-vazio" "$T/up"
espera recusa - "a pasta certa com um binário que não existe" "$T/niri-nao-existe" "$T/up"
git -C "$T/up" update-index --assume-unchanged a.txt
espera recusa - "a pasta com um arquivo que o git foi mandado não olhar" "$T/niri-up-mexido" "$T/up"
git -C "$T/up" update-index --no-assume-unchanged a.txt
mkdir -p "$T/up/.git/info" && printf '*.ign\n' > "$T/up/.git/info/exclude" && printf 'x\n' > "$T/up/escondido.ign"
espera recusa - "a pasta com um arquivo ignorado fora da pasta target" "$T/niri-up-mexido" "$T/up"
rm -f "$T/up/escondido.ign"; mkdir -p "$T/up/target" && printf 'target\n' >> "$T/up/.git/info/exclude" && printf 'x\n' > "$T/up/target/niri"
espera ok patches "a pasta target da compilação não conta" "$T/niri-up-mexido" "$T/up"
# a folder with sources that is not a git checkout
mkdir -p "$T/solto/src" "$T/so-binario/target/release" "$T/so-binario/resources" && printf 'x\n' > "$T/solto/Cargo.toml"
espera recusa - "uma pasta com fonte e sem .git, com o binário do commit fixado" "$T/niri-fork" "$T/solto"
printf 'x\n' > "$T/so-binario/target/release/niri"; for f in niri-session niri.service niri-shutdown.target; do printf 'x\n' > "$T/so-binario/resources/$f"; done
espera ok fork "uma pasta só com o binário e os arquivos da sessão (a da CI)" "$T/niri-fork" "$T/so-binario"
mkdir -p "$T/parcial/niri-config/src" "$T/parcial/target/release" && printf 'x\n' > "$T/parcial/niri-config/src/lib.rs"
espera recusa - "uma pasta sem .git com parte do fonte (só niri-config/)" "$T/niri-fork" "$T/parcial"
mkdir -p "$T/resto/resources" && printf 'x\n' > "$T/resto/resources/outro.conf"
espera recusa - "uma pasta sem .git com outro arquivo em resources" "$T/niri-fork" "$T/resto"
printf 'x\n' >> "$T/up/b.txt"
espera recusa - "o upstream com os patches e mais uma mudança" "$T/niri-up-mexido" "$T/up"
# without running the binary: the version comes from the manifest, for that very file
export KALANGO_SEM_BINARIOS=1 KALANGO_NIRI_MANIFESTO=$T/manifesto.txt
printf '#!/bin/sh\ntouch "%s/rodou"\necho "niri 26.04 (%s)"\n' "$T" "${PIN:0:7}" > "$T/niri-marca"; chmod +x "$T/niri-marca"
manifesto() { { echo "# versão: $1"; sha256sum "$2"; } > "$T/manifesto.txt"; }
manifesto "niri 26.04 (${PIN:0:7})" "$T/niri-marca"
espera ok fork "sem rodar: o manifesto diz o commit fixado" "$T/niri-marca" "$T/so-binario"
manifesto "niri 26.04 (${UP:0:7})" "$T/niri-marca"
espera recusa - "sem rodar: o manifesto diz outro commit" "$T/niri-marca" "$T/so-binario"
manifesto "niri 26.04 (${PIN:0:7})" "$T/niri-outro"
espera recusa - "sem rodar: o manifesto é de outro binário" "$T/niri-marca" "$T/so-binario"
sha256sum "$T/niri-marca" > "$T/manifesto.txt"
espera recusa - "sem rodar: o manifesto não diz a versão" "$T/niri-marca" "$T/so-binario"
rm "$T/manifesto.txt"
espera recusa - "sem rodar: não há manifesto" "$T/niri-marca" "$T/so-binario"
[ ! -e "$T/rodou" ] && echo "ok    o binário não rodou em nenhuma delas" || { echo "FALHOU o binário rodou"; falhas=$((falhas + 1)); }
[ $falhas = 0 ] && echo "niri-confere: tudo certo" || { echo "niri-confere: $falhas falha(s)"; exit 1; }
