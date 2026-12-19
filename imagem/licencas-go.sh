#!/bin/bash
# KalangoOS · as licenças dos módulos de que um programa em Go é feito. Eles vão ligados dentro do binário, e cada licença
# pede que o texto dela acompanhe a cópia. A lista (módulo, versão e soma) é a que o compilador gravou no próprio binário
# (go version -m); os textos vêm dos mesmos módulos, baixados nessas versões, e a soma de cada um tem de ser a do binário.
# Sem nenhum texto para um módulo, falha. Precisa de rede e do go.
#
#   imagem/licencas-go.sh BINÁRIO > LICENCAS.txt
#   imagem/licencas-go.sh --lista SAÍDA-DE-go-version-m > LICENCAS.txt
set -euo pipefail
T=$(mktemp -d); trap 'chmod -R u+w "$T"; rm -rf "$T"' EXIT
if [ "$1" = --lista ]; then cp "$2" "$T/lista"; else go version -m "$1" > "$T/lista"; echo "Do binário com o SHA-256 $(sha256sum < "$1" | cut -d' ' -f1)"; fi
# "dep módulo versão soma", ou, quando outro o substitui, a linha "=> módulo versão soma" logo abaixo
awk -F'\t' '$2=="dep"{if(m)print m; m=$3"@"$4"\t"$5} $2=="=>"{m=$3"@"$4"\t"$5} END{if(m)print m}' "$T/lista" | sort > "$T/modulos"
[ -s "$T/modulos" ] || { echo "nenhum módulo na lista: não é um programa em Go?" >&2; exit 1; }
if cut -f2 "$T/modulos" | grep -qv '^h1:'; then echo "há um módulo sem soma no binário: não sei de que fonte veio" >&2; exit 1; fi
mkdir "$T/vazio"
(cd "$T/vazio" && cut -f1 "$T/modulos" | GOFLAGS='' GOTOOLCHAIN=local GOMODCACHE="$T/cache" xargs go mod download -json) > "$T/baixados"
goroot=$(go env GOROOT)
python3 -I - "$T" "$goroot" <<'P'
import json, os, sys
t, goroot = sys.argv[1:]
wanted = dict(l.rstrip("\n").split("\t") for l in open(f"{t}/modulos"))
text, got, at = open(f"{t}/baixados").read(), {}, 0
while text[at:].strip():
    at += len(text[at:]) - len(text[at:].lstrip())
    m, at = json.JSONDecoder().raw_decode(text, at)
    got[f'{m["Path"]}@{m["Version"]}'] = m
bad, groups = [], {}
def add(what, folder):
    names = sorted(f for f in os.listdir(folder) if f.lower().split(".")[0].split("-")[0] in ("license", "licence", "copying", "notice", "patents", "copyright") and os.path.isfile(f"{folder}/{f}"))
    if not any(not n.lower().startswith(("notice", "patents")) for n in names):
        bad.append(f"{what}: sem o texto da licença"); return
    groups.setdefault("\n".join(open(f"{folder}/{n}", errors="replace").read().strip() + "\n" for n in names), []).append(what)
for m, total in wanted.items():
    g = got.get(m, {})
    if g.get("Sum") != total or not g.get("Dir"):
        bad.append(f"{m}: não veio com a soma do binário ({g.get('Error') or g.get('Sum')})"); continue
    add(m, g["Dir"])
# (a biblioteca padrão e o runtime do Go também vão dentro; a licença é a mesma em todas as versões)
version = open(f"{t}/lista").readline().split(": ")[-1].strip()
add(f"Go ({version}): a biblioteca padrão e o runtime", goroot if os.path.exists(f"{goroot}/LICENSE") else got.get(next((m for m in wanted if m.startswith("golang.org/x/")), ""), {}).get("Dir", goroot))
if bad:
    sys.exit("\n".join(bad))
for body, who in sorted(groups.items(), key=lambda g: g[1]):
    print("=" * 100); print("\n".join(who)); print("=" * 100); print(); print(body)
P
