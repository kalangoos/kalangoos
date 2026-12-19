#!/usr/bin/env python3
"""KalangoOS: the root filesystem of Ubuntu packages (raiz.tar, stage 1 of imagem/construir.sh) holds what was installed.

    raiz-confere.py listar <folder>                prints the list of the tree, taken before anything is archived
    raiz-confere.py conferir <raiz.tar> <list>     compares the archive with that list, member by member

The SHA-256 of the cache's manifest says only that the file is the one that was saved. One that was already damaged when it
was written passes it, and tar itself may read it to the end: with a block missing, the file before the gap swallows the
header after it, and when the next one is a link or an empty file the reading goes on as if nothing had happened.

Compared: the path, type, mode and owner of each entry, the target of a link, the size and the SHA-256 of each file. Not
compared: dates and extended attributes. A path in the list and not in the archive, or the other way round, is refused, but
for what mmdebstrap clears after its last hook (CLEARED: the folders must be there, with anything in them); and so is an archive without its two closing blocks of zeros.
"""
import hashlib, json, os, stat, sys, tarfile

# what is mounted while the hooks run, and what mmdebstrap takes out, or puts back as it was, between its last hook and the archive
CLEARED = ("dev", "proc", "sys", "run", "tmp", "var/lib/apt/lists", "var/cache/apt", "var/cache/ldconfig/aux-cache", "var/log/dpkg.log",
           "var/log/alternatives.log", "var/log/apt", "etc/machine-id", "var/lib/dbus/machine-id", "etc/apt/apt.conf.d/00mmdebstrap",
           "usr/sbin/policy-rc.d")


def cleared(path):
    return any(path == c or path.startswith(c + "/") for c in CLEARED)


def digest(f):
    h, size = hashlib.sha256(), 0
    while block := f.read(1 << 20):
        h.update(block)
        size += len(block)
    return size, h.hexdigest()


def tree(root):
    """path -> [type, mode, uid, gid, target or size, sha]"""
    out = {}
    pending = [""]
    while pending:
        rel = pending.pop()
        full = os.path.join(root, rel) if rel else root
        s = os.lstat(full)
        base = [stat.S_IMODE(s.st_mode), s.st_uid, s.st_gid]
        if stat.S_ISDIR(s.st_mode):
            out[rel or "."] = ["d", *base]
            pending += [os.path.join(rel, n) for n in os.listdir(full)] if not cleared(rel) else []
        elif stat.S_ISLNK(s.st_mode):
            out[rel] = ["l", *base[1:], os.readlink(full)]
        elif stat.S_ISREG(s.st_mode):
            with open(full, "rb") as f:
                out[rel] = ["f", *base, *digest(f)]
        else:
            out[rel] = ["other", *base]
    # (while the hooks run, mmdebstrap keeps the real one under another name)
    if real := out.pop("usr/sbin/start-stop-daemon.REAL", None):
        out["usr/sbin/start-stop-daemon"] = real
    return out


class Damaged(Exception):
    pass


def archive(path):
    out = {}
    with open(path, "rb") as raw, tarfile.open(fileobj=raw, mode="r:", errorlevel=2) as t:
        for m in t:
            name = os.path.normpath(m.name)
            base = [stat.S_IMODE(m.mode), m.uid, m.gid]
            if name in out:
                raise Damaged(f"{name}: duas vezes")
            if m.isdir():
                out[name] = ["d", *base]
            elif m.issym():
                out[name] = ["l", *base[1:], m.linkname]
            elif m.islnk():
                target = os.path.normpath(m.linkname)
                if out.get(target, [""])[0] != "f":
                    raise Damaged(f"{name}: link para {target}, que não veio antes")
                out[name] = out[target]
            elif m.isreg():
                size, sha = digest(t.extractfile(m))
                if size != m.size:
                    raise Damaged(f"{name}: cortado")
                out[name] = ["f", *base, size, sha]
            else:
                raise Damaged(f"{name}: nó de dispositivo ou tipo desconhecido")
            t.members = []
        # (the reader stops at the first header it does not understand, and says nothing)
        raw.seek(0, 2)
        end = raw.tell()
        raw.seek(t.offset if t.offset % 512 == 0 else end)
        zeros = 0
        while block := raw.read(1 << 20):
            if block.count(0) != len(block):
                raise Damaged(f"ilegível a partir do byte {t.offset}, depois de {len(out)} entradas")
            zeros += len(block)
        return out, zeros


def check(path, list_path):
    with open(list_path, encoding="utf-8") as f:
        wanted = dict(json.loads(line) for line in f)
    if len(wanted) < 2:
        raise Damaged("a lista da árvore está vazia")
    found, zeros = archive(path)
    for name, entry in wanted.items():
        if cleared(name):
            # (what is inside may differ, but the folder itself is needed: nothing can be mounted on a /proc that is not there)
            if name in CLEARED and entry[0] == "d" and found.get(name, [""])[0] != "d":
                raise Damaged(f"falta a pasta {name}")
            continue
        if name not in found:
            raise Damaged(f"falta {name}")
        if found[name] != entry:
            raise Damaged(f"{name} difere: {found[name]}, era {entry}")
    for name in found:
        if name not in wanted and not cleared(name):
            raise Damaged(f"{name} sobra")
    if zeros < 1024:
        raise Damaged("sem os dois blocos de zeros do fim")
    return len(found)


def main(args):
    if len(args) == 2 and args[0] == "listar":
        for name, entry in sorted(tree(args[1]).items()):
            print(json.dumps([name, entry]))
        return 0
    if len(args) == 3 and args[0] == "conferir":
        try:
            n = check(args[1], args[2])
        except Exception as e:  # whatever goes wrong, the root is not used
            print(f"raiz de pacotes {args[1]}: {type(e).__name__}: {e}".encode("utf-8", "replace").decode(), file=sys.stderr)
            return 1
        print(f"raiz de pacotes: {n} entradas iguais à árvore que foi montada")
        return 0
    print("uso: raiz-confere.py listar <pasta> | conferir <raiz.tar> <lista>", file=sys.stderr)
    return 2


if __name__ == "__main__":
    sys.exit(main(sys.argv[1:]))
