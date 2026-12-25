#!/usr/bin/env python3
"""Some sections of testar.sh: `partes-teste.py testar.sh "26 27"` prints them, in the script's order, with the helpers
and the plain values that the skipped ones define. Without numbers it lists the sections.

A section starts at a comment `# 26. …` that opens a block of comments (the index in the middle of the script is one
block). A section that checks what another one did says so in its comment, `# (needs 15)`, and 15 comes along."""
import re, subprocess, sys

HEAD = re.compile(r"^# (\d+[a-z]?)\. (.*)")
NEEDS = re.compile(r"^# \(needs ([0-9a-z ]+)\)$", re.M)
FUNCTION = re.compile(r"^[A-Za-z_0-9]+\(\) ")
# (a value that runs nothing: no command substitution)
VALUE = re.compile(r"^[A-Z][A-Z_0-9]*=(\"[^\"$`]*(\$\{?[A-Z_]+\}?[^\"$`]*)*\"|[^\s\"'$`(]*)$")


def sections(lines):
    found, before = [], ""
    for i, line in enumerate(lines):
        m = HEAD.match(line)
        if m and not before.startswith("#"):
            found.append((m[1], m[2], i))
        before = line
    return [(n, title, i, j) for (n, title, i), j in zip(found, [s[2] for s in found[1:]] + [len(lines)])]


def whole(text):
    return subprocess.run(["bash", "-n"], input=text, text=True, capture_output=True).returncode == 0


def definitions(lines):
    out, i = [], 0
    while i < len(lines):
        if FUNCTION.match(lines[i]):
            j = i + 1
            while j < len(lines) and not whole("\n".join(lines[i:j])):
                j += 1
            out += lines[i:j]
            i = j
            continue
        if VALUE.match(lines[i]):
            out.append(lines[i])
        i += 1
    return out


def main():
    lines = open(sys.argv[1], encoding="utf-8").read().split("\n")
    all_of_them = sections(lines)
    wanted = sys.argv[2].split() if len(sys.argv) > 2 else []
    if not wanted:
        print("\n".join(f"{n:>5}  {title}" for n, title, _, _ in all_of_them))
        return
    missing = set(wanted) - {n for n, *_ in all_of_them}
    if missing:
        sys.exit("no such section: " + " ".join(sorted(missing)))
    needs = {n: " ".join(NEEDS.findall("\n".join(lines[i:j]))).split() for n, _, i, j in all_of_them}
    for n in wanted:
        wanted += [x for x in needs[n] if x not in wanted]
    for n, title, i, j in all_of_them:
        if n in wanted:
            print(f'echo "== {n}"')
            print("\n".join(lines[i:j]))
        else:
            # (a value may name another that only the whole section sets)
            print("set +u", *definitions(lines[i:j]), "set -u", sep="\n")


main()
