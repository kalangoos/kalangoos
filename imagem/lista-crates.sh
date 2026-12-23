#!/bin/bash
# KalangoOS · a lista das crates de que um app em Rust é feito, com a licença de cada uma (uma por linha: nome, versão,
# licença), para o DEPENDENCIAS.txt que vai com ele na imagem (imagem/construir.sh, inventario). Precisa das crates já
# baixadas (--offline): roda onde o app foi compilado.
#
#   imagem/lista-crates.sh PASTA-DO-APP > DEPENDENCIAS.txt
set -euo pipefail
# (só as crates do alvo do binário: sem --filter-platform, o cargo pede metadados de todas as plataformas, que numa
# máquina nova não estão baixados e o --offline falha)
T=$(cd "$(dirname "$0")" && pwd)/licencas/crates.tsv
(cd "$1" && cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-unknown-linux-gnu) | python3 -I -c '
import json, sys
known = [l.rstrip("\n").split("\t") for l in open(sys.argv[1]) if l.strip() and not l.startswith("#")]
def licence(p):
    ours = next((t for n, source, t in known if n == p["name"] and (p["source"] or "app").startswith(source)), None)
    return p.get("license") or ours or "(sem licença declarada)"
for p in sorted(json.load(sys.stdin)["packages"], key=lambda p: (p["name"], p["version"])):
    print(p["name"], p["version"], licence(p))' "$T"
