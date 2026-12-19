#!/bin/bash
# KalangoOS · as licenças do código em C, C++ ou assembly que vai dentro de um app em Rust: as crates que trazem o fonte de
# uma biblioteca (OpenSSL, libsodium, zstd…) e a compilam para dentro do binário. O campo "license" da crate fala da crate,
# e a biblioteca tem a dela: aqui saem os textos que estão junto do fonte. Uma crate sem nenhum texto usa o de
# imagem/licencas/CRATE.txt; sem ele, falha. Precisa das crates já baixadas: roda onde o app foi compilado.
#
#   imagem/licencas-c.sh PASTA-DO-APP [opções do cargo metadata, as mesmas --features da compilação] > LICENCAS-C.txt
set -euo pipefail
D=$(cd "$(dirname "$0")" && pwd); app=$1; shift
T=$(mktemp); trap 'rm -f "$T"' EXIT
(cd "$app" && cargo metadata --format-version 1 --locked --offline --filter-platform x86_64-unknown-linux-gnu "$@") > "$T"
python3 -I - "$T" "$D/licencas" <<'P'
import json, os, sys
meta, ours = json.load(open(sys.argv[1])), sys.argv[2]
nodes = {n["id"]: n for n in meta["resolve"]["nodes"]}
used, todo = set(), list(meta["workspace_members"])
while todo:
    i = todo.pop()
    if i not in used:
        used.add(i)
        todo += [d["pkg"] for d in nodes[i]["deps"] if any(k["kind"] != "dev" for k in d["dep_kinds"])]
bad, out = [], []
for p in sorted((p for p in meta["packages"] if p["id"] in used and p["source"]), key=lambda p: (p["name"], p["version"])):
    root = os.path.dirname(p["manifest_path"]); code, texts = 0, []
    for d, dirs, files in os.walk(root):
        dirs[:] = sorted(x for x in dirs if x not in ("tests", "test", "testdata", "examples", "fuzz", ".git", "external"))
        code += sum(f.endswith((".c", ".cc", ".cpp", ".S", ".asm")) for f in files)
        texts += [os.path.join(d, f) for f in sorted(files) if f.lower().startswith(("license", "licence", "copying", "copyright", "readme.ijg", "notice", "patents"))]
    if not code:
        continue
    if not any(not os.path.basename(f).lower().startswith(("notice", "patents")) for f in texts):
        own = f'{ours}/{p["name"]}.txt'
        if not os.path.exists(own):
            bad.append(f'{p["name"]} {p["version"]} ({p.get("license")}): tem código em C e nenhum texto de licença'); continue
        texts.append(own)
    out.append((f'{p["name"]} {p["version"]}', [(os.path.relpath(f, root) if f.startswith(root) else "imagem/licencas/" + os.path.basename(f), f) for f in texts]))
if bad:
    sys.exit("\n".join(bad))
print("Código em C, C++ ou assembly compilado para dentro do programa, e a licença de cada um:\n")
for name, files in out:
    print("  " + name)
for name, files in out:
    for rel, f in files:
        print("\n" + "=" * 100); print(f"{name}: {rel}"); print("=" * 100 + "\n"); print(open(f, errors="replace").read().strip())
P
