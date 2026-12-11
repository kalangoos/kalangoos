#!/bin/bash
# KalangoOS · a lista das crates de que um app em Rust é feito, com a licença de cada uma (uma por linha: nome, versão,
# licença), para o DEPENDENCIAS.txt que vai com ele na imagem (imagem/construir.sh, inventario). Precisa das crates já
# baixadas (--offline): roda onde o app foi compilado.
#
#   imagem/lista-crates.sh PASTA-DO-APP > DEPENDENCIAS.txt
set -euo pipefail
# (só as crates do alvo do binário: sem --filter-platform, o cargo pede metadados de todas as plataformas, que numa
# máquina nova não estão baixados e o --offline falha)
(cd "$1" && cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-unknown-linux-gnu 2>/dev/null) | python3 -I -c '
import json, sys
for p in sorted(json.load(sys.stdin)["packages"], key=lambda p: (p["name"], p["version"])):
    print(p["name"], p["version"], p.get("license") or "(sem licença declarada)")'
