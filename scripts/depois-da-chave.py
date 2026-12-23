#!/usr/bin/env python3
"""What runs in a job after a step that receives a secret.

A job that got the key of a private repository must not then run, with the runner's powers, what third parties wrote or
what we compiled: the runner keeps the secrets until the job ends, and gives an action its inputs again in its final step.
For every workflow this checks that

  1. a secret is used only to ask whether there is one, or in the environment of a `run:` step (never by an action, which
     may have a final step, nor by a whole job);
  2. from that step on, no action is used but those in ACTIONS, and every program the steps run, followed through the
     scripts of this repository, is one of the runner's image, of Ubuntu's packages, or a line of SPECIAL with its reason.
  3. before that step, in the same job, no action comes from outside GitHub, also through an action of ours: it may leave a
     service or a final step running. (The `run:` steps before the key are not read: nothing of theirs may be left running.)

It reads shell with a small reader of its own, and what it does not recognise fails: the lists below are the only way in.
It is a reading, made to catch a mistake, not a wall against who writes these files: what a listed program is told to run
by its own means (an awk program, a git alias) is not followed.

  scripts/depois-da-chave.py            check (prints the programs of each step)
  scripts/depois-da-chave.py --teste    the checks of the check
"""
import ast, re, sys
from pathlib import Path
import yaml

ROOT = Path(__file__).resolve().parent.parent
ACTIONS = {"actions/upload-artifact"}
BUILTINS = set("""[ . : alias break cd continue declare echo eval exec exit export false getopts hash local mapfile printf pwd read
    readonly return set shift shopt source test trap true type ulimit umask unset wait kill command jobs disown let""".split()) - {"eval", "source"}
# the runner's image (ubuntu-24.04) and what the job installs with apt, all from Ubuntu's archive
SYSTEM = set("""awk base64 basename cat chgrp chmod chown cmp comm cp curl cut date dd df diff dirname dpkg dpkg-deb du env file find
    getent gh git grep gzip head hostname id install jq ln ls mkdir mkfifo mktemp mv nproc numfmt openssl pgrep pkill ps readelf readlink
    realpath rm rmdir md5sum sed seq sha256sum shuf sleep sort split stat strings strip sync sysctl systemctl tac tail tar tee touch tr
    truncate uname uniq useradd visudo wc which xz zcat zstd zstdcat docker
    mmdebstrap sqfstar mksquashfs unsquashfs mkfs.ext4 mkfs.vfat mcopy mmd mformat mdir xorriso grub-mkrescue grub-mkstandalone grub-mkimage
    qemu-system-x86_64 qemu-img python3""".split())
# programs that run another: how many options take a value, and then the program is what comes next
WRAPPERS = {"sudo": "ugpCDhrt", "env": "uCS", "nohup": "", "nice": "n", "ionice": "cnp", "timeout": "ks", "xargs": "IPnLdsaE", "setsid": "",
            "fakeroot": "lfsi", "exec": "a", "command": "", "stdbuf": "ioe", "time": "fo"}
# (where, what): why. Nothing else that is not a plain name of the lists above may run
SPECIAL = {
    ("release.yml", "cargo"): "the Rust toolchain of the job; `cargo fetch` only downloads the crates, and the build is in the box",
    ("imagem/lista-crates.sh", "cargo"): "`cargo metadata` reads the manifests; nothing of the crates runs",
    ("imagem/compilar-isolado.sh", "cargo"): "`cargo fetch`, as above",
    ("imagem/compilar-isolado.sh", "rustc"): "`rustc --print sysroot`",
    ("imagem/conferir-firmware.py", "/sbin/modinfo"): "Ubuntu's program of the runner; it only reads the modules of our kernel, out of the image",
    ("imagem/compilar-isolado.sh", "bwrap"): "the box itself: what it runs is in it",
}
# a line that runs a binary only when the step does not say KALANGO_SEM_BINARIOS=1 (the script checks it, and its test too)
NOT_RUN = {("imagem/niri-confere.sh", '"$BIN"')}
# a folder of ours in front of the others, for one step: imagem/construir.sh writes there one script, that calls /usr/bin/xorriso
PATHS = {("imagem/construir.sh", 'PATH="$GRANDE:$PATH"')}
# mmdebstrap's own commands in a hook: they copy files in and out of the root
UPLOAD = re.compile(r"upload (imagem/[a-z0-9-]+\.py) (/tmp/[a-z0-9-]+\.py)")
RUN_UPLOADED = re.compile(r'python3 -I "\$1(/tmp/[a-z0-9-]+\.py)"(?: [a-z]+)?(?: "\$1")?(?: > "\$1/tmp/[a-z]+\.lista")?')
HOOK_COMMANDS = {"copy-in", "copy-out", "sync-in", "sync-out", "tar-in", "tar-out", "upload", "download"}
# inside the root that mmdebstrap makes (a process namespace of its own): Ubuntu's tools, on Ubuntu's packages and our kernel
IN_ROOT = set("""chpasswd passwd useradd usermod groupadd getent dpkg locale-gen systemctl glib-compile-schemas update-desktop-database
    update-initramfs lsinitramfs update-grub ldconfig fc-cache gtk-update-icon-cache apt-get apt-mark apt-cache ln rm mkdir chown chmod""".split())
KEYWORDS = {"if", "then", "else", "elif", "fi", "while", "until", "do", "done", "{", "}", "!", "time", "coproc"}


class Unreadable(Exception):
    pass


class Shell:
    """The simple commands of a piece of shell: lists of raw words, those inside substitutions included."""

    def __init__(self, text):
        self.s, self.i, self.out, self.functions, self.heredocs = text, 0, [], set(), []
        self.parse(None)

    def peek(self, n=1):
        return self.s[self.i:self.i + n]

    def blank(self):
        while self.i < len(self.s):
            if self.peek() in " \t\r":
                self.i += 1
            elif self.peek(2) == "\\\n":
                self.i += 2
            elif self.peek() == "#":
                while self.i < len(self.s) and self.peek() != "\n":
                    self.i += 1
            else:
                return

    def newline(self):
        self.i += 1
        for end, tabs, literal in self.heredocs:
            body = []
            while True:
                if self.i >= len(self.s):
                    raise Unreadable(f"heredoc without its end: {end}")
                j = self.s.find("\n", self.i)
                j = len(self.s) if j < 0 else j
                line, self.i = self.s[self.i:j], j + 1
                if (line.lstrip("\t") if tabs else line) == end:
                    break
                body.append(line)
            if not literal:
                self.expansions("\n".join(body))
        self.heredocs = []

    def expansions(self, text):
        """The command substitutions of a text that the shell expands."""
        sub = Shell("")
        sub.s, sub.i = text, 0
        while sub.i < len(text):
            if sub.peek() == "\\":
                sub.i += 2
            elif sub.peek() in "$`":
                sub.dollar()
            else:
                sub.i += 1
        self.out += sub.out

    def dollar(self):
        """At a `$` or a backquote: past it, reading the commands inside."""
        if self.peek() == "`":
            j = self.s.index("`", self.i + 1)
            self.out += Shell(self.s[self.i + 1:j]).out
            self.i = j + 1
        elif self.peek(3) == "$((":
            depth, self.i = 2, self.i + 3
            while depth:
                c = self.peek()
                if not c:
                    raise Unreadable("arithmetic without its end")
                if c == "$" or c == "`":
                    self.dollar()
                    continue
                depth += (c == "(") - (c == ")")
                self.i += 1
        elif self.peek(2) == "$(":
            self.i += 2
            self.parse(")")
        elif self.peek(2) == "${":
            self.i += 2
            while self.peek() != "}":
                c = self.peek()
                if not c:
                    raise Unreadable("${ without its end")
                if c == "\\":
                    self.i += 2
                elif c in "$`":
                    self.dollar()
                elif c == '"':
                    self.quoted()
                elif c == "'":
                    self.i = self.s.index("'", self.i + 1) + 1
                else:
                    self.i += 1
            self.i += 1
        else:
            self.i += 1

    def quoted(self):
        self.i += 1
        while self.peek() != '"':
            if not self.peek():
                raise Unreadable("a quote without its end")
            if self.peek() == "\\":
                self.i += 2
            elif self.peek() in "$`":
                self.dollar()
            else:
                self.i += 1
        self.i += 1

    def word(self):
        start = self.i
        while self.i < len(self.s):
            c = self.peek()
            if c in " \t\r\n;&|":
                break
            if c in "<>":
                if self.peek(2) in ("<(", ">(") :
                    self.i += 2
                    self.parse(")")
                    continue
                break
            if c == "(":
                # an array, or an extended pattern; `name()` is seen by who called
                before = self.s[start:self.i]
                if before.endswith("="):
                    self.array()
                    continue
                break
            if c == ")":
                break
            if c == "\\":
                self.i += 2
            elif c == '"':
                self.quoted()
            elif c == "'":
                self.i = self.s.index("'", self.i + 1) + 1
            elif c in "$`":
                if self.peek(2) == "$'":
                    self.i += 2
                    while self.peek() != "'":
                        self.i += 2 if self.peek() == "\\" else 1
                    self.i += 1
                else:
                    self.dollar()
            else:
                self.i += 1
        return self.s[start:self.i]

    def array(self):
        self.i += 1
        while True:
            self.blank()
            if self.peek() == ")":
                self.i += 1
                return
            if self.peek() == "\n":
                self.newline()
                continue
            before = self.i
            w = self.word()
            if self.i == before:
                raise Unreadable(f"an array: {self.s[self.i:self.i + 30]!r}")
            self.out.append(["\0arg", w])

    def redirect(self):
        """At `<` or `>` (a file number may have come before)."""
        m = re.compile(r"<<-|<<<|<<|<>|<&|<|>>|>&|>\||>").match(self.s, self.i)
        self.i = m.end()
        self.blank()
        target = self.word()
        if m.group() in ("<<", "<<-"):
            literal = any(c in target for c in "'\"\\")
            self.heredocs.append((re.sub(r"['\"\\]", "", target), m.group() == "<<-", literal))

    def parse(self, until):
        words, cases = [], []

        def end():
            nonlocal words
            if words:
                self.out.append(words)
            words = []

        while True:
            self.blank()
            c = self.peek()
            if not c:
                end()
                if until or cases:
                    raise Unreadable("ends in the middle")
                return
            if cases and cases[-1] == "pattern" and not words:
                # `a|b)` or `esac`
                if c == "\n":
                    self.newline()
                    continue
                if c in "(|":
                    self.i += 1
                    continue
                if c == ")":
                    self.i += 1
                    cases[-1] = "body"
                    continue
                w = self.word()
                if w == "esac":
                    cases.pop()
                elif not w:
                    raise Unreadable(f"a case pattern: {self.s[self.i:self.i + 30]!r}")
                continue
            if c == "\n":
                end()
                self.newline()
            elif self.peek(2) == ";;":
                end()
                self.i += 2
                if not cases:
                    raise Unreadable(";; outside a case")
                cases[-1] = "pattern"
            elif c in ";|":
                end()
                self.i += 1
            elif c == "&":
                if self.peek(2) == "&>":
                    self.i += 1
                    self.redirect()
                else:
                    end()
                    self.i += 1
            elif c in "<>" and self.peek(2) not in ("<(", ">("):
                self.redirect()
            elif c == ")":
                end()
                self.i += 1
                if until == ")":
                    return
                raise Unreadable("a ) without its (")
            elif c == "(":
                if len(words) == 1 and re.match(r"\(\s*\)", self.s[self.i:]):
                    self.functions.add(words[0])
                    self.i += re.match(r"\(\s*\)", self.s[self.i:]).end()
                    words = []
                elif words:
                    raise Unreadable(f"a ( after {words[:3]}")
                else:
                    self.i += 1
                    self.parse(")")
            else:
                before = self.i
                w = self.word()
                if self.i == before:
                    raise Unreadable(f"{self.s[self.i:self.i + 30]!r}")
                if w.isdigit() and self.peek() in "<>" and self.peek():
                    continue   # (the number of a redirection)
                if not words and w in KEYWORDS:
                    continue
                if not words and w == "function":
                    self.blank()
                    self.functions.add(self.word())
                    continue
                if not words and w in ("for", "select"):
                    # the list: its substitutions are read, its words are not commands
                    while self.peek() not in ";\n" or not self.peek():
                        self.blank()
                        if not self.peek():
                            raise Unreadable("a for without its end")
                        if self.peek() in ";\n":
                            break
                        if self.peek() in "()":
                            raise Unreadable("for ((")
                        self.word()
                    continue
                if not words and w == "case":
                    self.blank()
                    self.word()
                    self.blank()
                    if self.word() != "in":
                        raise Unreadable("a case without in")
                    cases.append("pattern")
                    continue
                if not words and w == "[[":
                    while True:
                        self.blank()
                        if self.peek() == "\n":
                            self.newline()
                            continue
                        if self.peek() in "&|()<>" and self.peek():
                            self.i += 1
                            continue
                        x = self.word()
                        if x == "]]":
                            break
                        if not x:
                            raise Unreadable("[[ without ]]")
                    continue
                if not words and re.match(r"^[A-Za-z_][A-Za-z0-9_]*(\[[^]]*\])?\+?=", w):
                    self.out.append(["\0set", w])
                    continue
                words.append(w)


def plain(w):
    """A word without its quotes, or None when the shell would put something in it."""
    if re.search(r"[$`]", re.sub(r"'[^']*'", "", w)):
        return None
    return re.sub(r"\\(.)", r"\1", w.replace("'", "").replace('"', ""))


def unquoted(w):
    """The text of one quoted word, as the shell it goes to reads it ($ kept)."""
    if len(w) > 1 and w[0] == w[-1] and w[0] in "'\"":
        w = re.sub(r'\\(["$`\\])', r"\1", w[1:-1]) if w[0] == '"' else w[1:-1]
    return w


class Audit:
    def __init__(self, root=ROOT):
        self.root, self.bad, self.programs, self.seen = root, [], {}, set()
        self.no_binaries = False

    def fail(self, where, what):
        self.bad.append(f"{where}: {what}")

    def ran(self, where, name):
        self.programs.setdefault(where, set()).add(name)

    def repo_file(self, w):
        w = re.sub(r'^"?\$\{?(ROOT|GITHUB_WORKSPACE|PWD)\}?"?/', "", w.replace('"', "")).removeprefix("./")
        if re.search(r"[$`*?]", w) or w.startswith("/") or ".." in w:
            return None
        p = self.root / w
        return w if p.is_file() and not any(x in ("target", ".deps", "apps") for x in p.relative_to(self.root).parts) else None

    def script(self, name):
        if name in self.seen:
            return
        self.seen.add(name)
        text = (self.root / name).read_text()
        first = text.split("\n", 1)[0]
        if name.endswith(".py") or "python" in first:
            self.python(name, text)
        elif name.endswith(".sh") or re.match(r"#!.*\b(ba)?sh\b", first):
            self.shell(name, text)
        else:
            self.fail(name, "neither shell nor Python")

    def shell(self, where, text, functions=frozenset(), in_root=False):
        try:
            sh = Shell(text)
        except (Unreadable, ValueError, IndexError) as e:
            self.fail(where, f"shell this check cannot read ({e})")
            return
        known = set(functions) | sh.functions
        for words in sh.out:
            if words[0] == "\0set":
                self.where_from(where, words[1])
            if words[0] == "\0arg" or words[0] == "\0set":
                self.hooks(where, words[1:])
            else:
                self.command(where, words, known, in_root)
        if "GITHUB_PATH" in text:
            self.fail(where, "writes to GITHUB_PATH")

    def where_from(self, where, w):
        """Refuses an assignment that changes which file a program's name is."""
        if re.match(r"^(PATH|LD_PRELOAD|LD_AUDIT|BASH_ENV|ENV)\+?=", w) and plain(w) != "PATH=/usr/sbin:/usr/bin:/sbin:/bin" and (where, w) not in PATHS:
            self.fail(where, f"changes where programs come from: {w}")

    def hooks(self, where, words):
        before = None   # the hook just before, when it is an upload of a script of this repository: its kind, the file, where to
        for w in words:
            uploaded, before = before, None
            m = re.match(r"""^["']?--[a-z]+-hook=(.*)$""", w, re.S)
            if not m and re.match(r"""^["']?--[a-z-]*hook""", w):
                self.fail(where, f"a hook in a form this check does not read: {w}")
            if m:
                # (the quotes may hold the whole word or only what comes after the =)
                body = m.group(1) if w[0] not in "'\"" else w[0] + m.group(1)
                body = unquoted(body)
                var = re.match(r"^\$([A-Z_]+)$", body)
                # (a hook kept in a variable: every text this file gives it)
                given = re.findall(rf"(?m)(?:^|[;\s]){var.group(1)}=('[^']*')", (self.root / where).read_text()) if var and (self.root / where).is_file() else []
                for b in [unquoted(g) for g in given] or [body]:
                    kind = re.match(r"""["']?--([a-z]+)-hook=""", w).group(1)
                    up = UPLOAD.fullmatch(b)
                    if up and not given and self.repo_file(up.group(1)):
                        before = (kind, up.group(1), up.group(2))
                    # (it runs in the next hook, which does only that: in between, or with anything else in the command, another
                    # file could take its place in the root)
                    ran = RUN_UPLOADED.fullmatch(b)
                    if ran and not given and uploaded and uploaded[::2] == (kind, ran.group(1)):
                        self.script(uploaded[1])
                        self.ran(f"{where} (mmdebstrap)", "python3")
                        continue
                    self.shell(f"{where} (mmdebstrap)", b, in_root=True)

    def command(self, where, words, functions, in_root):
        self.hooks(where, words[1:])
        raw, name = words[0], plain(words[0])
        base = where.removesuffix(" (mmdebstrap)")
        if (base, raw) in NOT_RUN and self.no_binaries:
            self.ran(where, f"({raw}: not with KALANGO_SEM_BINARIOS)")
            return
        if name is None:
            f = self.repo_file(raw)
            if f:
                self.ran(where, f)
                self.script(f)
            else:
                self.fail(where, f"runs {raw} {' '.join(words[1:4])}")
            return
        if name in functions:
            return
        if (base.split(":")[0], name) in SPECIAL:
            self.ran(where, name)
            return
        if "/" in name:
            m = re.match(r"^/usr/s?bin/([^/]+)$", name)
            f = self.repo_file(name)
            if f:
                self.ran(where, f)
                self.script(f)
                return
            if not m:
                self.fail(where, f"runs {name}")
                return
            name = m.group(1)
            if (base.split(":")[0], name) in SPECIAL:
                self.ran(where, name)
                return
        rest = words[1:]
        if name == ".":
            f = self.repo_file(rest[0])
            if not f:
                self.fail(where, f"reads {rest[0]}")
                return
            self.ran(where, f)
            self.script(f)
            functions |= Shell((self.root / f).read_text()).functions
            return
        if name == "trap":
            if rest and plain(rest[0]) != "-":
                self.shell(where, unquoted(rest[0]), functions)
            return
        if name == "chroot":
            if not in_root:
                self.fail(where, "chroot outside mmdebstrap")
                return
            inner = plain(rest[1]) if len(rest) > 1 else None
            if inner in ("sh", "bash") and len(rest) > 3 and rest[2] == "-c":
                for w in Shell(unquoted(rest[3])).out:
                    if plain(w[0]) not in IN_ROOT | BUILTINS:
                        self.fail(where, f"in the root: {w[0]}")
            elif inner not in IN_ROOT:
                self.fail(where, f"in the root: {' '.join(rest[1:])}")
            self.ran(where, f"root:{inner}")
            return
        if name in ("sh", "bash"):
            if "-c" in rest and rest.index("-c") + 1 < len(rest):
                self.shell(where, unquoted(rest[rest.index("-c") + 1]), functions, in_root)
            else:
                f = next((self.repo_file(w) for w in rest if not w.startswith("-")), None)
                if f:
                    self.script(f)
                else:
                    self.fail(where, f"a shell that reads {' '.join(rest) or 'its input'}")
            return
        if name in WRAPPERS:
            i = 0
            while i < len(rest):
                w = plain(rest[i])
                if w is not None and re.match(r"^-[A-Za-z]$", w) and w[1] in WRAPPERS[name]:
                    i += 2
                elif w is not None and w.startswith("-") and w != "--" or re.match(r"^[A-Za-z_][A-Za-z0-9_]*=", rest[i]) or w == "--":
                    self.where_from(where, rest[i])
                    i += 1
                else:
                    break
            if name == "timeout":
                i += 1
            if name == "command" and rest and rest[0] in ("-v", "-V") or name in ("exec", "env") and i >= len(rest):
                return
            self.ran(where, name)
            if i >= len(rest):
                if not (name == "sudo" and rest):
                    self.fail(where, f"{name} without a program")
                return
            self.command(where, rest[i:], functions, in_root)
            return
        if name == "find":
            for k, w in enumerate(rest):
                if w in ("-exec", "-execdir", "-ok", "-okdir"):
                    self.command(where, rest[k + 1:], functions, in_root)
        if name == "python3":
            if "-c" in rest:
                self.python(where, unquoted(rest[rest.index("-c") + 1]))
            else:
                f = next((self.repo_file(w) for w in rest if not w.startswith("-")), None)
                if f:
                    self.script(f)
                else:
                    self.fail(where, f"python3 that reads {' '.join(rest) or 'its input'}")
            self.ran(where, name)
            return
        if in_root and name in HOOK_COMMANDS:
            return
        if name in BUILTINS:
            for w in rest:
                self.where_from(where, w)
            return
        if name not in SYSTEM:
            self.fail(where, f"runs {name}, which is not in the lists")
            return
        self.ran(where, name)

    def python(self, where, text):
        try:
            tree = ast.parse(text)
        except SyntaxError as e:
            self.fail(where, f"Python this check cannot read ({e})")
            return
        # (a module, or a function of it that starts a program, kept under another name: the calls below would not be seen)
        called, owners = {id(n.func) for n in ast.walk(tree) if isinstance(n, ast.Call)}, {id(n.value) for n in ast.walk(tree) if isinstance(n, ast.Attribute)}
        for n in ast.walk(tree):
            if isinstance(n, ast.Name) and n.id in ("os", "subprocess", "sys") and id(n) not in owners:
                self.fail(where, f"line {n.lineno}: {n.id} given to something else")
            if isinstance(n, ast.Attribute) and id(n) not in called and re.match(r"^(os\.(system|popen|exec|spawn|posix_spawn)|subprocess\.(run|call|check_|getoutput|getstatus|Popen)|sys\.modules)", ast.unparse(n)):
                self.fail(where, f"line {n.lineno}: {ast.unparse(n)} given to something else")
            if isinstance(n, (ast.Import, ast.ImportFrom)):
                for m in [n.module or ""] if isinstance(n, ast.ImportFrom) else [a.name for a in n.names]:
                    beside = (self.root / where).parent / (m.replace(".", "/") + ".py")
                    if beside.is_file():
                        self.script(str(beside.relative_to(self.root)))
                    elif m.split(".")[0] not in sys.stdlib_module_names:
                        self.fail(where, f"imports {m}")
                    renamed = isinstance(n, ast.ImportFrom) or any(a.asname for a in n.names)
                    # (under another name the calls below would not be seen)
                    if m.split(".")[0] in ("ctypes", "pty", "multiprocessing", "runpy", "builtins") or renamed and m.split(".")[0] in ("os", "subprocess", "importlib", "runpy") and m != "os.path":
                        self.fail(where, f"imports {m}")
            if not isinstance(n, ast.Call):
                continue
            f = ast.unparse(n.func)
            if f in ("eval", "exec", "compile", "__import__") or re.match(r"^os\.(system|popen|exec|spawn|posix_spawn)", f):
                self.fail(where, f"calls {f}")
            if re.match(r"^subprocess\.", f) and not re.search(r"(Error|Expired|CompletedProcess)$", f):
                a = n.args[0] if n.args else None
                first = a.elts[0] if isinstance(a, (ast.List, ast.Tuple)) and a.elts else None
                if isinstance(first, ast.Constant) and isinstance(first.value, str) and not any(k.arg in ("shell", "executable") for k in n.keywords):
                    self.command(where, [first.value] + ["'" + e.value + "'" if isinstance(e, ast.Constant) and isinstance(e.value, str) else "$X" for e in a.elts[1:]], set(), False)
                else:
                    self.fail(where, f"line {n.lineno}: a program this check cannot read: {ast.unparse(a) if a else f}")


def secrets_of(node):
    """The secrets a piece of the workflow hands over (asking whether there is one does not count)."""
    text = node if isinstance(node, str) else yaml.safe_dump(node, width=10**6)
    text = re.sub(r"secrets\.[A-Za-z0-9_]+\s*[!=]=\s*'{1,2}", "", text)
    return [s for s in re.findall(r"secrets(?:\.([A-Za-z0-9_]+)|\s*\[|\s*\))", text) if s != "GITHUB_TOKEN"]


def outside_actions(step, root, given=None):
    """The actions from outside GitHub that a step runs, also through an action of this repository. One that such an action
    only runs with `if: inputs.x == 'true'` does not count when the step says x: "false"."""
    uses = step.get("uses")
    if not uses:
        return []
    off = re.fullmatch(r"inputs\.([a-z-]+) == 'true'", str(step.get("if", "")))
    if off and given is not None and given.get(off.group(1)) == "false":
        return []
    if not uses.startswith("./"):
        return [] if uses.startswith("actions/") else [uses]
    f = next((x for x in (Path(root) / uses / "action.yml", Path(root) / uses / "action.yaml") if x.is_file()), None)
    if not f:
        return [f"{uses} (not found)"]
    inside = ((yaml.safe_load(f.read_text()) or {}).get("runs") or {})
    if inside.get("using") != "composite":
        return [f"{uses} (not composite)"]
    return [o for s in inside.get("steps") or [] for o in outside_actions(s, root, step.get("with") or {})]


def check(name, workflow, root=ROOT):
    """Problems of a workflow, and the programs of each step after the key."""
    problems, programs = [], {}
    outside = {k: v for k, v in workflow.items() if k != "jobs"}
    if secrets_of(outside):
        problems.append(f"{name}: a secret for the whole workflow")
    for job_name, job in (workflow.get("jobs") or {}).items():
        where = f"{name}, {job_name}"
        if secrets_of({k: v for k, v in job.items() if k != "steps"}):
            problems.append(f"{where}: a secret for the whole job, or handed to another workflow")
        after, before = False, []
        for n, step in enumerate(job.get("steps") or []):
            title = f"{where}, {step.get('name') or step.get('uses') or n}"
            if secrets_of(step):
                # (an action may leave a service running, as root, or a final step that runs after everything: harden-runner
                # does both, attached to the process that holds the secrets)
                if not after:
                    problems += [f"{where}, {b}: an action from outside GitHub, in the job and before the key" for b in before]
                after = True
                if "uses" in step:
                    problems.append(f"{title}: an action receives a secret (and again in its final step)")
                if secrets_of({k: v for k, v in step.items() if k != "env"}):
                    problems.append(f"{title}: a secret outside the step's environment")
            if not after:
                before += outside_actions(step, root)
                continue
            if "uses" in step:
                if step["uses"].split("@")[0] not in ACTIONS:
                    problems.append(f"{title}: an action after the key")
                programs[title] = {step["uses"].split("@")[0]}
                continue
            if step.get("shell", "bash") != "bash":
                problems.append(f"{title}: shell {step['shell']}")
            env = {**(workflow.get("env") or {}), **(job.get("env") or {}), **(step.get("env") or {})}
            for k in ("PATH", "LD_PRELOAD", "LD_AUDIT", "LD_LIBRARY_PATH", "BASH_ENV", "ENV"):
                if k in env:
                    problems.append(f"{title}: sets {k}")
            a = Audit(root)
            a.no_binaries = str(env.get("KALANGO_SEM_BINARIOS")) == "1"
            a.shell(name, re.sub(r"\$\{\{.*?\}\}", "EXPR", step.get("run", "")))
            problems += [f"{title}: {b}" for b in a.bad]
            programs[title] = {f"{p} [{w}]" if w != name else p for w, ps in a.programs.items() for p in ps}
    return problems, programs


def tests():
    import tempfile
    fails = 0

    def see(what, ok, detail=""):
        nonlocal fails
        print(("ok    " if ok else "FALHOU ") + what + ("" if ok else f"  {detail}"))
        fails += not ok

    with tempfile.TemporaryDirectory() as d:
        d = Path(d)
        (d / "imagem").mkdir()
        (d / "imagem/bom.sh").write_text("#!/bin/bash\nset -e\ncat a | sort > b\n")
        (d / "imagem/ruim.sh").write_text('#!/bin/bash\nBIN=$1\nif true; then\n  V=$("$BIN" --version)\nfi\n')
        (d / "imagem/bom.py").write_text("import sys\nprint(sys.argv)\n")
        (d / "imagem/ruim.py").write_text("import subprocess\nsubprocess.run(['./x'])\n")

        def wf(run, before=None, **more):
            key = {"name": "chave", "env": {"K": "${{ secrets.K }}"}, "run": "curl x"}
            return {"jobs": {"j": {"steps": [before or {"uses": "actions/b@1"}, key, {"name": "depois", "run": run, **more}]}}}

        up, run = "--customize-hook='upload imagem/bom.py /tmp/x.py'", "--customize-hook='python3 -I \"$1/tmp/x.py\" listar \"$1\" > \"$1/tmp/x.lista\"'"
        # (between the copy and the run, something else in its place, or another way to say the same path)
        between = ["upload  target/x.py /tmp/x.py", "upload target/x.py /tmp/x.py", "upload target/x.py /tmp/./x.py", "upload target/x.py /tmp/../tmp/x.py", "copy-in target/x.py /tmp",
                   "upload imagem/bom.py target/x.py /tmp/x.py", "tar-in target/x.tar /tmp", "sync-in target /tmp", "cp target/x.py \"$1/tmp/x.py\"", "cat target/x.py > \"$1/tmp/x.py\"",
                   "ln -sf /x \"$1/tmp/x.py\"", "true"]
        REPLACED = [f"mmdebstrap {up} --customize-hook='{b}' {run}" for b in between] + [
            f"mmdebstrap {run}", f"mmdebstrap {run} {up}", f"mmdebstrap {up}\nmmdebstrap {run}", f"mmdebstrap {up} {run} {run}",
            f"mmdebstrap {up} {run.replace('customize', 'setup')}", f"mmdebstrap {up.replace('customize', 'setup')} {run}", f"mmdebstrap {up} {run.replace('-I ', '')}",
            f"mmdebstrap {up.replace('bom', 'ruim')} {run}", f"mmdebstrap {up.replace('imagem/bom', 'target/x')} {run}", f"mmdebstrap {up.replace('upload imagem', 'upload  imagem')} {run}",
            f"mmdebstrap {up} {run.replace('tmp/x.py', 'tmp/y.py')}", f"mmdebstrap {up} {run.replace('tmp/x.py', 'tmp/./x.py')}",
            *[f"mmdebstrap {up} --customize-hook='{c}'" for c in ("cp target/x.py \"$1/tmp/x.py\"; python3 -I \"$1/tmp/x.py\"", "cd target; python3 -I \"$1/tmp/x.py\"",
              "A=1 python3 -I \"$1/tmp/x.py\"", "python3 -I \"$1/tmp/x.py\"; ./x", "python3 -I \"$1/tmp/x.py\" \"$(./x)\"", "python3 -I \"$1/tmp/x.py\" > \"$1/tmp/x.py\"")],
        ]
        good = [f"mmdebstrap {up} {run}", "imagem/bom.sh", "a=$(sed -n 1p x) && echo \"$a\"", "for p in a b; do imagem/bom.sh \"$p\"; done", "case \"$x\" in a|b) ls ;; *) echo não; exit 1 ;; esac",
                "cat > f <<'X'\n./nada\nX\nls", "f() { grep x; }; f a", "find . -name x -exec rm {} +", "trap 'rm -rf \"$f\"' EXIT", "x() { env -i PATH=/usr/sbin:/usr/bin:/sbin:/bin /usr/bin/mmdebstrap \"$@\"; }\nx"]
        for r in good:
            p, _ = check("w.yml", wf(r), d)
            see(f"aceita: {r[:60]!r}", not p, p)
        bad = ["./x", "target/release/niri --version", "\"$BIN\" --version", "imagem/ruim.sh x", "python3 -I imagem/ruim.py", "a=$(./x)", "echo \"`./x`\"", "echo \"${a:-$(./x)}\"",
               "cat <<X\n$(./x)\nX", "cat <(./x)", "true && sudo -n ./x", "env A=b ./x", "timeout 5 ./x", "nohup ./x &", "echo a | xargs -n 1 ./x", "sh -c './x'", "bash < x", "curl x | bash",
               "find . -exec ./x {} +", "trap './x' EXIT", "if ! ./x; then ls; fi", "case a in a) ./x ;; esac", "f() { ./x; }; f", "eval \"$a\"", "PATH=$PWD:$PATH ls", "export LD_PRELOAD=x; ls",
               "LD_PRELOAD=x ls", "echo $PWD >> \"$GITHUB_PATH\"", "chroot x ls", "mmdebstrap --customize-hook='\"$1\"/usr/bin/niri'", "mmdebstrap --customize-hook='chroot \"$1\" niri'", "python3 x.py", "python3 -c 'from subprocess import run; run([\"./x\"])'", "python3 -c 'import subprocess as s; s.run([\"./x\"])'", "python3 -c 'import os; os.system(\"x\")'",
               "programa-que-ninguem-conhece", *REPLACED,
               *[f"python3 -c '{c}'" for c in ("import os; getattr(os, \"system\")(\"./x\")", "import os; f = os.system; f(\"./x\")", "import os; o = os; o.system(\"./x\")",
                 "import runpy; runpy.run_path(\"x\")", "import subprocess; r = subprocess.run; r([\"./x\"])", "import sys; sys.modules[\"os\"].system(\"./x\")")],
               "H=(--customize-hook='./x')", "mmdebstrap --customize-hook './x'", "mmdebstrap --setup-hook ./x", "mmdebstrap --hook-dir=target/x", "mmdebstrap --hook-directory target/x", "cd a; (./x)", "[[ a = a ]] && ./x", "exec ./x", "A=1 ./x", ". ./x", "cargo build"]
        for r in bad:
            p, _ = check("w.yml", wf(r), d)
            see(f"recusa: {r[:60]!r}", bool(p))
        see("recusa uma action depois da chave", bool(check("w.yml", {"jobs": {"j": {"steps": [{"env": {"K": "${{ secrets.K }}"}, "run": "ls"}, {"uses": "actions/cache@1"}]}}}, d)[0]))
        see("aceita guardar o resultado depois da chave", not check("w.yml", {"jobs": {"j": {"steps": [{"env": {"K": "${{ secrets.K }}"}, "run": "ls"}, {"uses": "actions/upload-artifact@1"}]}}}, d)[0])
        (d / "nossa").mkdir()
        (d / "nossa/action.yml").write_text("runs:\n  using: composite\n  steps:\n    - uses: actions/cache@1\n    - if: inputs.guardar == 'true'\n      uses: a/guarda@1\n")
        after_action = lambda u, **w: check("w.yml", {"jobs": {"j": {"steps": [{"uses": u, "with": w}, {"env": {"K": "${{ secrets.K }}"}, "run": "ls"}]}}}, d)[0]
        see("recusa uma action de fora do GitHub antes da chave, no mesmo job", bool(after_action("step-security/harden-runner@1")))
        see("recusa a de fora por dentro de uma nossa, e uma nossa que não existe", all(map(bool, (after_action("./nossa"), after_action("./nossa", guardar="true"), after_action("./outra")))))
        see("aceita antes da chave as do GitHub, e a nossa com a de fora desligada", not after_action("actions/checkout@1") and not after_action("./nossa", guardar="false"))
        see("recusa uma action que recebe a chave", bool(check("w.yml", {"jobs": {"j": {"steps": [{"uses": "a/b@1", "with": {"k": "${{ secrets.K }}"}}]}}}, d)[0]))
        see("recusa a chave no ambiente do job", bool(check("w.yml", {"jobs": {"j": {"env": {"K": "${{ secrets.K }}"}, "steps": []}}}, d)[0]))
        see("recusa a chave escrita no comando", bool(check("w.yml", {"jobs": {"j": {"steps": [{"run": "echo ${{ secrets.K }}"}]}}}, d)[0]))
        see("recusa todos os segredos juntos", bool(check("w.yml", {"jobs": {"j": {"steps": [{"uses": "a/b@1", "with": {"k": "${{ toJSON(secrets) }}"}}]}}}, d)[0]))
        see("perguntar se há chave não é recebê-la", not check("w.yml", {"jobs": {"j": {"steps": [{"env": {"T": "${{ secrets.K != '' && 1 }}"}, "run": "./x"}]}}}, d)[0])
        see("o que roda antes da chave não conta", not check("w.yml", wf("ls", {"run": "./x"}), d)[0])
    # the real workflow, with the mistakes this check exists for
    release = (ROOT / ".github/workflows/release.yml").read_text()
    real = lambda t: check("release.yml", yaml.safe_load(t))[0]
    see("o release.yml passa", not real(release), real(release))
    see("e tem passos depois da chave", len(check("release.yml", yaml.safe_load(release))[1]) > 5)
    see("sem KALANGO_SEM_BINARIOS, o niri rodaria: recusa", bool(real(release.replace('KALANGO_SEM_BINARIOS: "1"', 'KALANGO_SEM_BINARIOS: "0"'))))
    see("um binário nosso no fim do job: recusa", bool(real(release.replace("        run: imagem/testar-iso.sh instalar\n", "        run: target/release/kalangod --version && imagem/testar-iso.sh instalar\n"))))
    print("depois-da-chave: " + ("tudo certo" if not fails else f"{fails} falha(s)"))
    return fails


def main():
    if sys.argv[1:] == ["--teste"]:
        sys.exit(1 if tests() else 0)
    problems = []
    for f in sorted((ROOT / ".github/workflows").glob("*.yml")):
        p, programs = check(f.name, yaml.safe_load(f.read_text()))
        problems += p
        for step, ps in programs.items():
            print(f"{step}\n    {', '.join(sorted(ps))}")
    for p in problems:
        print(f"::error::{p}")
    sys.exit(1 if problems else 0)


if __name__ == "__main__":
    main()
