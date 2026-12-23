#!/usr/bin/env python3
# KalangoOS · confere o firmware da imagem: cada arquivo que um módulo do nosso kernel declara (modinfo -F firmware) está
# lá, ou está na lista do que falta de propósito (imagem/firmware-ausente.txt). Numa VM nada pede firmware: sem esta
# conferência, uma imagem sem Wi-Fi e sem vídeo em computadores de verdade passa em todos os testes.
#
# Uso:
#   python3 imagem/conferir-firmware.py RAIZ               a raiz de um sistema (/ no sistema que está rodando)
#   python3 imagem/conferir-firmware.py imagem.tar         a imagem que o construir.sh monta
#   ... --ausentes                                         só mostra o que falta, uma linha por arquivo (para rever a lista)
import fnmatch
import os
import re
import subprocess
import sys
import tarfile
import tempfile

HERE = os.path.dirname(os.path.abspath(__file__))
FIRMWARE = "usr/lib/firmware/"
PACKED = re.compile(r"\.(zst|xz)$")
MODULE = re.compile(r"^usr/lib/modules/[^/]+/.*\.ko(\.zst|\.xz|\.gz)?$")


def clean(nome):
    nome = nome.removeprefix("./").lstrip("/")
    return "usr/" + nome if nome.startswith("lib/") else nome


def declared(paths, root):
    """(módulo, firmware) de cada módulo."""
    pairs = set()
    for i in range(0, len(paths), 500):
        o = subprocess.run(["/sbin/modinfo", *paths[i:i + 500]], capture_output=True, text=True, env={**os.environ, "LC_ALL": "C"})
        if o.returncode != 0:
            raise SystemExit(f"modinfo: {o.stderr.strip()[:300]}")
        module = ""
        for line in o.stdout.splitlines():
            field, _, value = line.partition(":")
            if field == "filename":
                module = re.sub(r"\.ko(\.\w+)?$", "", os.path.relpath(value.strip(), root).split("/kernel/")[-1])
            elif field == "firmware":
                pairs.add((module, value.strip()))
    return pairs


def resolved(files, links):
    """Every name a driver can open: the files, and what the links (to files, or to folders) lead to."""
    present, size = set(files), -1
    while size != len(present):  # (a link may lead to another link: again until nothing new appears)
        size = len(present)
        under = {}
        for x in present:
            folder = os.path.dirname(x)
            while folder:
                under.setdefault(folder, []).append(x)
                folder = os.path.dirname(folder)
        for name, dest in links.items():
            if dest in present:
                present.add(name)
            present.update(name + x[len(dest):] for x in under.get(dest, ()))
    return {PACKED.sub("", x[len(FIRMWARE):]) for x in present if x.startswith(FIRMWARE)}


def from_folder(root):
    files, links, modules = set(), {}, []
    for base, folders, names in os.walk(os.path.join(root, FIRMWARE)):
        for f in names + folders:
            c = os.path.join(base, f)
            name = os.path.relpath(c, root)
            if os.path.islink(c):
                links[name] = link(name, os.readlink(c))
            elif f in names:
                files.add(name)
    for base, _, names in os.walk(os.path.join(root, "usr/lib/modules")):
        modules += [os.path.join(base, f) for f in names if MODULE.match(os.path.relpath(os.path.join(base, f), root))]
    return resolved(files, links), declared(sorted(modules), root)


def link(name, dest):
    return clean(dest) if dest.startswith("/") else os.path.normpath(os.path.join(os.path.dirname(name), dest))


def from_tar(archive):
    files, links, modules = set(), {}, []
    with tempfile.TemporaryDirectory(dir=os.path.dirname(os.path.abspath(archive))) as d, tarfile.open(archive) as t:
        for m in t:
            n = clean(m.name)
            if n.startswith(FIRMWARE) and m.issym():
                links[n] = link(n, m.linkname)
            elif n.startswith(FIRMWARE) and not m.isdir():
                files.add(n)
            elif m.isfile() and MODULE.match(n):
                target = os.path.join(d, n)
                os.makedirs(os.path.dirname(target), exist_ok=True)
                with open(target, "wb") as f:
                    f.write(t.extractfile(m).read())
                modules.append(target)
        return resolved(files, links), declared(sorted(modules), d)


# What a driver asks for by a name it makes up while running, so no module declares it: one example of each must be there.
MADE_UP_NAMES = ["intel/sof/sof-tgl.ri", "intel/sof-tplg/sof-hda-generic.tplg", "intel/sof-ipc4/mtl/sof-mtl.ri", "intel/ibt-*.sfi", "rtl_bt/rtl88*_fw.bin", "qca/*", "cirrus/cs35l41-*", "regulatory.db", "regulatory.db.p7s"]


def known_absences():
    """(módulo, firmware) que faltam de propósito: cada linha diz `módulo firmware`, os dois com curingas."""
    rules = []
    for n, line in enumerate(open(os.path.join(HERE, "firmware-ausente.txt"), encoding="utf-8"), 1):
        line = line.split("#")[0].split()
        if line:
            if len(line) != 2:
                raise SystemExit(f"firmware-ausente.txt:{n}: escreva `módulo firmware`")
            rules.append((n, *line))
    return rules


def check(present, pairs, rules):
    """O que falta sem estar na lista, e as regras da lista que já não servem para nada."""
    def found(f):
        # (iwlwifi declares only the newest version it accepts and, without it, opens the older ones of the same family)
        family = re.match(r"(iwlwifi-.+-)c?\d+\.ucode$", f)
        if family:
            return any(x.startswith(family[1]) and x.endswith(".ucode") for x in present)
        return f in present or (any(c in f for c in "*?[") and any(fnmatch.fnmatchcase(x, f) for x in present))
    missing, used = [], set()
    for module, f in sorted(pairs):
        if found(f):
            continue
        n = next((n for n, m, a in rules if fnmatch.fnmatchcase(module.split("/")[-1], m) and fnmatch.fnmatchcase(f, a)), None)
        if n is None:
            missing.append((module, f))
        else:
            used.add(n)
    return missing, [r for r in rules if r[0] not in used]


def main():
    where = next((a for a in sys.argv[1:] if not a.startswith("--")), "/")
    present, pairs = from_tar(where) if os.path.isfile(where) else from_folder(where)
    if "--ausentes" in sys.argv:
        for m, f in check(present, pairs, [])[0]:
            print(f"{m}\t{f}")
        return 0
    missing, stale = check(present, pairs, known_absences())
    print(f"firmware: {len(present)} arquivos na imagem, {len({f for _, f in pairs})} pedidos por {len({m for m, _ in pairs})} módulos, {len(missing)} faltando")
    if len(present) < 1000 or len(pairs) < 1000:
        print("poucos demais para ser uma imagem inteira: o linux-firmware ou os módulos do kernel não entraram")
        return 1
    missing += [("—", f) for f in MADE_UP_NAMES if not fnmatch.filter(present, f)]
    for m, f in missing[:60]:
        print(f"  falta {f} (módulo {m})")
    for n, m, a in stale:
        print(f"  imagem/firmware-ausente.txt:{n}: `{m} {a}` já não falta em nada: apague a linha")
    return 1 if missing or stale else 0


if __name__ == "__main__":
    sys.exit(main())
