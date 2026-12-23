#!/bin/bash
# KalangoOS · did anything the ISO is made of change? Reads the paths of the changed files, one per line, and prints "sim" or
# "nao". Everything counts but what is known to be only text of the repository, or checks of the CI: something new counts
# until it is listed here.
set -euo pipefail
changed=nao
while IFS= read -r p; do
  case "$p" in
    docs/ISO-CONTEUDO.md|.github/workflows/release.yml|.github/actions/*) changed=sim ;;
    docs/*|openspec/*|.github/*|README.md|README.*.md|CONTRIBUTING.md|AGENTS.md|CLAUDE.md) ;;
    "") ;;
    *) changed=sim ;;
  esac
done
echo "$changed"
