#!/usr/bin/env python3
"""Confere se a imagem tem os programas que o nosso código inicia (imagem/programas.txt, onde está o formato).

  imagem/conferir-programas.py RAIZ.tar [LISTA]     o sistema de arquivos da imagem, num tar ou numa pasta

Sai com 1 e diz cada um que falta, e cada um que a lista diz que não está e está.
"""
import os
import sys
import tarfile

# onde os nossos programas procuram: o PATH de um serviço, e os auxiliares que são chamados pelo caminho
PLACES = ("usr/bin/", "usr/sbin/", "usr/local/bin/", "usr/local/sbin/", "usr/libexec/", "usr/lib/polkit-1/", "usr/libexec/kalango/", "usr/lib/kalango/", "usr/lib/kalango/remote/")


def files(root):
    if os.path.isdir(root):
        for place in PLACES:
            folder = os.path.join(root, place)
            if os.path.isdir(folder):
                yield from (place + n for n in os.listdir(folder))
        return
    with tarfile.open(root) as t:
        for m in t:
            yield m.name.removeprefix("./")


def main(argv):
    if len(argv) not in (2, 3):
        sys.exit(__doc__)
    listed = argv[2] if len(argv) == 3 else os.path.join(os.path.dirname(os.path.abspath(__file__)), "programas.txt")
    there = {p.rsplit("/", 1)[1] for p in files(argv[1]) if p[: p.rfind("/") + 1] in PLACES}
    wrong, seen = [], 0
    for line in open(listed, encoding="utf-8"):
        words = line.split()
        if not words or words[0] in ("#", "?") or words[0].startswith("#"):
            continue
        name, mark = words[0], words[1] if len(words) > 1 else ""
        seen += 1
        if mark == "-" and name in there:
            wrong.append(f"{name}: está na imagem, e a lista diz que não")
        elif mark not in ("-", "~") and name not in there:
            wrong.append(f"{name}: não está na imagem, e o nosso código o inicia")
    if seen < 50 or len(there) < 100:
        wrong.append(f"lista ou imagem vazia? {seen} programas na lista, {len(there)} na imagem")
    print("\n".join(wrong) if wrong else f"{seen} programas conferidos, nenhum faltando")
    return 1 if wrong else 0


if __name__ == "__main__":
    sys.exit(main(sys.argv))
