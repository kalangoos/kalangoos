#!/bin/bash
# What counts as a change of the ISO (imagem/iso-mudou.sh).
set -u
cd "$(dirname "$0")/.." || exit 1
falhas=0
expect() {
  want=$1; shift
  got=$(printf '%s\n' "$@" | imagem/iso-mudou.sh)
  if [ "$got" = "$want" ]; then echo "ok    $*: $got"; else echo "FALHOU $*: $got"; falhas=$((falhas + 1)); fi
}
expect nao ""
expect nao docs/PLANO.md openspec/project.md .github/workflows/regras.yml README.md
for p in crates/kalangod/src/main.rs Cargo.lock LICENSE assets/icons/a.svg docs/ISO-CONTEUDO.md sessao/niri/0001.patch imagem/pacotes.txt \
         kernel/build.sh .github/workflows/release.yml .github/actions/apt/action.yml uma-pasta-nova/x; do expect sim docs/PLANO.md "$p"; done
[ "$falhas" = 0 ] || { echo "$falhas falharam"; exit 1; }
