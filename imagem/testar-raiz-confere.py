#!/usr/bin/env python3
"""The check of the root filesystem of packages (imagem/raiz-confere.py), with a small tree that has what hid the damage from
tar: links and empty files right after ordinary ones. Every block of the archive is taken out, one at a time."""
import contextlib, importlib.util, io, json, os, random, subprocess, sys, tarfile, tempfile

sys.dont_write_bytecode = True
HERE = os.path.dirname(os.path.abspath(__file__))
spec = importlib.util.spec_from_file_location("raiz", os.path.join(HERE, "raiz-confere.py"))
raiz = importlib.util.module_from_spec(spec)
spec.loader.exec_module(raiz)
failed = []


def say(ok, what):
    print(("ok    " if ok else "FALHOU ") + what)
    ok or failed.append(what)


with tempfile.TemporaryDirectory() as t:
    tree, good, listing, bad = (os.path.join(t, n) for n in ("raiz", "boa.tar", "boa.lista", "outra.tar"))
    os.makedirs(tree + "/usr/bin")
    random.seed(1)
    for i in range(40):
        with open(f"{tree}/usr/bin/f{i:02}", "wb") as f:
            f.write(random.randbytes(random.choice([0, 1, 511, 512, 513, 3000])))
        os.symlink(f"f{i:02}", f"{tree}/usr/bin/f{i:02}-link")
    for d in ("proc", "run", "var/cache/apt/archives"):
        os.makedirs(f"{tree}/{d}")
    os.link(tree + "/usr/bin/f03", tree + "/usr/bin/outro-nome")
    os.symlink("x" * 180, tree + "/usr/" + "n" * 150)
    open(tree + "/usr/café", "w").close()
    open(os.fsencode(tree) + b"/usr/latin-\xe9", "w").close()

    def pack(to=good, *more):
        subprocess.run(["tar", "--numeric-owner", "--format=pax", "--sort=name", "-cf", to, *more, "-C", tree, "."], check=True)

    def accepts(tar, entries=listing):
        with contextlib.redirect_stderr(io.StringIO()), contextlib.redirect_stdout(io.StringIO()):
            return raiz.main(["conferir", tar, entries]) == 0

    def bytes_accepted(data):
        with open(bad, "wb") as f:
            f.write(data)
        return accepts(bad)

    with open(listing, "w") as f, contextlib.redirect_stdout(f):
        raiz.main(["listar", tree])
    pack()
    say(accepts(good), "um arquivo inteiro")
    data = open(good, "rb").read()
    with tarfile.open(good) as a:
        members = a.getmembers()
        end = a.offset
    blocks = end // 512
    n = sum(bytes_accepted(data[:k * 512] + data[(k + 1) * 512:]) for k in range(blocks))
    say(n == 0, f"um bloco a menos, em cada uma das {blocks} posições: {n} aceitos")
    n = sum(bytes_accepted(data[:m.offset]) for m in members[1:]) + bytes_accepted(data[:end])
    say(n == 0, f"cortado na borda de cada uma das {len(members)} entradas: {n} aceitos")
    say(not bytes_accepted(data[:end] + bytes(512)), "com um só dos dois blocos do fim")
    files = [m for m in members if m.isreg() and m.size]
    n = 0
    for m in files:
        at = m.offset_data + random.randrange(m.size)
        n += bytes_accepted(data[:at] + bytes([data[at] ^ 1]) + data[at + 1:])
    say(n == 0, f"um byte trocado em cada um dos {len(files)} arquivos com conteúdo: {n} aceitos")
    pack(bad, "--exclude=./var/cache/apt/archives")
    say(accepts(bad), "sem o que o mmdebstrap limpa dentro de uma pasta: aceito")
    for what, args in (("sem a pasta /proc", ["--exclude=./proc"]), ("sem a pasta /run", ["--exclude=./run"]),
                       ("sem um arquivo", ["--exclude=./usr/bin/f07"]), ("sem um link", ["--exclude=./usr/bin/f07-link"]),
                       ("sem uma pasta inteira", ["--exclude=./usr/bin"]), ("com outro dono", ["--owner=1234"]), ("com outro modo", ["--mode=0777"])):
        pack(bad, *args)
        say(not accepts(bad), what)
    open(tree + "/usr/a-mais", "w").close()
    pack(bad)
    say(not accepts(bad), "com um arquivo a mais")
    os.remove(tree + "/usr/a-mais")
    with tarfile.open(bad, "w") as a:
        node = tarfile.TarInfo("./dev/null")
        node.type, node.devmajor, node.devminor = tarfile.CHRTYPE, 1, 3
        a.addfile(node)
        a.add(tree, ".")
    say(not accepts(bad), "com um nó de dispositivo")
    say(not accepts(good, t + "/nao-existe"), "sem a lista")
    open(bad, "w").close()
    say(not accepts(good, bad), "com a lista vazia")
    say(not accepts(bad), "um arquivo vazio")
    say(not accepts(t + "/nao-existe"), "nenhum arquivo")

sys.exit(f"{len(failed)} falharam" if failed else 0)
