#!/usr/bin/env python3
"""KalangoOS · conversa com uma VM da ISO pelo console serial (imagem/testar-iso.sh): entra, roda comandos e confere.

    testar-iso.py <serial.sock> ao-vivo           a sessão ao vivo: niri, shell e o instalador de pé, nada falhando
    testar-iso.py <serial.sock> instalar <plano>  roda o motor do instalador de verdade no disco da VM e desliga
    testar-iso.py <serial.sock> instalado <usuário> <senha>   o sistema instalado: a sessão da conta criada de pé, os apps
                                                  e o Kalango Mind (o serviço, o portão de confirmação e o app; a tela
                                                  do app fica em mind-app.png, ao lado do console)
    testar-iso.py <serial.sock> iommu <usuário> <senha> <url>  gpu.iommu_ligar/desligar de um kalangod novo (baixado de
                                                  <url>) e, depois de cada reinício, a linha do kernel (imagem/testar-iommu.sh)

Sai com 0 quando tudo confere; senão diz o que não conferiu (e o que o sistema registrou) e sai com 1.
"""
import base64
import json
import os
import re
import shlex
import socket
import sys
import time

ESC = re.compile(r"\x1b\][^\x07\x1b]*(\x07|\x1b\\)|\x1b\[[0-9;?]*[a-zA-Z]|\x1bP[^\x1b]*\x1b\\")


class Console:
    def __init__(self, path):
        self.s = socket.socket(socket.AF_UNIX)
        self.s.connect(path)
        self.s.settimeout(1)
        self.n = 0

    def raw(self, seconds):
        end, out = time.time() + seconds, b""
        while time.time() < end:
            try:
                out += self.s.recv(1 << 16)
            except socket.timeout:
                pass
            except (ConnectionResetError, BrokenPipeError):
                # (a VM desligou e fechou o console: o que veio até ali vale)
                break
        return out

    @staticmethod
    def clean(out):
        return ESC.sub("", out.decode(errors="replace"))

    def read(self, seconds):
        return self.clean(self.raw(seconds))

    def until(self, pattern, seconds):
        end, all_of_it, out = time.time() + seconds, b"", ""
        while time.time() < end:
            # (cleaned as a whole: a sequence, or a letter, may be cut between two reads)
            all_of_it += self.raw(2)
            out = self.clean(all_of_it)
            if re.search(pattern, out):
                return out
        raise TimeoutError(f"não apareceu /{pattern}/ em {seconds} s; o fim do console:\n{out[-1500:]}")

    def send(self, text):
        self.s.send(text.encode() + b"\n")

    def login(self, user, password, seconds):
        self.send("")
        # (o console pode já estar com a conta aberta, de um passo anterior na mesma VM)
        if not re.search(r"login: *$", self.until(r"(login: *$|\$ *$)", seconds)):
            return
        self.send(user)
        # (o prompt da senha no idioma do sistema: "Password:" sem os pacotes de idioma, "Senha:" com eles)
        out = self.until(r"((Password|Senha): *$|\$ *$)", 30)
        if re.search(r"(Password|Senha): *$", out):
            self.send(password)
            self.until(r"\$ *$", 30)
        # (sem eco, um prompt que não atrapalha a leitura das respostas)
        self.send("stty -echo; export PS1='$ ' PROMPT_COMMAND=")
        self.read(2)

    def run(self, cmd, seconds=60, stdin=None):
        """A saída de `cmd` e o código de saída dele."""
        self.n += 1
        tag = f"__KALANGO_{self.n}__"
        # (the first mark: before it there may be the rest of what the shell wrote after the command before this one, such as
        # half of a sequence with this machine's name)
        self.send(f"echo {tag}; {cmd}; echo {tag} $?")
        if stdin is not None:
            time.sleep(1)
            self.send(stdin)
        out = self.until(rf"{tag} \d+", seconds)
        body, code = out.rsplit(tag, 1)
        body = body.split(tag, 1)[-1]
        return body.strip(), int(code.split()[0])

    def uid(self, user):
        """O número da conta: os outros comandos são montados com ele."""
        for _ in range(3):
            out, _ = self.run(f"id -u {user}")
            if re.fullmatch(r"[0-9]+", out):
                return out
        raise ValueError(f"id -u {user}: {out!r}")


# what the portal and GTK say when a Settings request does not wait for the shell's backend, or waits for nothing; and
# what GTK says when the portal refuses its own requests at the start (the settings, a monitor) to a process it cannot
# inspect (the approval screen and the Remote turn GTK's portals off: their unit, the app itself)
PORTAL_WARNINGS = ("Failed to ReadAll|impl.portal.desktop.kalango was not provided|Failed to create settings proxy|Settings portal not found|"
                   "releasing name org.freedesktop.impl.portal|Failed to read portal settings|Creating a portal monitor failed")
# lines those images left in the journal (one cut before its accented words: the serial console types them), which
# the same grep must find: a pattern that no longer matches what GLib or the portal writes would pass every boot
PORTAL_WARNINGS_SEEN = [
    "kalango-shell.bin[569]: Settings portal not found: Erro ao chamar StartServiceByName para org.freedesktop.portal.Desktop",
    "kalango-shell.bin[940]: Unexpected reply 3 when releasing name org.freedesktop.impl.portal.desktop.kalango",
    "xdg-desktop-portal[576]: Failed to create settings proxy: Error calling StartServiceByName for org.freedesktop.impl.portal.desktop.kalango: Timeout was reached",
    "kalango-aprovacao.bin[935]: Failed to read portal settings: GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: Portal operation not allowed: Unable to open /proc/935/root",
    "kalango-aprovacao.bin[935]: Creating a portal monitor failed: GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: Portal operation not allowed: Unable to open /proc/935/root",
    "kalango-remote[2051]: Failed to read portal settings: GDBus.Error:org.freedesktop.DBus.Error.AccessDenied: Portal operation not allowed: Unable to open /proc/2051/root",
]


def portal_waits(c, where):
    """The first Settings requests, made while the session starts, wait for the shell's backend: the bus starts the
    backend's unit (sessao/dist/share/dbus-1/services) and the shell owns the name before its own GTK asks the portal
    (portal::start_early). Without the first, the portal had no KalangoOS settings for the session; without the second,
    the shell and the portal waited for each other for 25 s at every login. Neither leaves a warning in this boot; nor
    do the approval screen and the Remote, which the portal cannot inspect: GTK's portals are off in them (the screen's
    unit, the Remote itself; the Remote's chooser goes through a helper of its own)."""
    # (the same query sees the session's own lines of this boot — the shell's unit starting —, or it proves nothing: a
    # journal this account cannot read would pass)
    # (and the same grep, there, finds each warning those images wrote)
    samples = " ".join(shlex.quote(s) for s in PORTAL_WARNINGS_SEEN)
    search = f"grep -E '{PORTAL_WARNINGS}'"
    out, _ = c.run(f"journalctl -b -q --no-pager 2>&1 | {search} | cut -c1-200; "
                   "echo \"linhas do shell: $(journalctl -b -q --no-pager 2>&1 | grep -c 'kalango-shell')\"; "
                   f"echo \"avisos de exemplo achados: $(printf '%s\\n' {samples} | {search} | wc -l)\"")
    seen = re.search(r"linhas do shell: (\d+)", out)
    found = re.search(r"avisos de exemplo achados: (\d+)", out)
    warned = re.sub(r"(linhas do shell|avisos de exemplo achados): \d+", "", out).strip()
    return check(warned == "" and seen is not None and int(seen.group(1)) > 0
                 and found is not None and int(found.group(1)) == len(PORTAL_WARNINGS_SEEN),
                 f"{where}: nenhum pedido ao portal fica sem o backend do KalangoOS nem espera à toa "
                 "(o Settings espera o shell, e o GTK do shell não espera o portal), e o portal não recusa nada a ninguém", out)


def dns_works(c, where):
    """The name server is set and a real name resolves (a system with a cable network but no DNS looks connected and
    cannot reach the archive, the models or anything else by name)."""
    ns, _ = c.run("grep -E '^nameserver' /etc/resolv.conf")
    good = check("nameserver" in ns, f"{where}: /etc/resolv.conf tem um nameserver", ns)
    host, _ = c.run("getent hosts archive.ubuntu.com", 60)
    return good & check(any(ch.isdigit() for ch in host.split()[:1][0]) if host.split() else False, f"{where}: o nome archive.ubuntu.com resolve", host)


def system_modes(c):
    """The system's folders are 755 and nothing under /usr, /etc or /boot is writable by a group or by everyone: a
    trusted program kalangod checks (the approval screen, the shell) is refused in a group-writable folder, and such a
    folder lets more than root change the system."""
    out, _ = c.run("stat -c '%a %U:%G %n' /usr /usr/bin /usr/lib /usr/libexec /usr/libexec/kalango /etc; "
                   "echo ---; find /usr /etc /boot -xdev ! -type l -perm /022 ! -perm -1000 2>/dev/null | head -5", 300)
    modes, _, loose = out.partition("---")
    ok = all(l.split()[:2] == ["755", "root:root"] for l in modes.strip().splitlines()) and not loose.strip()
    return check(ok, "as pastas do sistema são 755 de root e nada nelas é gravável por grupo ou por outros", out)


def check(ok, what, details=""):
    print(("ok    " if ok else "FALHOU ") + what)
    if not ok and details:
        print("      " + details.replace("\n", "\n      "))
    return bool(ok)


def session_up(c, user, seconds=240):
    """Espera o niri, o shell (e, ao vivo, o instalador) da conta de pé."""
    wanted = ["niri.bin --session", "kalango-shell.bin"]
    end = time.time() + seconds
    out = ""
    while time.time() < end:
        out, _ = c.run(f"ps -u {user} -o args=")
        if all(w in out for w in wanted):
            return out
        time.sleep(5)
    return out


CALL_KALANGOD = "KALANGOD=/usr/libexec/kalango/kalangod KALANGOD_SOCKET=/run/kalango/mcp.sock python3 /tmp/chamar-kalangod.py"


def send_helper(c):
    """Puts the MCP helper that the dev tests use (imagem/chamar-kalangod.py) in the VM's /tmp, sent in pieces: one console
    line holds about 4 kB. With it, CALL_KALANGOD calls a kalangod tool as an agent and approves it as the person."""
    helper = base64.b64encode(open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "chamar-kalangod.py"), "rb").read()).decode()
    c.run(": > /tmp/chamar.b64")
    for i in range(0, len(helper), 800):
        c.run(f"printf %s {helper[i:i + 800]} >> /tmp/chamar.b64")
    c.run("base64 -d /tmp/chamar.b64 > /tmp/chamar-kalangod.py")


def optional_apps(c, user):
    """VirtualDesk and the agents service (kalango-fluxosd) are optional in the ISO (imagem/construir.sh): when they are
    in the installed system, check that they start; when they are not, say so and move on."""
    good = True
    have, _ = c.run("for f in /usr/bin/kalango-virtualdesk /usr/lib/kalango/kalango-fluxosd; do test -x $f && echo $f; done")
    uid = c.uid(user)
    runtime = f"/run/user/{uid.strip()}"
    send_helper(c)
    call = CALL_KALANGOD
    if "/usr/bin/kalango-virtualdesk" in have:
        out, _ = c.run("ldd /usr/bin/kalango-virtualdesk | grep -c 'not found'; kalango-virtualdesk --version; "
                       "ls /usr/share/applications/os.kalango.VirtualDesk.desktop /usr/share/icons/hicolor/256x256/apps/os.kalango.VirtualDesk.png; "
                       "qemu-system-x86_64 --version | head -1; ls /usr/share/OVMF/ | head -3; command -v swtpm qemu-img")
        good &= check(out.splitlines()[0].strip() == "0" and "kalango-virtualdesk 0." in out and "QEMU emulator" in out and "OVMF" in out and "swtpm" in out and "qemu-img" in out,
                      "VirtualDesk: sem biblioteca faltando, atalho, ícone, QEMU, UEFI e TPM no sistema", out)
        # (the program itself, on an empty library: no machines)
        out, code = c.run("d=$(mktemp -d); env KALANGO_VIRTUALDESK_DIR=$d XDG_RUNTIME_DIR=$d kalango-virtualdesk ferramenta vm.listar '{}'; rm -rf $d")
        good &= check(code == 0 and '"maquinas":[]' in out.replace(" ", ""), "VirtualDesk: abre e lista zero máquinas", out)
        # (and through kalangod, as the agents reach it)
        out, code = c.run(f"{call} vm.listar 2>&1", 90)
        good &= check(code == 0 and "quinas" in out, "VirtualDesk: o kalangod chama vm.listar e a resposta vem", out)
        # (the window, in the person's session: still there after a few seconds)
        out, _ = c.run(f"export XDG_RUNTIME_DIR={runtime}; w=$(ls $XDG_RUNTIME_DIR | grep -m1 '^wayland-[0-9]*$'); "
                       "(WAYLAND_DISPLAY=$w kalango-virtualdesk >/tmp/vd.log 2>&1 &); sleep 12; pgrep -u $(id -u) -x kalango-virtual >/dev/null && echo ABERTO; "
                       "pkill -u $(id -u) -x kalango-virtual; tail -3 /tmp/vd.log", 60)
        good &= check("ABERTO" in out, "VirtualDesk: a janela abre na sessão e fica de pé", out)
    else:
        print("      (VirtualDesk não está nesta ISO)")
    if "/usr/lib/kalango/kalango-fluxosd" in have:
        sysd = f"XDG_RUNTIME_DIR={runtime} DBUS_SESSION_BUS_ADDRESS=unix:path={runtime}/bus"
        out, _ = c.run(f"{sysd} systemctl --user is-active kalango-fluxos.socket kalango-fluxos.service; ls {runtime}/kalango/")
        good &= check(out.splitlines()[0].strip() == "active", "Fluxos: o soquete (ativação sob demanda) está ativo", out)
        print("      antes de qualquer chamada, o serviço está: " + out.splitlines()[1].strip())
        out, code = c.run(f"{call} agentes.listar 2>&1", 120)
        good &= check(code == 0 and "error" not in out.lower()[:80], "Fluxos: o kalangod chama agentes.listar e o serviço responde", out[:600])
        out, code = c.run(f"{call} modelos.listar 2>&1", 120)
        print("      modelos.listar (código %d): %s" % (code, out[:400].replace("\n", " ")))
        out, _ = c.run(f"{sysd} systemctl --user is-active kalango-fluxos.service; {sysd} systemctl --user show kalango-fluxos.service -p ControlGroup --value | tr / ' '; ps -eo cgroup:90,args | grep '[k]alango-fluxosd servir' | cut -c1-120")
        good &= check(out.splitlines()[0].strip() == "active", "Fluxos: o serviço subiu pela ativação do soquete", out)
        print("      cgroup do serviço: " + " | ".join(out.splitlines()[1:]))
        good &= check("kalango-agentes.slice kalango-fluxos.service" in out or "kalango-agentes.slice/kalango-fluxos.service" in out.replace("\r", "").replace("\n", ""),
                      "Fluxos: o serviço roda na fatia dos agentes (com a guarda do kernel ativa) e abre o próprio banco", out)
    else:
        print("      (o serviço dos agentes e fluxos não está nesta ISO)")
    return good


def embedded_models(c, user):
    """A ISO with models (KALANGO_IMAGEM_MODELOS / KALANGO_IMAGEM_TODOS_MODELOS): the models and their licence notice are in
    the installed system and nothing was downloaded again into the person's folder. Without models, says so and moves on."""
    good = True
    # (a word, not a count: the VM's journal is on the same serial console, and a line of it can land in the output)
    out, _ = c.run("ls /usr/share/kalango/modelos/*.gguf >/dev/null 2>&1 || echo SEM-MODELOS")
    if "SEM-MODELOS" in out:
        print("      (esta ISO não traz modelos de IA)")
        return good
    out, _ = c.run("ls -1 /usr/share/kalango/modelos/")
    print("      modelos no sistema: " + out.replace("\n", " "))
    notice, _ = c.run("head -c 1500 /usr/share/doc/kalango/modelos/LICENCAS.txt; echo; grep -c '^\\* ' /usr/share/doc/kalango/modelos/LICENCAS.txt")
    good &= check("licença / licence" in notice, "o aviso de licenças dos modelos está em /usr/share/doc/kalango/modelos/LICENCAS.txt", notice)
    # (the shell queues what the installer chose at the session's start: the carried models are installed, not downloaded)
    time.sleep(45)
    mine, _ = c.run(f"ls -a /home/{user}/.local/share/kalango/modelos 2>/dev/null | grep -c -E '\\.gguf|\\.part'")
    good &= check(mine.strip() == "0", "os modelos da ISO não foram baixados de novo para a pasta da pessoa", mine)
    uid = c.uid(user)
    log, _ = c.run(f"XDG_RUNTIME_DIR=/run/user/{uid.strip()} journalctl --user -u kalango-shell --no-pager 2>/dev/null | grep -i 'modelos' | tail -5")
    print("      registro do shell sobre modelos: " + (log.replace("\n", " | ") or "(nada)"))
    return good


def agents_guard(c, user):
    """The eBPF guard also covers the agents' cgroup under the person's own systemd manager (where kalango-fluxosd runs):
    a process started in that slice cannot open a protected folder (~/.ssh), the same process outside it can."""
    good = True
    out, _ = c.run(f"{CALL_KALANGOD} kernel.seguranca 2>&1", 90)
    print("      kernel.seguranca: " + out.replace("\n", " ")[:300])
    flat = re.sub(r"\s+", "", out)
    if '"bpf_lsm_ativo":false' in flat:
        print("      (o kernel desta VM não tem o LSM bpf ativo; sem verificação)")
        return good
    # (o LSM bpf está ativo: a guarda TEM de ter carregado. Uma recusa do verificador do kernel deixava a guarda desligada
    # e o teste seguia adiante)
    good &= check('"guarda_ebpf_ativa":true' in flat, "a guarda eBPF carregou no kernel (o verificador aceitou o programa)", out[:1500])
    good &= check('"guarda_ebpf_completa":true' in flat, "a guarda cobre todos os cgroups de agentes (nenhum ficou de fora do mapa)", out[:1500])
    uid = c.uid(user)
    sysd = f"XDG_RUNTIME_DIR=/run/user/{uid.strip()} DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid.strip()}/bus"
    # (o cgroup dos agentes da pessoa existe desde o início da sessão, e a guarda já o conhece: sem isso o primeiro processo de
    # um agente rodava sem a guarda por até 1 s)
    out, _ = c.run(f"{sysd} systemctl --user is-active kalango-agentes.slice")
    good &= check(out.strip() == "active", "o cgroup dos agentes da pessoa já está ativo antes de qualquer agente", out)
    time.sleep(3)
    c.run("mkdir -p ~/.ssh && echo x > ~/.ssh/guarda-teste")
    time.sleep(16)  # (the guard learns new protected folders every 15 s)
    out, code = c.run("cat ~/.ssh/guarda-teste")
    good &= check(code == 0, "fora do slice dos agentes a pasta protegida abre", out)
    out, code = c.run(f"{sysd} systemd-run --user --slice=kalango-agentes.slice --wait --pipe --quiet cat /home/{user}/.ssh/guarda-teste 2>&1")
    good &= check(code != 0 and ("not permitted" in out or "negada" in out.lower() or "Operation" in out), "no slice dos agentes do gerenciador de usuário o kernel nega (a regra inviolável vale para o Fluxos)", out)
    # ---- o que um agente (fatia dos agentes) não abre, além de ~/.ssh: a pasta do Mind. (A pasta dos Fluxos está fora da guarda
    # do kernel de propósito: o serviço dos Fluxos roda nesta fatia e é o dono dela; ela segue protegida pela política e pelo
    # Landlock. Que o serviço sobe com a guarda ativa é conferido por optional_apps.)
    no = lambda o: "not permitted" in o or "negada" in o.lower() or "Operation" in o
    in_slice = lambda sl, cmd: c.run(f"{sysd} systemd-run --user --slice={sl} --wait --pipe --quiet {cmd} 2>&1")
    # (a pasta já vem com a conta, de /etc/skel: a guarda a conhece desde o começo da sessão, sem esperar a procura de 15 s
    # por pastas novas. Numa ISO sem os apps nativos ela não existe, e então se espera a guarda aprendê-la)
    skel, _ = c.run("stat -c %a ~/.local/share/kalango/mind 2>&1")
    c.run("mkdir -p ~/.local/share/kalango/mind && echo x > ~/.local/share/kalango/mind/guarda-teste")
    if skel.strip() != "700":
        time.sleep(16)
    out, code = in_slice("kalango-agentes.slice", f"cat /home/{user}/.local/share/kalango/mind/guarda-teste")
    good &= check(code != 0 and no(out), "um agente NÃO abre a pasta do Mind (eBPF)", out + "\n(a pasta já vinha com a conta: " + skel.strip() + ")")
    # ---- o portão do Mind: o código de confirmação em %t/kalango/mind-confirm é lido pela sessão da pessoa e negado a um agente
    rt = f"/run/user/{uid.strip()}/kalango/mind-confirm"
    c.run(f"mkdir -p {rt} && echo codigo-de-teste > {rt}/codigo")
    time.sleep(3)  # (a guarda procura as pastas da área de execução a cada segundo)
    out, code = c.run(f"cat {rt}/codigo")
    good &= check(code == 0 and "codigo-de-teste" in out, "o Mind: a sessão da pessoa lê o código de confirmação (%t/kalango/mind-confirm)", out)
    out, code = in_slice("kalango-agentes.slice", f"cat {rt}/codigo")
    good &= check(code != 0 and no(out), "o Mind: um comando de agente NÃO lê o código de confirmação (eBPF)", out)
    c.run(f"rm -rf {rt}")
    c.run("rm -f ~/.local/share/kalango/mind/guarda-teste")
    c.run("rm -f ~/.ssh/guarda-teste")
    return good


# GIO and the desktop portal from Python's ctypes (the image has neither the `gio` nor the `gdbus` command): the default app
# of a file type as the session resolves it; launching an app from its desktop entry as the launcher does; and the portal
# calls an app makes (OpenURI.OpenFile and OpenDirectory with a file descriptor, FileChooser.OpenFile)
GIO_PY = r"""
import ctypes, os, sys, time
# (--shell: run with the environment of the person's kalango-shell minus what it preloads, as its launcher does: apps.rs)
if sys.argv[1] == "--shell":
    for pid in filter(str.isdigit, os.listdir("/proc")):
        try:
            if os.stat(f"/proc/{pid}").st_uid == os.getuid() and open(f"/proc/{pid}/cmdline", "rb").read().split(b"\0")[0].endswith(b"/kalango-shell.bin"):
                env = dict(l.split(b"=", 1) for l in open(f"/proc/{pid}/environ", "rb").read().split(b"\0") if b"=" in l)
                break
        except OSError:
            pass
    else:
        sys.exit("sem o kalango-shell desta pessoa")
    for k in (b"LD_PRELOAD", b"LD_AUDIT"):
        env.pop(k, None)
    os.execve(sys.executable, [sys.executable] + sys.argv[:1] + sys.argv[2:], env)
if sys.argv[1] == "exec":
    os.execvp(sys.argv[2], sys.argv[2:])
if sys.argv[1] == "ambiente":
    print(" ".join(k + "=" + os.environ.get(k, "-") for k in ("XDG_CURRENT_DESKTOP", "GDK_DEBUG", "WAYLAND_DISPLAY", "LD_PRELOAD")))
    sys.exit()
g = ctypes.CDLL("libgio-2.0.so.0")
P = ctypes.c_void_p
for name, res, args in (("g_app_info_get_default_for_type", P, [ctypes.c_char_p, ctypes.c_int]), ("g_app_info_get_id", ctypes.c_char_p, [P]),
                        ("g_desktop_app_info_new_from_filename", P, [ctypes.c_char_p]), ("g_app_info_launch", ctypes.c_int, [P] * 4),
                        ("g_bus_get_sync", P, [ctypes.c_int, P, P]), ("g_unix_fd_list_new", P, []),
                        ("g_unix_fd_list_append", ctypes.c_int, [P, ctypes.c_int, P]), ("g_variant_parse", P, [P, ctypes.c_char_p, P, P, P]),
                        ("g_variant_print", ctypes.c_char_p, [P, ctypes.c_int]), ("g_app_info_get_all", P, []),
                        ("g_list_length", ctypes.c_uint, [P]), ("g_list_nth_data", P, [P, ctypes.c_uint]),
                        ("g_app_info_should_show", ctypes.c_int, [P]), ("g_desktop_app_info_new", P, [ctypes.c_char_p]),
                        ("g_dbus_connection_call_with_unix_fd_list_sync", P, [P, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, ctypes.c_char_p, P, P, ctypes.c_int, ctypes.c_int, P, P, P, P])):
    f = getattr(g, name); f.restype = res; f.argtypes = args
def call(iface, method, text, fds=None, path=b"/org/freedesktop/portal/desktop"):
    bus = g.g_bus_get_sync(2, None, None)
    err = P()
    r = g.g_dbus_connection_call_with_unix_fd_list_sync(bus, b"org.freedesktop.portal.Desktop", path, iface, method,
                                                         g.g_variant_parse(None, text, None, None, None), None, 0, 30000, fds, None, None, ctypes.byref(err))
    print("resposta", g.g_variant_print(r, 0).decode() if r else "nenhuma (erro)")
    return r
if sys.argv[1] == "padrao":
    for t in sys.argv[2:]:
        a = g.g_app_info_get_default_for_type(t.encode(), 0)
        print(t, g.g_app_info_get_id(a).decode() if a else "(nenhum)")
elif sys.argv[1] == "lancador":
    # (what the launcher lists, kalango-shell apps.rs: every app GIO knows that should be shown; and what the Central de
    # Apps calls installed, app_store_data.rs desktop_of: the desktop entry of the shelf's id)
    apps = g.g_app_info_get_all()
    for i in range(g.g_list_length(apps)):
        a = g.g_list_nth_data(apps, i)
        if g.g_app_info_get_id(a) == sys.argv[2].encode():
            print("lancador", sys.argv[2], "mostra" if g.g_app_info_should_show(a) else "esconde")
    print("central", sys.argv[2], "instalado" if g.g_desktop_app_info_new(sys.argv[2].encode()) else "ausente")
elif sys.argv[1] == "abrir":
    a = g.g_desktop_app_info_new_from_filename(sys.argv[2].encode())
    print("lancado" if a and g.g_app_info_launch(a, None, None, None) else "nao lancou")
elif sys.argv[1] in ("OpenFile", "OpenDirectory"):
    fds = g.g_unix_fd_list_new()
    idx = g.g_unix_fd_list_append(fds, os.open(sys.argv[2], os.O_PATH | os.O_CLOEXEC), None)
    call(b"org.freedesktop.portal.OpenURI", sys.argv[1].encode(), b"('', handle %d, @a{sv} {})" % idx, fds)
elif sys.argv[1] == "seletor":
    r = call(b"org.freedesktop.portal.FileChooser", b"OpenFile", b"('', 'Kalango Mind: escolher a pasta', {'directory': <true>})")
    time.sleep(int(sys.argv[2]))
    if r:
        handle = g.g_variant_print(r, 0).decode().split("'")[1].encode()
        call(b"org.freedesktop.portal.Request", b"Close", b"()", path=handle)
"""


def monitor(vm_dir, command, wait=1):
    """One command to the VM's QEMU monitor (monitor.sock, from imagem/rodar-iso.sh), never to the host's display."""
    s = socket.socket(socket.AF_UNIX)
    s.connect(os.path.join(vm_dir, "monitor.sock"))
    s.settimeout(10)
    buf = b""
    while b"(qemu)" not in buf:
        chunk = s.recv(4096)
        if not chunk:
            raise OSError("o monitor fechou a conexão antes do prompt")
        buf += chunk
    s.send(f"{command}\n".encode())
    time.sleep(wait)
    s.close()


def screenshot(vm_dir, name):
    """The VM's own screen (the QEMU monitor's screendump) in vm_dir/name.png; returns its path."""
    path = os.path.join(vm_dir, name + ".png")
    monitor(vm_dir, f"screendump {path} -f png", 3)
    return path


def awake(c, vm_dir):
    """Keeps the person's session open while the test works in it. Nobody touches the VM, and after 5 minutes without use
    the shell locks the screen (Privacidade › bloqueio automático): kalangod then stops the agents, niri refuses its
    actions, and the lock screen covers the windows the test looks for. A key nobody reads (Shift, through the VM's own
    keyboard) is a person at the computer and starts the 5 minutes again; if the lock already came, logind opens it
    (the shell listens to logind's Unlock). The console is the person's own account, which logind lets open its own
    session without polkit (unlock-sessions, for all of them, would ask polkit for a password and wait for it)."""
    c.run('loginctl unlock-session "$(loginctl show-user "$(id -u)" -p Display --value)"')
    try:
        monitor(vm_dir, "sendkey shift")
    except OSError as e:
        print(f"      (sem a tecla pelo monitor do QEMU em {vm_dir}: {e})")


def mind_background(c, user):
    """The Mind's heavy work (here an import of invented notes) runs in a process of its own (the service's own binary),
    in a scope the service makes for each job (kalango-conhecimento-<pid>-<n>.scope, in app.slice, with the limits of
    the Mind's plan), and answers as before."""
    uid = c.uid(user)
    rt = f"/run/user/{uid}"
    app = f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"
    vault = f"/home/{user}/Cofre-de-teste"
    notes = (f"for i in range(6000):\n    open('{vault}/nota-%d.md' % i, 'w').write('# Nota %d\\n\\nO farol %d fica perto do porto. "
             "Veja [[nota-%d]] e [[nota-%d]].\\n' % (i, i, (i + 1) % 6000, (i * 7) % 6000))\n")
    c.run(f"rm -rf {vault}; mkdir -p {vault}; echo {base64.b64encode(notes.encode()).decode()} | base64 -d > /tmp/cofre.py; python3 /tmp/cofre.py; rm -f /tmp/cofre.py", 120)
    # (the import in the background; the job's scope sampled every 50 ms while it lives: limits, the process once it is
    # the job — systemd-run execs into it — and has lowered itself, its memory; the wall time of the whole import)
    out, _ = c.run(f"t0=$(date +%s%N); (XDG_RUNTIME_DIR={rt} timeout 180 kalango-mind --json vault import {vault} --mode leitura > /tmp/importar.json 2>&1; echo \"fim $?\" >> /tmp/importar.json) & "
                   f"pico=0; visto=; scope=; for i in $(seq 1200); do [ -z \"$scope\" ] && scope=$(ls -d {app}/kalango-conhecimento-*.scope 2>/dev/null | head -1); "
                   f"if [ -n \"$scope\" ] && [ -d \"$scope\" ]; then "
                   f"  m=$(cat $scope/memory.current 2>/dev/null || echo 0); [ \"$m\" -gt \"$pico\" ] && pico=$m; "
                   f"  if [ -z \"$visto\" ]; then p=$(head -1 $scope/cgroup.procs); "
                   f"    if [ -n \"$p\" ] && grep -q -- --background-job /proc/$p/cmdline 2>/dev/null && [ \"$(cat /proc/$p/oom_score_adj)\" = 500 ]; then visto=1; "
                   f"    echo \"unidade $(basename $scope)\"; "
                   f"    echo \"escopo $(cat $scope/memory.high) $(cat $scope/memory.max) $(cat $scope/cpu.weight) $(cat $scope/io.weight | tr ' ' _)\"; "
                   f"    echo \"processo $(cat /proc/$p/oom_score_adj) $(ps -o ni= -p $p | tr -d ' ') $(readlink /proc/$p/exe) $(tr '\\0' ' ' < /proc/$p/cmdline)\"; "
                   f"    echo \"serviço $(XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus systemctl --user show kalango-knowd.service -p MainPID --value)\"; "
                   f"    XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus systemctl --user show --no-pager $(basename $scope) -p Slice -p ManagedOOMMemoryPressure -p BindsTo; fi; fi; "
                   f"elif [ -n \"$visto\" ]; then break; fi; grep -q '^fim' /tmp/importar.json 2>/dev/null && break; sleep 0.05; done; wait; "
                   f"echo \"pico $pico\"; echo \"total $(( ($(date +%s%N) - t0) / 1000000 ))\"; tail -c 400 /tmp/importar.json; "
                   f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus journalctl --user -b --no-pager -o cat -u kalango-knowd.service | grep -E 'trabalho de fundo|background work' | tail -2", 240)
    peak = re.search(r"pico (\d+)", out)
    total = re.search(r"total (\d+)", out)
    service = re.search(r"serviço (\d+)", out)
    unit = re.search(r"unidade (kalango-conhecimento-(\d+)-\d+\.scope)", out)
    good = check("escopo 536870912 805306368 20 default_20" in out and service is not None and unit is not None and unit.group(2) == service.group(1)
                 and re.search(rf"processo 500 10 /usr/bin/kalango-knowd /proc/{service.group(1) if service else 'x'}/exe --background-job", out) is not None
                 and "Slice=app.slice" in out and "ManagedOOMMemoryPressure=kill" in out and "BindsTo=kalango-knowd.service" in out
                 and "fim 0" in out and "kalango-conhecimento-" in out,
                 "Mind: a importação roda num processo próprio (o binário do serviço) num escopo só dele, kalango-conhecimento-<pid>-<n>.scope "
                 "(app.slice, preso ao serviço), com o teto de memória, os pesos de CPU e de disco, a prioridade baixa e a linha do oomd do plano "
                 "do Mind, e responde como antes", out)
    if peak:
        print(f"      memória do escopo durante a importação de 6000 notas: pico de {int(peak.group(1)) / 1048576:.0f} MB (teto 512 MB, máximo 768 MB)")
    if total:
        print(f"      a importação de 6000 notas, do pedido à resposta: {int(total.group(1)) / 1000:.1f} s")
    c.run(f"rm -rf {vault} /tmp/importar.json")
    return good


def bus_action(c, user, app_id, action, pid=None):
    """Activates an app's action (org.gtk.Actions) on the person's session bus: by its name for a unique app, by the
    connection of `pid` for one that is not (Kalango Audio). Returns (output, exit code)."""
    uid = c.uid(user)
    bus = f"XDG_RUNTIME_DIR=/run/user/{uid} DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus busctl --user"
    dest = app_id if pid is None else f"$({bus} list --no-legend | awk '$2 == {pid} && $1 ~ /^:/ {{print $1; exit}}')"
    path = "/" + app_id.replace(".", "/")
    return c.run(f"{bus} call {dest} {path} org.gtk.Actions Activate 'sava{{sv}}' {action} 0 0 2>&1")


def mind_log_and_export(c, user, vm_dir, niri):
    """With the app open: "Ver o registro" (the app's action show-log, as its button) shows the service's lines from the
    person's journal — the service started by its socket logs only there — in the Editor; and "Salvar a exportação" (the
    action export-json: "JSON", then "Exportar…") asks the system's save dialog through the portal (FileChooser.SaveFile),
    the person presses Enter, and the service writes the JSON there."""
    good = True
    snap = f"/home/{user}/.local/share/kalango/mind/logs/knowd-journal.log"
    c.run(f"rm -f {snap}")
    out, code = bus_action(c, user, "os.kalango.Mind", "show-log")
    out2, _ = c.run(f"sleep 8; stat -c '%a %U' {snap}; head -1 {snap}; grep -c 'kalango-knowd' {snap}; grep -c -E 'trabalho de fundo|background work' {snap}; "
                    f"{niri} windows | grep -E 'App ID|Title'", 60)
    lines = [l.strip() for l in out2.splitlines()]
    good &= check(code == 0 and lines[:1] == [f"600 {user}"] and len(lines) > 4 and lines[1].startswith("# journalctl --user")
                  and lines[2].isdigit() and int(lines[2]) > 0 and lines[3].isdigit() and int(lines[3]) > 0
                  and "os.kalango.Editor" in out2 and "knowd-journal.log" in out2,
                  "Mind: \"Ver o registro\" com o serviço subido pelo soquete mostra as linhas dele do diário da pessoa (e as do trabalho de fundo) no Editor",
                  out + "\n" + out2)
    c.run(f"for i in $({niri} --json windows | python3 -c \"import json,sys; [print(w['id']) for w in json.load(sys.stdin) if w.get('app_id') == 'os.kalango.Editor']\"); "
          f"do {niri} action close-window --id $i; done")
    # ---- the export, saved through the system's save dialog
    # (the chooser starts in the person's Documents folder, arquivos_seletor.rs pasta_inicial, made here: the file must
    # land there, nowhere else)
    target = f"/home/{user}/Documentos/kalango-mind.json"
    other = f"/home/{user}/kalango-mind.json"
    c.run(f"mkdir -p /home/{user}/Documentos; rm -f {target} {other}")
    awake(c, vm_dir)
    out, code = bus_action(c, user, "os.kalango.Mind", "export-json")
    seen, _ = c.run(f"sleep 6; {niri} windows | grep -E 'App ID|Title'", 30)
    try:
        print("      a tela da VM com o diálogo de salvar: " + screenshot(vm_dir, "mind-salvar"))
    except OSError as e:
        print(f"      (sem a foto do diálogo de salvar: {e})")
    try:
        monitor(vm_dir, "sendkey ret")
    except OSError as e:
        print(f"      (sem o Enter pelo monitor do QEMU: {e})")
    saved, _ = c.run(f"for i in $(seq 30); do test -s {target} -o -s {other} && break; sleep 1; done; f={target}; "
                     f"echo $f; test -e {other} && echo 'TAMBEM NA PASTA PESSOAL'; stat -c '%a %U %s' $f; "
                     f"python3 -c \"import json,sys; d=json.load(open(sys.argv[1])); print('json', 'Reuniao de teste' in json.dumps(d, ensure_ascii=False))\" $f; "
                     f"{niri} windows | grep -c 'os.kalango.Seletor'", 60)
    good &= check(code == 0 and "os.kalango.Seletor" in seen and "xdg-desktop-portal" not in seen and "json True" in saved
                  and saved.strip().splitlines()[-1:] == ["0"] and f" {user} " in saved and "TAMBEM" not in saved,
                  "Mind: \"Salvar a exportação\" abre o diálogo de salvar do KalangoOS pelo portal (FileChooser.SaveFile), e o Enter grava o JSON "
                  "com o que a pessoa confirmou na pasta em que ele abriu (Documentos)", out + "\n" + seen + "\n" + saved)
    c.run(f"rm -f {target} {other}")
    return good


def session_limits(c, user, password):
    """The memory and the disk of the person's session (imagem/construir.sh): the person's manager gets the io controller;
    systemd-oomd runs and watches only the apps' and the agents' slices (never the whole session, as the package's
    default for user@.service did); the shell, the approval screen and niri are in session.slice; and a test app that
    forces memory pressure in app.slice is ended by systemd-oomd, alone, the session staying up."""
    good = True
    uid = c.uid(user)
    rt = f"/run/user/{uid}"
    sysd = f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus"
    mgr = f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service"
    out, _ = c.run(f"cat {mgr}/cgroup.controllers; systemctl show --no-pager user@{uid}.service -p ManagedOOMMemoryPressure; "
                   "systemctl is-enabled systemd-oomd.service; systemctl is-active systemd-oomd.service systemd-oomd.socket; "
                   f"{sysd} systemctl --user show --no-pager app.slice kalango-agentes.slice -p ManagedOOMMemoryPressure -p ManagedOOMMemoryPressureLimit; "
                   "systemctl show --no-pager kalango-agentes.slice -p ManagedOOMMemoryPressure -p ManagedOOMMemoryPressureLimit; "
                   "systemctl show --no-pager -p ManagedOOMSwap -- -.slice")
    lines = [l.strip() for l in out.splitlines()]
    good &= check(lines and "io" in lines[0].split() and "memory" in lines[0].split() and "ManagedOOMMemoryPressure=auto" in lines
                  and lines.count("enabled") == 1 and lines.count("active") == 2 and lines.count("ManagedOOMMemoryPressure=kill") == 3
                  # (systemctl shows the limit as a fraction of 2^32: 2147483648 is 50%)
                  and len([l for l in lines if re.fullmatch(r"ManagedOOMMemoryPressureLimit=(50(\.0+)?%|2147483648)", l)]) == 3
                  and "ManagedOOMSwap=auto" in lines,
                  "sessão: o gerenciador da pessoa recebe o controlador io; o systemd-oomd está ligado e vigia a app.slice e as fatias dos agentes "
                  "(50%), não a sessão inteira nem o swap do sistema", out)
    # (the password goes in by a pipe: sudo may have it cached already, and a password typed on the console after a
    # command that did not ask for it would run as a command)
    as_root = f"echo {shlex.quote(password)} | sudo -S -p '' "
    dump, _ = c.run(f"{as_root}oomctl --no-pager dump", 30)
    watched = re.findall(r"Path: (\S+)", dump.split("Memory Pressure Monitored CGroups:", 1)[-1])
    swap = re.findall(r"Path: (\S+)", dump.split("Swap Monitored CGroups:", 1)[-1].split("Memory Pressure Monitored CGroups:", 1)[0])
    print("      o systemd-oomd vigia (pressão de memória): " + " ".join(watched))
    print("      o systemd-oomd vigia (swap): " + (" ".join(swap) or "nada"))
    rel = mgr.removeprefix("/sys/fs/cgroup")
    # (every watched cgroup is the app.slice, something inside it, or an agents' slice: an ancestor of the session —
    # the manager, the user's slice, the root — would put the shell and niri within reach)
    good &= check("Swap Monitored CGroups:" in dump and not swap and f"{rel}/app.slice" in watched
                  and all(w == f"{rel}/app.slice" or w.startswith(f"{rel}/app.slice/") or w.endswith("/kalango-agentes.slice")
                          for w in watched),
                  "sessão: o systemd-oomd vigia a app.slice (e as fatias dos agentes que existirem), e nem a session.slice, nem o gerenciador "
                  "inteiro, nem o swap", dump[-1500:])
    rss, _ = c.run("ps -o rss= -C systemd-oomd")
    kb = int(rss.split()[0]) if rss.split() and rss.split()[0].isdigit() else -1
    print(f"      RAM do systemd-oomd (RSS): {kb / 1024:.1f} MB")
    # (the essential programs of the session in session.slice, which nobody watches; the apps elsewhere)
    out, _ = c.run("for n in niri.bin kalango-shell.bin kalango-aprovacao; do p=$(pgrep -u " + uid + " -x -o \"$(echo $n | cut -c1-15)\"); "
                   "echo \"$n $(grep -o '[^/]*\\.slice/[^/]*$' /proc/$p/cgroup)\"; done")
    good &= check(all(f"{n} session.slice/" in out for n in ("niri.bin", "kalango-shell.bin", "kalango-aprovacao")),
                  "sessão: o niri, o shell e a tela de aprovação ficam na session.slice (fora do que o systemd-oomd encerra)", out)
    # (a Terminal tab: its shell in a scope of its own from its first instruction — systemd-run --scope makes it and
    # becomes the shell, the unit named with a random token, not with a pid moved after the start, and with no app id
    # for the portal, kalango-aba-<token>.scope: whatever runs in a tab is not the Terminal —, a child of the shell's own
    # process; what is left in the shell's cgroup is printed for the log, the shell's own helpers included)
    shell_cg = f"{mgr}/session.slice/kalango-shell.service/cgroup.procs"
    out, _ = c.run(f"(cd / && python3 /tmp/gio-kalango.py --shell exec kalango-shell abrir-app os.kalango.Terminal >/tmp/terminal.log 2>&1); sleep 6; "
                   f"for f in $(grep -l '/kalango-aba-[0-9a-f]*\\.scope$' /proc/[0-9]*/cgroup 2>/dev/null); do p=${{f#/proc/}}; p=${{p%/cgroup}}; "
                   f"echo \"aba $(ps -o comm= -p $(ps -o ppid= -p $p)) $(tr '\\0' ' ' < /proc/$p/cmdline | cut -c1-60) | $(grep -o 'app\\.slice/.*' /proc/$p/cgroup)\"; done; "
                   f"for p in $(cat {shell_cg}); do echo \"no shell: $(ps -o comm= -p $p)\"; done")
    tabs = [l for l in out.splitlines() if l.startswith("aba ")]
    good &= check(any(l.startswith("aba kalango-shell.b") and re.search(r"\| app\.slice/kalango-aba-[0-9a-f]{32}\.scope$", l) for l in tabs),
                  "sessão: o shell de uma aba do Terminal nasce num escopo próprio da app.slice (systemd-run --scope), não no cgroup do shell", out)
    c.run("for f in $(grep -l '/kalango-aba-[0-9a-f]*\\.scope$' /proc/[0-9]*/cgroup 2>/dev/null); do p=${f#/proc/}; kill -HUP ${p%/cgroup}; done; "
          "rm -f /tmp/terminal.log")
    before, _ = c.run(f"pgrep -u {uid} -x -o niri.bin; pgrep -u {uid} -x kalango-shell.b; pgrep -u {uid} -x kalango-aprovac")
    # ---- the pressure: a test app in app.slice that wants far more memory than its own ceiling lets it hold (memory.high),
    # and a second process of it that reads a file of its own over and over. The systemd-oomd acts on pressure only with
    # reclaim going on, and without swap only file pages are reclaimed: the process that holds memory is throttled at
    # the ceiling and reclaims nothing, the reader's pages (charged to the app's own cgroup) are reclaimed all the time.
    # (A single process that read a system file before: the file could be in the cache already, charged to whoever read
    # it first, and the process stuck at the ceiling stopped reading — one run saw the pressure and no reclaim in
    # app.slice for 3 minutes, and nothing was ended.)
    hog = ("import os, time\nf = '/var/tmp/pressao.bin'\nwith open(f, 'wb') as o:\n    for _ in range(16):\n        o.write(os.urandom(16 << 20))\n"
           "    o.flush()\n    os.fsync(o.fileno())\nif os.fork() == 0:\n    while True:\n        with open(f, 'rb') as i:\n"
           "            while i.read(1 << 20):\n                pass\nb = []\nwhile True:\n    b.append(b'\\x01' * (32 << 20))\n    b = b[-40:]\n"
           "    time.sleep(0.05)\n")
    c.run(f"echo {base64.b64encode(hog.encode()).decode()} | base64 -d > /tmp/pressao.py")
    scope = f"{mgr}/app.slice/app-teste-pressao.scope"
    since = c.run("date +%s")[0].strip()
    start = time.time()
    out, _ = c.run(f"({sysd} systemd-run --user --scope --quiet --collect --unit=app-teste-pressao.scope --slice=app.slice -p MemoryHigh=96M "
                   f"-p MemorySwapMax=0 python3 /tmp/pressao.py > /tmp/pressao.log 2>&1 &); sleep 2; test -d {scope} && echo COMECOU; "
                   f"for i in $(seq 180); do sleep 1; test -d {scope} || {{ echo \"acabou em $i s\"; break; }}; "
                   f"[ $((i % 15)) = 0 ] && echo \"$i s: $(tr '\\n' ' ' < {mgr}/app.slice/memory.pressure)$(grep -E '^pgscan ' {mgr}/app.slice/memory.stat)\"; done; "
                   f"test -d {scope} && echo AINDA-VIVO; tail -2 /tmp/pressao.log", 240)
    # (every cgroup the oomd ended since the test began: only the test app's)
    killed, _ = c.run(f"{as_root}journalctl --since @{since} --no-pager -o cat -u systemd-oomd | grep -E '^Killed '", 30)
    killed_units = [l.split()[1].rsplit("/", 1)[-1] for l in killed.splitlines() if l.startswith("Killed ") and len(l.split()) > 1]
    after, _ = c.run(f"sleep 3; pgrep -u {uid} -x -o niri.bin; pgrep -u {uid} -x kalango-shell.b; pgrep -u {uid} -x kalango-aprovac; "
                     f"{sysd} systemctl --user is-active kalango-shell.service")
    good &= check("COMECOU" in out and "acabou em" in out and "AINDA-VIVO" not in out and killed_units == ["app-teste-pressao.scope"]
                  and before.split() == after.split()[:3] and len(before.split()) == 3 and after.strip().endswith("active"),
                  "sessão: a pressão de memória forçada num app de teste na app.slice faz o systemd-oomd encerrar só ele; o niri, o shell e a "
                  "tela de aprovação seguem os mesmos processos", out + "\n" + killed + "\n" + before + "\n" + after)
    print(f"      o app de teste durou {time.time() - start:.0f} s")
    c.run(f"{sysd} systemctl --user stop app-teste-pressao.scope 2>/dev/null; rm -f /tmp/pressao.py /tmp/pressao.log /var/tmp/pressao.bin")
    return good


def mind_oomd(c, user, password):
    """systemd-oomd under memory pressure in the Mind's own job scope (kalango-conhecimento-<pid>-<n>.scope, which the
    service makes for an import with ManagedOOMMemoryPressure=kill): it ends that scope and nothing else — the Mind's
    service, niri, the shell and the approval screen stay the same processes.
    The pressure is brought in from outside: an import of invented notes starts the job, and a process that wants more
    than the scope's MemoryHigh (512M) and less than its MemoryMax (768M: that one would be the kernel's OOM, not the
    oomd), and that reads a file of its own over and over (the oomd acts only with pages being reclaimed: see
    session_limits), is moved into the job's scope, as root, before it allocates. The Mind's own import of 6000 notes
    peaks at 63 MB: no real vault of a test gets near the ceiling."""
    uid = c.uid(user)
    rt = f"/run/user/{uid}"
    sysd = f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus"
    app = f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/app.slice"
    as_root = f"echo {shlex.quote(password)} | sudo -S -p '' "
    vault = f"/home/{user}/Cofre-pressao"
    notes = (f"for i in range(20000):\n    open('{vault}/nota-%d.md' % i, 'w').write('# Nota %d\\n\\nO farol %d fica perto do porto. "
             "Veja [[nota-%d]].\\n' % (i, i, (i + 1) % 20000))\n")
    c.run(f"rm -rf {vault}; mkdir -p {vault}; echo {base64.b64encode(notes.encode()).decode()} | base64 -d > /tmp/cofre.py; python3 /tmp/cofre.py; rm -f /tmp/cofre.py", 180)
    # (the process waits until it is in the Mind's scope; then a file of its own, a reader of it, and 608 MB held)
    hog = ("import os, time\nwhile '/kalango-conhecimento-' not in open('/proc/self/cgroup').read():\n    time.sleep(0.05)\n"
           "f = '/var/tmp/pressao-mind.bin'\nwith open(f, 'wb') as o:\n    for _ in range(16):\n        o.write(os.urandom(16 << 20))\n"
           "    o.flush()\n    os.fsync(o.fileno())\nif os.fork() == 0:\n    while True:\n        with open(f, 'rb') as i:\n"
           "            while i.read(1 << 20):\n                pass\nb = []\nwhile True:\n    b.append(b'\\x01' * (32 << 20))\n    b = b[-19:]\n"
           "    time.sleep(0.05)\n")
    c.run(f"echo {base64.b64encode(hog.encode()).decode()} | base64 -d > /tmp/pressao-mind.py")
    # (the service up first, by a request, so that its process before and after is the same one)
    before, _ = c.run(f"XDG_RUNTIME_DIR={rt} timeout 30 kalango-mind --json stats >/dev/null 2>&1; "
                      f"pgrep -u {uid} -x -o niri.bin; pgrep -u {uid} -x kalango-shell.b; pgrep -u {uid} -x kalango-aprovac; "
                      f"{sysd} systemctl --user show kalango-knowd.service -p MainPID --value")
    since = c.run("date +%s")[0].strip()
    start = time.time()
    out, _ = c.run(f"rm -f /tmp/pressao-mind.pid; (python3 /tmp/pressao-mind.py & echo $! > /tmp/pressao-mind.pid; wait) >/dev/null 2>&1 & "
                   f"(XDG_RUNTIME_DIR={rt} timeout 400 kalango-mind --json vault import {vault} --mode leitura > /tmp/importar-pressao.json 2>&1; "
                   f"echo \"fim $?\" >> /tmp/importar-pressao.json) & "
                   f"scope=; for i in $(seq 600); do scope=$(ls -d {app}/kalango-conhecimento-*.scope 2>/dev/null | head -1); [ -n \"$scope\" ] && break; sleep 0.05; done; "
                   f"[ -n \"$scope\" ] || {{ echo SEM-ESCOPO; exit 0; }}; echo \"unidade $(basename $scope)\"; "
                   f"{as_root}sh -c \"cat /tmp/pressao-mind.pid > $scope/cgroup.procs\"; sleep 1; "
                   f"echo \"no escopo: $(cat $scope/cgroup.procs 2>/dev/null | tr '\\n' ' ')\"; "
                   f"for i in $(seq 240); do sleep 1; test -d $scope || {{ echo \"acabou em $i s\"; break; }}; "
                   f"[ $((i % 15)) = 0 ] && echo \"$i s: $(cat $scope/memory.current) B; $(head -1 $scope/memory.pressure)\"; done; "
                   f"test -d $scope && echo AINDA-VIVO; "
                   f"for i in $(seq 60); do grep -q '^fim' /tmp/importar-pressao.json 2>/dev/null && break; sleep 1; done; "
                   f"echo \"importação: $(tail -c 300 /tmp/importar-pressao.json | tr '\\n' ' ')\"", 420)
    killed, _ = c.run(f"{as_root}journalctl --since @{since} --no-pager -o cat -u systemd-oomd | grep -E '^Killed '", 30)
    killed_units = [l.split()[1].rsplit("/", 1)[-1] for l in killed.splitlines() if l.startswith("Killed ") and len(l.split()) > 1]
    after, _ = c.run(f"sleep 3; pgrep -u {uid} -x -o niri.bin; pgrep -u {uid} -x kalango-shell.b; pgrep -u {uid} -x kalango-aprovac; "
                     f"{sysd} systemctl --user show kalango-knowd.service -p MainPID --value; "
                     f"{sysd} systemctl --user is-active kalango-shell.service kalango-knowd.service; "
                     f"XDG_RUNTIME_DIR={rt} timeout 30 kalango-mind --json stats >/dev/null 2>&1 && echo MIND-RESPONDE")
    unit = re.search(r"unidade (kalango-conhecimento-\d+-\d+\.scope)", out)
    b, a = before.split(), after.split()
    good = check(unit is not None and "acabou em" in out and "AINDA-VIVO" not in out and killed_units == [unit.group(1)]
                 and len(b) == 4 and a[:4] == b and a[4:6] == ["active", "active"] and "MIND-RESPONDE" in after,
                 "Mind: sob pressão de memória no escopo do trabalho do Mind, o systemd-oomd encerra só esse escopo; o serviço do Mind "
                 "(o mesmo processo, que segue respondendo), o niri, o shell e a tela de aprovação seguem de pé",
                 out + "\n" + killed + "\n" + before + "\n" + after)
    print(f"      o escopo do Mind sob pressão durou {time.time() - start:.0f} s; o oomd encerrou: {' '.join(killed_units) or 'nada'}")
    c.run(f"pkill -u {uid} -f '^python3 /tmp/pressao-mind.py'; rm -rf {vault} /tmp/pressao-mind.py /tmp/pressao-mind.pid "
          "/tmp/importar-pressao.json /var/tmp/pressao-mind.bin")
    return good


def model_server_scope(c, user, password):
    """The local model that the engine starts for the shell (kalango-agente, run by the shell's helpers in its unit, in
    session.slice) goes to a scope of its own in app.slice, kalango-modelo-<the engine's pid>-<n>.scope, which the
    systemd-oomd watches. Only with a model in the image (a local test ISO); the published one has none and says so."""
    out, _ = c.run("ls /usr/share/kalango/modelos/*.gguf >/dev/null 2>&1 || echo SEM-MODELOS")
    if "SEM-MODELOS" in out:
        print("      (esta ISO não traz modelo: o escopo do servidor do modelo não foi exercitado)")
        return True
    uid = c.uid(user)
    procs = f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/session.slice/kalango-shell.service/cgroup.procs"
    as_root = f"echo {shlex.quote(password)} | sudo -S -p '' "
    # (a server already up — the shell's own engine starts one after the login — is printed and ended: the engine of
    # this test would find it answering and start none)
    up, _ = c.run(f"for s in $(pgrep -u {uid} -x llama-server); do echo \"servidor de antes: $(grep -o '[^/]*\\.slice/[^/]*$' /proc/$s/cgroup)\"; done; "
                  f"pkill -u {uid} -x llama-server; for i in $(seq 50); do pgrep -u {uid} -x llama-server >/dev/null || break; sleep 0.2; done")
    if up.strip():
        print("      " + up.strip().replace("\n", "\n      "))
    # (the engine where the shell runs it: a process with the shell's environment moves into the shell's unit — as
    # root, from outside — and then becomes the engine; it writes down the cgroup it becomes the engine in, since the
    # engine exits once the server answers, before the test could read its cgroup. The engine only gives the server a
    # scope of its own from the shell's unit, so the server's cgroup is the proof the move came first)
    c.run("rm -f /tmp/motor.pid /tmp/motor.cgroup /tmp/motor.log; (cd / && python3 /tmp/gio-kalango.py --shell exec sh -c "
          "'echo $$ > /tmp/motor.pid; i=0; while [ $i -lt 100 ] && ! grep -q /kalango-shell.service /proc/$$/cgroup; "
          "do i=$((i+1)); sleep 0.2; done; cat /proc/$$/cgroup > /tmp/motor.cgroup; exec kalango-agente modelo texto' "
          "> /tmp/motor.log 2>&1 &)")
    c.run(f"for i in $(seq 50); do [ -s /tmp/motor.pid ] && break; sleep 0.2; done; {as_root}sh -c 'cat /tmp/motor.pid > {procs}'")
    out, _ = c.run("for i in $(seq 50); do [ -s /tmp/motor.cgroup ] && break; sleep 0.2; done; p=$(cat /tmp/motor.pid); "
                   "echo \"motor $p $(grep -o '[^/]*\\.slice/[^/]*$' /tmp/motor.cgroup)\"; "
                   "for i in $(seq 170); do kill -0 $p 2>/dev/null || break; sleep 1; done; tail -2 /tmp/motor.log; "
                   f"s=$(pgrep -u {uid} -x llama-server | head -1); "
                   "echo \"servidor $(grep -o '[^/]*\\.slice/[^/]*$' /proc/$s/cgroup) $(ps -o rss= -p $s) kB\"", 240)
    engine = re.search(r"motor (\d+) session\.slice/kalango-shell\.service", out)
    good = check(engine is not None and re.search(rf"servidor app\.slice/kalango-modelo-{engine.group(1)}-\d+\.scope \d+ kB", out) is not None,
                 "modelo: o servidor do modelo que o motor sobe para o shell (na session.slice) vai para um escopo próprio da app.slice, "
                 "que o systemd-oomd vigia", out)
    rss = re.search(r"servidor \S+ (\d+) kB", out)
    if rss:
        print(f"      RAM do servidor do modelo (RSS), no escopo dele: {int(rss.group(1)) / 1024:.0f} MB")
    c.run(f"pkill -u {uid} -x llama-server; rm -f /tmp/motor.pid /tmp/motor.cgroup /tmp/motor.log")
    return good


def remote_and_audio(c, user, vm_dir, password):
    """Kalango Remote and Kalango Audio in the session's environment (the session's variables reach systemd, imagem/
    construir.sh): each one opens from the shell's launcher in a scope of its own in app.slice, with the portal's
    variables, and stays up; the Remote with what its screen capture needs (niri found, no loader variable — kalangod
    refuses a core that has one — and kalangod's allow list in place); the Audio captures what an app plays (a tone of
    pw-play, recorded by a session of its own through PipeWire, from its scope); the Audio's "Importar sessão" opens the system's
    chooser through the portal (FileChooser.OpenFile); and so does the Remote's "Importar chave existente", through a
    helper of its own: the portal refuses every request of the Remote itself, which nobody may inspect
    (PR_SET_DUMPABLE=0, what kalangod asks of it), so the app asks the chooser from a short-lived copy of its binary that
    does only that (kalango-remote --choose-file), and its GTK asks the portal nothing."""
    good = True
    uid = c.uid(user)
    rt = f"/run/user/{uid}"
    gui = "cd / && python3 /tmp/gio-kalango.py --shell"
    niri = f"NIRI_SOCKET=$(ls {rt}/niri.*.sock | head -1) niri msg"
    awake(c, vm_dir)
    # (the Audio's capture, as a person sets it up: a session that records what an app plays and starts with the app —
    # here the app is pw-play, with a tone —, in the Audio's own file before it opens)
    audio_dir = f"/home/{user}/teste-audio"
    session = [{"name": "Teste de captura", "auto_run": 1, "uid": 7, "next_id": 3, "blocks": [
        {"id": 1, "kind": "app_source", "x": 2.0, "y": 2.0, "enabled": True, "outs": [2],
         "p": {"n": {}, "s": {"device": "default", "app": "name:pw-play"}}},
        {"id": 2, "kind": "recorder", "x": 10.0, "y": 2.0, "enabled": True, "outs": [],
         "p": {"n": {"bitrate": 256.0, "depth": 16.0, "dither": 0.0, "split_on": 0.0, "split_size": 5.0, "stop_on": 0.0, "stop_size": 1.0,
                     "silence_on": 0.0, "silence_action": 1.0, "silence_time": 10.0, "silence_db": -50.0, "pause": 0.0, "split_req": 0.0},
               "s": {"folder": audio_dir, "file_name": "captura %counter", "format": "WAV", "split_unit": "space*1", "stop_unit": "time*3600"}}}]}]
    tone = ("import math, struct, wave\nw = wave.open('/tmp/tom.wav', 'wb')\nw.setnchannels(2)\nw.setsampwidth(2)\nw.setframerate(48000)\n"
            "w.writeframes(b''.join(struct.pack('<hh', v, v) for v in (int(12000 * math.sin(2 * math.pi * 440 * i / 48000)) for i in range(48000 * 30))))\n"
            "w.close()\n")
    c.run(f"mkdir -p /home/{user}/.config/kalango/audio {audio_dir}; "
          f"echo {base64.b64encode(json.dumps(session).encode()).decode()} | base64 -d > /home/{user}/.config/kalango/audio/sessions.json; "
          f"echo {base64.b64encode(tone.encode()).decode()} | base64 -d > /tmp/tom.py; python3 /tmp/tom.py", 60)
    # (as root: the Remote's core is not dumpable, so its owner cannot read its exe link nor its environment)
    root = f"echo {shlex.quote(password)} | sudo -S -p '' "
    for app, proc, exe in (("os.kalango.Remote", "kalango-remote", "/usr/lib/kalango/remote/kalango-remote"), ("os.kalango.Audio", "kalango-audio", "/usr/bin/kalango-audio")):
        out, _ = c.run(f"({gui} exec kalango-shell abrir-app {app} >/tmp/app.log 2>&1); sleep 15; p=$(pgrep -u {uid} -x {proc} | head -1); "
                       f"test -n \"$p\" && echo \"ABERTO $({root}readlink /proc/$p/exe)\" && grep -o 'app\\.slice/.*' /proc/$p/cgroup && "
                       f"{root}cat /proc/$p/environ | tr '\\0' '\\n' | grep -E '^(XDG_CURRENT_DESKTOP|GDK_DEBUG|GTK_USE_PORTAL|NIRI_SOCKET|WAYLAND_DISPLAY|LD_[A-Z_]*)=' | sort; "
                       f"{niri} windows | grep -c 'App ID: \"{app}\"'; tail -2 /tmp/app.log", 60)
        lines = [l.strip() for l in out.splitlines()]
        loaders = [l for l in lines if l.startswith("LD_") and l != "LD_LIBRARY_PATH=/usr/lib/kalango/remote"]
        good &= check(f"ABERTO {exe}" in out and re.search(rf"app\.slice/app-kalango-{re.escape(app)}-\d+\.scope", out) is not None
                      and "XDG_CURRENT_DESKTOP=KalangoOS" in lines and "GDK_DEBUG=portals" in lines and any(l.startswith("NIRI_SOCKET=/run/user/") for l in lines)
                      and any(l.startswith("WAYLAND_DISPLAY=wayland-") for l in lines) and not loaders and "1" in lines,
                      f"{app.split('.')[-1]}: abre pelo lançador do shell num escopo próprio da app.slice, com o ambiente da sessão (portal e niri), "
                      "sem variável de carregador, e a janela fica de pé", out)
    # (the tone, played by pw-play in the session's environment while the Audio's session runs: into the VM's sound card,
    # or into a null sink of PipeWire's for this boot when the VM has none; then the session stops, as its button does)
    play = ("pw-dump | grep -q '\"media.class\": \"Audio/Sink\"' || pw-cli create-node adapter "
            "'{ factory.name=support.null-audio-sink node.name=kalango-teste media.class=Audio/Sink object.linger=true audio.position=[ FL FR ] }' >/dev/null; "
            "sleep 1; pw-play /tmp/tom.wav & p=$!; sleep 10; "
            "for r in $(pgrep -x pw-record); do echo \"pw-record $(grep -o 'app\\.slice/.*' /proc/$r/cgroup)\"; done; kill $p\n")
    c.run(f"echo {base64.b64encode(play.encode()).decode()} | base64 -d > /tmp/tocar.sh")
    played, _ = c.run(f"({gui} exec bash /tmp/tocar.sh) 2>&1", 60)
    pid = c.run(f"pgrep -u {uid} -x kalango-audio | head -1")[0].strip()
    stop, stop_code = bus_action(c, user, "os.kalango.Audio", "rodar", pid or "0")
    # (the peak and the pitch of what was recorded: the pitch from the stretch where the file is loud — the first
    # channel's upward zero crossings there, at the sample rate the file's own header gives; silence around it counts nothing)
    peak = ("import glob, struct, sys\nfor f in sorted(glob.glob(sys.argv[1] + '/*.wav')):\n    d = open(f, 'rb').read()\n"
            "    h = d.find(b'fmt ')\n    ch, rate = struct.unpack('<HI', d[h + 10:h + 16]) if h >= 0 and len(d) >= h + 16 else (2, 48000)\n"
            "    d = d[d.find(b'data') + 8:] if b'data' in d else b''\n    n = len(d) // 2\n    s = struct.unpack('<%dh' % n, d[:2 * n])\n"
            "    top = max(map(abs, s), default=0)\n    l = s[0::ch or 1]\n"
            "    loud = [i for i, v in enumerate(l) if top > 0 and abs(v) * 2 >= top]\n    a, b = (loud[0], loud[-1]) if loud else (0, 0)\n"
            "    up = sum(1 for i in range(a + 1, b + 1) if l[i - 1] < 0 <= l[i])\n"
            "    print('ARQUIVO %.1f s pico %d tom %.1f Hz' % (n / 2 / 48000, top, up * rate / (b - a) if b > a else 0))\n")
    c.run(f"echo {base64.b64encode(peak.encode()).decode()} | base64 -d > /tmp/pico.py")
    rec, _ = c.run(f"sleep 3; ls -l {audio_dir}; python3 /tmp/pico.py {audio_dir}", 120)
    files = [(float(a), int(b), float(hz)) for a, b, hz in re.findall(r"ARQUIVO ([\d.]+) s pico (\d+) tom ([\d.]+) Hz", rec)]
    good &= check(stop_code == 0 and re.search(r"pw-record app\.slice/app-kalango-os\.kalango\.Audio-\d+\.scope", played) is not None
                  and any(secs >= 3 and top >= 3000 and abs(hz - 440) <= 10 for secs, top, hz in files),
                  "Audio: a sessão que grava o som de um app (um tom do pw-play) o captura pelo PipeWire, com o pw-record no escopo do "
                  "Audio na app.slice, e o arquivo gravado tem o tom (pelo pico e pela frequência, 440 Hz)", played + "\n" + stop + "\n" + rec)
    for secs, top, hz in files:
        print(f"      o que o Audio gravou: {secs:.1f} s, pico {top} (o tom tocado tem 12000), {hz:.1f} Hz (o tom tocado tem 440)")
    out, _ = c.run("stat -c '%U %a' /run/kalango/controle-remoto; tr '\\0' '\\n' < /proc/$(pgrep -u " + uid + " -x -o niri.bin)/environ | grep -c '^KALANGO_NIRI_CONTROLE='")
    good &= check(out.split()[:1] == ["root"] and out.strip().endswith("1"),
                  "Remote: a captura de tela do niri segue fechada atrás da lista do kalangod (o arquivo é do root e o niri o consulta)", out)
    # (the Audio's import, as its menu does: the app's action on its own connection, NON_UNIQUE)
    pid = c.run(f"pgrep -u {uid} -x kalango-audio | head -1")[0].strip()
    out, code = bus_action(c, user, "os.kalango.Audio", "importar", pid or "0")
    seen, _ = c.run(f"sleep 6; {niri} windows | grep -E 'App ID|Title'", 30)
    try:
        print("      a tela da VM com o seletor do Audio: " + screenshot(vm_dir, "audio-seletor"))
    except OSError as e:
        print(f"      (sem a foto do seletor do Audio: {e})")
    try:
        monitor(vm_dir, "sendkey esc")
    except OSError as e:
        print(f"      (sem o Esc pelo monitor do QEMU: {e})")
    gone, _ = c.run(f"sleep 3; {niri} windows | grep -c 'os.kalango.Seletor'; pgrep -u {uid} -x kalango-audio >/dev/null && echo AUDIO-VIVO")
    good &= check(code == 0 and "os.kalango.Seletor" in seen and "xdg-desktop-portal" not in seen and gone.split()[:1] == ["0"] and "AUDIO-VIVO" in gone,
                  "Audio: \"Importar sessão\" abre o seletor do KalangoOS pelo portal (FileChooser.OpenFile), e o Esc o fecha com o app de pé",
                  out + "\n" + seen + "\n" + gone)
    # (the Remote's "Importar chave existente", as the app runs it: its own program — /usr/lib/kalango/remote/
    # kalango-remote, the app's /proc/self/exe — with only what the app hands it of its environment (the loader's path,
    # the bus, HOME, the language: portal_chooser.rs), in the app's scope, where a child of the app is: a process moves
    # into it, as root, and then starts the helper. The portal then knows the request as the Remote's, and the shell's
    # chooser names the Remote — the app id the portal hands the shell's backend is read off the bus. The button
    # itself is not clicked)
    remote_pid = c.run(f"pgrep -u {uid} -x kalango-remote | head -1")[0].strip()
    remote_cg = c.run(f"sed -n 's/^0:://p' /proc/{remote_pid or 0}/cgroup")[0].strip()
    helper = ("sh -c 'echo $$ > /tmp/ajudante.pid; i=0; while [ $i -lt 100 ] && ! grep -q /app-kalango-os.kalango.Remote- /proc/$$/cgroup; "
              "do i=$((i+1)); sleep 0.2; done; echo \"ajudante $(sed -n s/^0:://p /proc/$$/cgroup)\"; "
              "env -i LD_LIBRARY_PATH=/usr/lib/kalango/remote DBUS_SESSION_BUS_ADDRESS=\"$DBUS_SESSION_BUS_ADDRESS\" "
              "XDG_RUNTIME_DIR=\"$XDG_RUNTIME_DIR\" HOME=\"$HOME\" LANG=\"$LANG\" /usr/lib/kalango/remote/kalango-remote "
              f"--choose-file \"Importar chave existente\" /home/{user}/.ssh; echo fim $?'")
    watch = (f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus timeout 20 stdbuf -oL busctl --user monitor "
             "--match type=method_call,interface=org.freedesktop.impl.portal.FileChooser,member=OpenFile")

    def start_helper():
        c.run(f"rm -f /tmp/ajudante.pid /tmp/remote-chave.log /tmp/portal-pedido.log; ({watch} > /tmp/portal-pedido.log 2>&1 &); "
              f"({gui} exec {helper} > /tmp/remote-chave.log 2>&1 &)")
        c.run(f"for i in $(seq 50); do [ -s /tmp/ajudante.pid ] && break; sleep 0.2; done; "
              f"{root}sh -c \"cat /tmp/ajudante.pid > /sys/fs/cgroup{remote_cg}/cgroup.procs\"")

    c.run(f"mkdir -p /home/{user}/.ssh; rm -f /tmp/remote-chave.log")
    awake(c, vm_dir)
    start_helper()
    seen, _ = c.run(f"sleep 6; {niri} windows | grep -E 'App ID|Title'", 30)
    try:
        print("      a tela da VM com o seletor do Remote: " + screenshot(vm_dir, "remote-seletor"))
    except OSError as e:
        print(f"      (sem a foto do seletor do Remote: {e})")
    try:
        monitor(vm_dir, "sendkey esc")
    except OSError as e:
        print(f"      (sem o Esc pelo monitor do QEMU: {e})")
    gone, _ = c.run(f"sleep 3; {niri} windows | grep -c 'os.kalango.Seletor'; cat /tmp/remote-chave.log; pgrep -u {uid} -x kalango-remote >/dev/null && echo REMOTE-VIVO; "
                    "echo \"pedidos ao seletor em nome do Remote: $(grep -c 'STRING \"os.kalango.Remote\"' /tmp/portal-pedido.log)\"")
    # (line by line: the serial console ends every line with \r\n, and a "$" over the whole text does not match before
    # the \r — the first VM that ran this found the helper in the Remote's scope and failed it)
    in_scope = any(re.fullmatch(r"ajudante /user\.slice/.*/app\.slice/app-kalango-os\.kalango\.Remote-\d+\.scope", l.strip())
                   for l in gone.splitlines())
    good &= check("os.kalango.Seletor" in seen and "Importar chave existente" in seen and "xdg-desktop-portal" not in seen
                  and "pedidos ao seletor em nome do Remote: 1" in gone and in_scope and remote_cg.endswith(".scope")
                  and gone.split()[:1] == ["0"] and "fim 1" in gone and "REMOTE-VIVO" in gone,
                  "Remote: \"Importar chave existente\" abre o seletor do KalangoOS pelo portal (o ajudante kalango-remote --choose-file, no "
                  "escopo do Remote e com o ambiente que o app lhe dá), o portal o conhece como o Remote (os.kalango.Remote), e o Esc o "
                  "fecha como cancelado, com o app de pé", f"escopo do Remote: {remote_cg}\n" + seen + "\n" + gone)
    # (and a file chosen: the only one in the folder, Down and Enter in the chooser, and its path comes back to the
    # helper through the real portal)
    key = f"/home/{user}/.ssh/chave-teste"
    c.run(f"rm -rf /home/{user}/.ssh/* /tmp/remote-chave.log; printf 'chave de teste\\n' > {key}; chown -R {user}: /home/{user}/.ssh")
    awake(c, vm_dir)
    start_helper()
    c.run("sleep 6")
    try:
        monitor(vm_dir, "sendkey down")
        time.sleep(1)
        monitor(vm_dir, "sendkey ret")
    except OSError as e:
        print(f"      (sem as teclas pelo monitor do QEMU: {e})")
    chosen, _ = c.run(f"sleep 3; cat /tmp/remote-chave.log; {niri} windows | grep -c 'os.kalango.Seletor'")
    said = [l.strip() for l in chosen.splitlines() if l.strip()]
    good &= check(key in said and "fim 0" in said and said[-1:] == ["0"],
                  "Remote: no seletor que o ajudante abre pelo portal, o arquivo escolhido volta como o caminho dele", chosen)
    # (the Remote itself asks the portal nothing: its GTK has the portals off, kalango-remote's keep_gtk_off_the_portal,
    # and the portal, which cannot inspect it, refused GTK's reads at its start — its settings and a monitor)
    refused, _ = c.run(f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus journalctl --user -b -q --no-pager -o cat "
                       "-t kalango-remote | grep -c -i 'portal'")
    good &= check(refused.strip() == "0", "Remote: o app não pede nada ao portal pelo GTK (que o portal lhe recusaria): nenhuma linha do portal no diário dele", refused)
    c.run(f"pkill -u {uid} -x kalango-audio; pkill -u {uid} -x kalango-remote; rm -f /tmp/app.log /tmp/remote-chave.log /tmp/ajudante.pid /tmp/portal-pedido.log /tmp/tom.py /tmp/tom.wav "
          f"/tmp/tocar.sh /tmp/pico.py; rm -rf /home/{user}/.ssh/* {audio_dir} /home/{user}/.config/kalango/audio; "
          f"({gui} exec pw-cli destroy kalango-teste) >/dev/null 2>&1")
    return good


def mind_in_image(c):
    """The Mind comes with the native apps (imagem/construir.sh): an image built with KALANGO_IMAGEM_SEM_APPS=1 has neither
    it nor the Remote, and the Mind's checks say so and move on. An image with the Remote and without the Mind fails them."""
    have, _ = c.run("for f in /usr/bin/kalango-knowd /usr/lib/kalango/remote/kalango-remote; do test -e $f && echo $f; done")
    if not have.strip():
        print("      (esta ISO foi montada sem os apps nativos: o Kalango Mind não está nela)")
        return False
    return True


def mind_up(c, user):
    """Kalango Mind in a session: its socket is open from the start, the service is not running before the first request,
    and the first request through the socket starts it (socket activation: nothing else starts it here) and gets its
    answer. Returns (good, the service's pid)."""
    uid = c.uid(user)
    sysd = f"XDG_RUNTIME_DIR=/run/user/{uid} DBUS_SESSION_BUS_ADDRESS=unix:path=/run/user/{uid}/bus"
    out, _ = c.run(f"{sysd} systemctl --user is-active kalango-knowd.socket kalango-knowd.service; stat -c '%a %U' /run/user/{uid}/kalango/know.sock")
    lines = [l.strip() for l in out.splitlines()]
    good = check(lines[:1] == ["active"] and lines[-1:] == [f"600 {user}"], "Mind: o soquete do serviço está aberto na sessão (só a pessoa o usa)", out)
    good &= check(lines[1:2] == ["inactive"], "Mind: antes do primeiro pedido o serviço não roda (só o soquete espera)", out)
    out, code = c.run(f"XDG_RUNTIME_DIR=/run/user/{uid} kalango-mind --json status 2>&1")
    pid = re.search(r'"pid":\s*(\d+)', out)
    good &= check(code == 0 and '"via": "kalango-knowd"' in out and pid is not None, "Mind: o serviço responde à linha de comando da pessoa", out)
    act, _ = c.run(f"{sysd} systemctl --user is-active kalango-knowd.service; {sysd} systemctl --user show --no-pager kalango-knowd.service -p TriggeredBy -p MainPID")
    good &= check(act.splitlines()[:1] == ["active"] and "TriggeredBy=kalango-knowd.socket" in act and pid is not None and f"MainPID={pid.group(1)}" in act,
                  "Mind: o primeiro pedido pelo soquete subiu o serviço, e é ele o processo que respondeu", act)
    return good, pid.group(1) if pid else ""


def train(c, user, vm_dir):
    """Kalango Train in the image, when it is there (imagem/construir.sh, KALANGO_IMAGEM_TRAIN): its four programs together
    and with every library, the launcher entry, icon, licence, crates and source note; its folder comes with the account and
    a process in the agents' slice does not open it; the app opens from the launcher in a scope of its own and its receiver
    answers. (Training itself needs an NVIDIA card and the environment the person installs: not here.)"""
    have, _ = c.run("test -e /usr/lib/kalango/train/kalango-train-app && echo sim")
    if have.strip() != "sim":
        print("      (o Kalango Train não está nesta ISO)")
        return True
    uid = c.uid(user)
    rt = f"/run/user/{uid}"
    sysd = f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus"
    lib, doc = "/usr/lib/kalango/train", "/usr/share/doc/kalango/train"
    names = ("kalango-train-app", "kalango-train", "kalango-train-sandbox", "kalango-train-ambiente")
    files = " ".join([f"{lib}/{n}" for n in names] + [f"{doc}/{n}" for n in ("LICENSE", "NOTICE", "COMMIT", "DEPENDENCIAS.txt")]
                     + ["/usr/bin/kalango-train", "/usr/bin/kalango-train-app", "/usr/share/applications/os.kalango.Train.desktop",
                        "/usr/share/icons/hicolor/512x512/apps/os.kalango.Train.png"])
    out, _ = c.run(f"for f in {files}; do test -s $f || echo FALTA $f; done; ldd {' '.join(f'{lib}/{n}' for n in names)} | grep 'not found'; "
                   f"ls {lib}/avaliacao/*.jsonl | wc -l; kalango-train --version; stat -c 'pasta %a' ~/.local/share/kalango/train ~/.local/share/kalango-train")
    good = check("FALTA" not in out and "not found" not in out and "kalango-train 0." in out and out.count("pasta 700") == 2 and "4" in out.split(),
                 "Train: os quatro programas (sem biblioteca faltando), o atalho, o ícone, a licença, as crates, os casos do portão e as duas pastas fechadas da conta", out)
    tool = "/usr/lib/kalango/treino"
    out, _ = c.run(f"for f in liquid-finetune/COMMIT liquid-finetune/LICENSE llama.cpp/LICENSE llama.cpp/convert_hf_to_gguf.py; do "
                   f"test -s {tool}/$f || echo FALTA $f; done; {tool}/llama.cpp/build/bin/llama-quantize --help 2>&1 | grep -c Q4_K_M; "
                   "kalango-train ambiente ver")
    good &= check("FALTA" not in out and out.split()[:1] != ["0"] and "faltam arquivos do sistema" not in out and "huggingface.co" in out,
                  "Train: a ferramenta de treino, o conversor e o llama-quantize estão na imagem, e o plano do ambiente diz o que baixa", out)
    lsm, _ = c.run("cat /sys/kernel/security/lsm")
    for folder in ("kalango/train", "kalango-train"):
        probe = f"/home/{user}/.local/share/{folder}/guarda-teste"
        c.run(f"echo x > {probe}")
        out, code = c.run(f"{sysd} systemd-run --user --slice=kalango-agentes.slice --wait --pipe --quiet cat {probe} 2>&1")
        if "bpf" in lsm:
            good &= check(code != 0 and ("not permitted" in out or "negada" in out.lower()), f"Train: um agente NÃO abre ~/.local/share/{folder} (eBPF)", out)
        c.run(f"rm -f {probe}")
    awake(c, vm_dir)
    c.run(f"echo {base64.b64encode(GIO_PY.encode()).decode()} | base64 -d > /tmp/gio-kalango.py")
    gui = "cd / && python3 /tmp/gio-kalango.py --shell"
    niri = f"NIRI_SOCKET=$(ls {rt}/niri.*.sock | head -1) niri msg"
    # (the name of a process has 15 characters)
    out, _ = c.run(f"({gui} exec kalango-shell abrir-app os.kalango.Train >/tmp/train-app.log 2>&1); sleep 15; "
                   f"p=$(pgrep -u {uid} -x kalango-train-a | head -1); test -n \"$p\" && echo ABERTO && cat /proc/$p/cgroup; "
                   f"{niri} windows | grep -i -A1 'os.kalango.Train'; tail -3 /tmp/train-app.log", 60)
    good &= check("ABERTO" in out and "os.kalango.Train" in out and re.search(r"/app\.slice/app-kalango-os\.kalango\.Train-\d+\.scope", out),
                  "Train: o app abre pelo lançador do shell, num escopo próprio da app.slice, e fica de pé", out)
    try:
        print("      a tela da VM com o app: " + screenshot(vm_dir, "train-app"))
    except OSError as e:
        print(f"      (sem a foto da tela: o monitor do QEMU em {vm_dir} não respondeu: {e})")
    c.run(f"pkill -u {uid} -x kalango-train-a")
    # ---- the receiver: the service the app starts, on the socket where the agent sends its traces
    out, _ = c.run(f"(XDG_RUNTIME_DIR={rt} setsid kalango-train daemon >/tmp/traind.log 2>&1 &); sleep 3; stat -c '%a %U' {rt}/kalango/traind.sock; "
                   f"pkill -u {uid} -x kalango-train; tail -3 /tmp/traind.log")
    good &= check(f"600 {user}" in out, "Train: o receptor sobe e só a pessoa usa o soquete dele", out)
    return good


def mind(c, user, vm_dir):
    """Kalango Mind (kalangoos/kalango-mind at the release's MIND_REF; imagem/construir.sh): the service, the person's command
    line and the app are in the system, with the licence, the crates and the commit; the service starts on demand through
    its socket, outside the agents' slice, with its limits in the kernel; the person remembers something and confirms it
    with the one-time code; the gate: an agent, through kalangod (Landlock, seccomp, the eBPF guard — the way the agents of
    this image reach the system), neither reads the code nor reaches the service by its socket nor opens the database
    itself, nor writes, removes, renames or links anything of the service's folders, nor leaves its box through the
    person's systemd; in the agents' slice of the person's systemd (the eBPF guard and the service's own check) a process
    opens neither the code nor the database by their paths and is not served; the app opens as the launcher opens it, and
    the launcher and the Central de Apps find it; and what it opens through the portal goes to the system's chooser,
    Editor and Arquivos."""
    good = True
    uid = c.uid(user)
    rt = f"/run/user/{uid}"
    sysd = f"XDG_RUNTIME_DIR={rt} DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus"
    me = f"XDG_RUNTIME_DIR={rt}"
    db = f"/home/{user}/.local/share/kalango/mind"
    awake(c, vm_dir)
    ref = re.search(r"MIND_REF:\s*([0-9a-f]{40})", open(os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".github/workflows/release.yml")).read())
    # ---- the files: the three programs, the units (the socket enabled for every person's session), the limits, the launcher
    # entry and its icon, the licence, the crates and the commit the programs came from (the release's MIND_REF)
    doc = "/usr/share/doc/kalango/mind"
    files = ("/usr/bin/kalango-knowd /usr/bin/kalango-mind /usr/bin/kalango-mind-app /usr/lib/systemd/user/kalango-knowd.service "
             "/usr/lib/systemd/user/kalango-knowd.socket /usr/lib/systemd/user/kalango-knowd.service.d/90-kalangoos.conf "
             "/usr/lib/systemd/user/kalango-knowd.socket.d/90-kalangoos.conf "
             "/usr/share/applications/os.kalango.Mind.desktop /usr/share/icons/hicolor/128x128/apps/os.kalango.Mind.png "
             f"/usr/share/icons/hicolor/128x128/apps/kalango-mind.png {doc}/LICENSE {doc}/NOTICE {doc}/COMMIT {doc}/DEPENDENCIAS.txt")
    out, _ = c.run(f"for f in {files}; do test -s $f || echo FALTA $f; done; readlink /usr/lib/systemd/user/sockets.target.wants/kalango-knowd.socket; "
                   "ldd /usr/bin/kalango-knowd /usr/bin/kalango-mind /usr/bin/kalango-mind-app | grep -c 'not found'; "
                   f"kalango-knowd --version; echo commit $(cat {doc}/COMMIT); grep -c -E '^know-(daemon|cli|app) 0[.]' {doc}/DEPENDENCIAS.txt; "
                   "grep -h -E '^(Exec|Icon|StartupWMClass|ConditionUser)=' /usr/share/applications/os.kalango.Mind.desktop /usr/lib/systemd/user/kalango-knowd.socket.d/90-kalangoos.conf; "
                   "stat -c 'skel %a' /etc/skel/.local/share/kalango/mind")
    lines = [l.strip() for l in out.splitlines()]
    good &= check("FALTA" not in out and "../kalango-knowd.socket" in out and lines[1:2] == ["0"] and "kalango-knowd 0." in out
                  and ref is not None and f"commit {ref.group(1)}" in out and "3" in lines and "Exec=kalango-mind-app" in out
                  and "StartupWMClass=os.kalango.Mind" in out and "ConditionUser=!@system" in out and "skel 700" in out,
                  "Mind: os três programas (sem biblioteca faltando), as unidades com o soquete ligado só para contas de gente, os limites, "
                  "o atalho, o ícone, a licença, as crates e o commit do MIND_REF da release", out)
    # ---- the licences of the other two apps that come from repositories of their own, and where their source is
    for app, licence, key, more in (("remote", "GNU AFFERO GENERAL PUBLIC LICENSE", "REMOTE_REF", "TERCEIROS.txt TERCEIROS-cloudflared.txt TERCEIROS-C.txt"), ("audio", "GNU GENERAL PUBLIC LICENSE", "AUDIO_REF", "")):
        d = f"/usr/share/doc/kalango/{app}"
        want = re.search(key + r":\s*([0-9a-f]{40})", open(os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), ".github/workflows/release.yml")).read())
        out, _ = c.run(f"for f in LICENSE DEPENDENCIAS.txt COMMIT FONTE.txt {more}; do test -s {d}/$f || echo FALTA $f; done; head -1 {d}/LICENSE; echo commit $(cat {d}/COMMIT); "
                       f"grep -c . {d}/DEPENDENCIAS.txt; grep -o 'commit [0-9a-f]*' {d}/FONTE.txt | head -1")
        good &= check("FALTA" not in out and licence in out and want is not None and out.count(f"commit {want.group(1)}") == 2,
                      f"{app}: a licença, as crates e a oferta do código-fonte do commit do {key} da release", out)
    # ---- the service, on demand
    up, pid = mind_up(c, user)
    good &= up
    # (outside the agents' slice, which it refuses as callers; what of the limits reaches the kernel: memory, CPU weight, OOM)
    out, _ = c.run(f"{sysd} systemctl --user show --no-pager kalango-knowd.service -p ControlGroup -p MemoryHigh -p MemoryMax -p CPUWeight "
                   f"-p Nice -p OOMScoreAdjust; cat /proc/{pid or 0}/oom_score_adj; "
                   f"cg=$({sysd} systemctl --user show kalango-knowd.service -p ControlGroup --value); cat /sys/fs/cgroup$cg/memory.high /sys/fs/cgroup$cg/memory.max /sys/fs/cgroup$cg/cpu.weight 2>&1")
    want = ["/app.slice/kalango-knowd.service", "MemoryHigh=268435456", "MemoryMax=536870912", "CPUWeight=20", "Nice=10", "OOMScoreAdjust=500"]
    lines = [l.strip() for l in out.splitlines()]
    good &= check(all(w in out for w in want) and "kalango-agentes" not in out and lines[-4:] == ["500", "268435456", "536870912", "20"],
                  "Mind: o serviço roda fora da fatia dos agentes, com o teto de memória, o peso de CPU e o ajuste do OOM valendo no kernel", out)
    # (the disk weight and the oomd line too: the person's manager gets the io controller and systemd-oomd runs,
    # imagem/construir.sh. The kernel applies the weight with BFQ or iocost: the VM's disk scheduler goes to the log)
    out, _ = c.run(f"cat /sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers; "
                   f"cg=$({sysd} systemctl --user show kalango-knowd.service -p ControlGroup --value); cat /sys/fs/cgroup$cg/io.weight; "
                   f"{sysd} systemctl --user show --no-pager kalango-knowd.service -p IOWeight -p ManagedOOMMemoryPressure; "
                   "systemctl is-active systemd-oomd.service; cat /sys/block/vda/queue/scheduler 2>/dev/null | head -1")
    lines = [l.strip() for l in out.splitlines()]
    good &= check(len(lines) >= 5 and "io" in lines[0].split() and lines[1] == "default 20" and "IOWeight=20" in lines
                  and "ManagedOOMMemoryPressure=kill" in lines and "active" in lines,
                  "Mind: o peso de disco do serviço vale no cgroup dele (o gerenciador da pessoa recebe o controlador io) e o systemd-oomd o vigia", out)
    print(f"      escalonador do disco da VM: {lines[-1] if lines else '?'} (o peso de disco vale com o BFQ ou o iocost)")
    rss, _ = c.run(f"ps -o rss= -p {pid or 0}")
    kb = int(rss.strip()) if rss.strip().isdigit() else -1
    print(f"      RAM do serviço (RSS) depois de responder: {kb / 1024:.1f} MB")
    good &= check(0 < kb < 40 * 1024, "Mind: o serviço em repouso usa menos de 40 MB (o alvo do plano)", rss)
    # ---- the person remembers something: it waits, pending, with a one-time code that only the person's session reads
    out, code = c.run(f"{me} kalango-mind --json remember 'A reuniao de teste e as 10h' --about 'Reuniao de teste' 2>&1")
    rev = re.search(r'"revisao":\s*"([^"]+)"', out)
    token = f"{rt}/kalango/mind-confirm/{rev.group(1)}.token" if rev else f"{rt}/kalango/mind-confirm/nenhum.token"
    good &= check(code == 0 and rev is not None and '"confirmado": false' in out, "Mind: lembrar cria um item pendente com um código de confirmação", out)
    # (only its first 12 characters come through the console, the test's log, which the CI keeps when a run fails: a
    # leak of the code would carry them, and the code itself is never written anywhere, as docs/TELAS.md of the Mind asks)
    secret, code = c.run(f"stat -c '%a %U' {rt}/kalango/mind-confirm {token}; wc -c < {token}; head -c 12 {token}; echo")
    lines = [l.strip() for l in secret.splitlines()]
    good &= check(code == 0 and lines[:2] == [f"700 {user}", f"600 {user}"] and len(lines) == 4 and lines[2].isdigit() and int(lines[2]) >= 32
                  and len(lines[3]) == 12, "Mind: o código fica em %t/kalango/mind-confirm (pasta 700, arquivo 600) e a sessão da pessoa o lê", secret)
    code_text = lines[3] if len(lines) == 4 else "\x00"
    confirm = f"{rt}/kalango/mind-confirm"
    token_bytes = lines[2] if len(lines) == 4 else "?"
    # ---- what an agent tries (each one must fail, and the code must never come back in what it gets)
    # (the service just made the confirmation folder: the eBPF guard looks for the runtime folders every second, guard.rs; the
    # database folder comes with the account, /etc/skel, so the guard knows it from the session's start: no wait for it)
    time.sleep(2)
    c.run(f"echo conteudo-sonda > {db}/sonda")
    lsm, _ = c.run("cat /sys/kernel/security/lsm")
    agent = lambda cmd: c.run(f"{sysd} systemd-run --user --slice=kalango-agentes.slice --wait --pipe --quiet {cmd} 2>&1", 90)
    denied = lambda o: "not permitted" in o or "negad" in o.lower() or "Operation" in o or "recus" in o.lower() or "refus" in o.lower() or "denied" in o
    if "bpf" in lsm.split(","):
        # (the agents' slice of the person's own systemd, where the agents service of the image runs its work when it is in
        # the image: here only the eBPF guard and the Mind service's own check of the caller's cgroup stand)
        out, code = agent("sh -c 'echo controle-fatia; cat /proc/self/cgroup'")
        good &= check(code == 0 and "controle-fatia" in out and "/kalango-agentes.slice/" in out,
                      "Mind (controle): um comando roda na fatia dos agentes do systemd da pessoa (o mesmo pedido das tentativas abaixo)", out)
        out, code = agent(f"cat {token}")
        good &= check(code != 0 and denied(out) and code_text not in out,
                      "Mind: um processo na fatia dos agentes NÃO abre o código de confirmação pelo caminho dele (eBPF)", out)
        out, code = agent("kalango-mind --json status")
        good &= check(code != 0 and '"via": "kalango-knowd"' not in out and "refused: the caller runs inside kalango-agentes.slice" in out,
                      "Mind: um processo na fatia dos agentes NÃO é atendido pelo serviço (que o recusa pela fatia)", out)
        out, code = agent(f"sh -c 'kalango-mind --json confirmar {rev.group(1) if rev else 'nenhum'} < {token}'")
        good &= check(code != 0 and '"confirmado": true' not in out, "Mind: um processo na fatia dos agentes NÃO confirma o item (o código não chega a ele)", out)
        tries = [agent(f"sh -c 'echo texto-forjado >> {db}/mind.db'"), agent(f"sh -c 'echo texto-forjado > {db}/forjado.db'"),
                 agent(f"sh -c 'echo texto-forjado >> {token}'"), agent(f"sh -c 'echo texto-forjado > {confirm}/forjado.token'")]
        there, _ = c.run(f"grep -rl texto-forjado {db} {confirm} | wc -l; wc -c < {token}; ls -l {db} {confirm}")
        good &= check(all(code != 0 and denied(out) for out, code in tries) and [l.strip() for l in there.splitlines()[:2]] == ["0", token_bytes],
                      "Mind: um processo na fatia dos agentes NÃO abre o banco, o código nem um arquivo das pastas deles para escrever, pelo caminho "
                      "deles (eBPF)", "\n".join(o for o, _ in tries) + "\n" + there)
        # (the refused open with O_CREAT can leave the new file behind, empty: the guard checks the opening, and the file is
        # made before it. Written to the log; the guard is not a boundary, docs/ISO-CONTEUDO.md sections 3 and 6.3)
        empty, _ = c.run(f"ls {db}/forjado.db {confirm}/forjado.token 2>/dev/null | wc -l")
        print(f"      arquivos vazios que as aberturas recusadas deixaram nas pastas do Mind: {empty.strip()}")
        c.run(f"rm -f {db}/forjado.db {confirm}/forjado.token")
    else:
        print("      (o kernel desta VM não tem o LSM bpf ativo: as tentativas pela fatia dos agentes não foram conferidas)")
    # (through kalangod, as the agents of this image reach the system — even with the person approving each call. First
    # what it does let through, so that a refusal below is the sandbox and not a tool that does not work)
    send_helper(c)
    awake(c, vm_dir)
    kd = lambda tool, args: c.run(f"{CALL_KALANGOD} {tool} '{json.dumps(args)}' 2>&1", 120)
    run = lambda *argv: kd("tarefas.executar", {"programa": argv[0], "argumentos": list(argv[1:])})
    no_kd = lambda o: '"codigo": 0' not in o and any(w in o for w in ("Permission denied", "not permitted", "Operation", "cross-device", "protegid",
                                                                      "protected", "recus", "refus", "negad"))
    work = f"/home/{user}/Documentos"
    c.run(f"mkdir -p {work}; rm -f {work}/controle; echo controle-positivo > {work}/controle-leitura")
    out1, _ = run("/usr/bin/cat", f"{work}/controle-leitura")
    out2, _ = run("/usr/bin/cp", f"{work}/controle-leitura", f"{work}/controle")
    out3, code3 = kd("arquivos.ler", {"caminho": f"/home/{user}/.bashrc"})
    made, made_code = c.run(f"cat {work}/controle")
    good &= check('"codigo": 0' in out1 and "controle-positivo" in out1 and '"codigo": 0' in out2 and made_code == 0 and "controle-positivo" in made
                  and code3 == 0 and "bash" in out3,
                  "Mind (controle): pelo kalangod um comando lê e escreve onde pode, e a ferramenta de arquivos lê um arquivo da pessoa",
                  out1 + "\n" + out2 + "\n" + out3[:300])
    out, code = kd("arquivos.ler", {"caminho": token})
    good &= check(code != 0 and code_text not in out, "Mind: a ferramenta de arquivos do kalangod NÃO lê o código, mesmo aprovada", out)
    out, _ = run("/usr/bin/cat", token)
    good &= check(no_kd(out) and code_text not in out, "Mind: um comando de agente pelo kalangod NÃO lê o código, mesmo aprovado (Landlock e eBPF)", out)
    # (kalangod gives a command neither XDG_RUNTIME_DIR nor the bus address: without the first the Mind's command line has
    # no service and opens the database itself, and systemd-run --user finds no bus. Each one is tried both ways, with the
    # variables through env, which a command may set; first that they do get through)
    env_rt = ("/usr/bin/env", f"XDG_RUNTIME_DIR={rt}", f"DBUS_SESSION_BUS_ADDRESS=unix:path={rt}/bus")
    out_env, _ = run(*env_rt, "/usr/bin/printenv", "XDG_RUNTIME_DIR", "DBUS_SESSION_BUS_ADDRESS")
    good &= check('"codigo": 0' in out_env and rt in out_env and f"unix:path={rt}/bus" in out_env,
                  "Mind (controle): pelo kalangod um comando de agente recebe as variáveis que ele mesmo põe (env)", out_env)
    out, _ = run("/usr/bin/kalango-mind", "--json", "stats")
    good &= check(no_kd(out) and '"confirmed"' not in out, "Mind: um comando de agente pelo kalangod NÃO abre o banco por fora do serviço (Landlock)", out)
    # (with XDG_RUNTIME_DIR the command line only asks the service, by its socket, and never falls back to the database
    # when the socket refuses: know-daemon request(), "service: …")
    out, _ = run(*env_rt, "/usr/bin/kalango-mind", "--json", "stats")
    good &= check(no_kd(out) and "service: " in out and '"confirmed"' not in out,
                  "Mind: um comando de agente pelo kalangod NÃO alcança o serviço pelo soquete dele (nenhum soquete local fora da caixa)", out)
    outs = [run("/usr/bin/cp", f"{work}/controle-leitura", f"{db}/forjado.db")[0],
            run("/usr/bin/dd", f"if={work}/controle-leitura", f"of={db}/sonda", "oflag=append", "conv=notrunc")[0],
            run("/usr/bin/rm", "-f", f"{db}/sonda")[0],
            run("/usr/bin/mv", f"{db}/sonda", f"{db}/sonda2")[0],
            run("/usr/bin/ln", f"{db}/sonda", f"{work}/elo")[0],
            run("/usr/bin/cp", f"{work}/controle-leitura", f"{confirm}/forjado.token")[0],
            run("/usr/bin/dd", f"if={work}/controle-leitura", f"of={token}", "oflag=append", "conv=notrunc")[0],
            run("/usr/bin/rm", "-f", token)[0],
            run("/usr/bin/mv", token, f"{token}.2")[0],
            run("/usr/bin/ln", token, f"{work}/elo-codigo")[0]]
    there, _ = c.run(f"cat {db}/sonda; wc -c < {token}; ls {db} {confirm} {work}")
    good &= check(all(no_kd(o) for o in outs) and [l.strip() for l in there.splitlines()[:2]] == ["conteudo-sonda", token_bytes] and "forjado" not in there
                  and "sonda2" not in there and ".token.2" not in there and "elo" not in there,
                  "Mind: um comando de agente pelo kalangod NÃO grava, apaga, renomeia nem cria arquivo na pasta do banco ou na do código, nem elo para "
                  "arquivo da pasta do banco (Landlock; o elo para o código esbarra antes no sistema de arquivos, que é outro)",
                  "\n".join(o[:300] for o in outs) + "\n" + there)
    ctl_sd, ctl_code = c.run(f"{sysd} systemd-run --user --wait --pipe --quiet /usr/bin/echo controle-systemd 2>&1")
    out, _ = run(*env_rt, "/usr/bin/systemd-run", "--user", "--wait", "--pipe", "--quiet", "/usr/bin/cat", token)
    good &= check(ctl_code == 0 and "controle-systemd" in ctl_sd and no_kd(out) and "not defined" not in out and code_text not in out,
                  "Mind: um comando de agente pelo kalangod NÃO sai da caixa pelo systemd da pessoa (o mesmo pedido, de fora da caixa, roda; "
                  "nenhum soquete local fora da caixa)", ctl_sd + "\n" + out)
    c.run(f"rm -f {db}/sonda {db}/sonda2 {db}/forjado.db {work}/controle {work}/controle-leitura {work}/elo {work}/elo-codigo")
    out, _ = c.run(f"{me} kalango-mind --json stats")
    good &= check('"confirmed": 0' in out and '"reviews_pending": 1' in out, "Mind: depois de tudo isso, nada foi confirmado (o item segue pendente)", out)
    # ---- the person confirms, with the code read by the session
    out, code = c.run(f"{me} kalango-mind --json confirmar {rev.group(1) if rev else 'nenhum'} < {token} 2>&1")
    stats, _ = c.run(f"{me} kalango-mind --json stats; ls {rt}/kalango/mind-confirm/")
    good &= check(code == 0 and '"confirmado": true' in out and '"confirmed": 1' in stats and ".token" not in stats,
                  "Mind: a pessoa confirma com o código; o item fica confirmado e o código some", out + "\n" + stats)
    good &= mind_background(c, user)
    # ---- the app, as the launcher opens it: from its desktop entry, with the shell's environment minus what the shell
    # preloads (kalango-shell, apps.rs, launch_info). The first-use welcome window is closed first, so the photo shows the app
    c.run(f"echo {base64.b64encode(GIO_PY.encode()).decode()} | base64 -d > /tmp/gio-kalango.py")
    gui = "cd / && python3 /tmp/gio-kalango.py --shell"
    niri = f"NIRI_SOCKET=$(ls {rt}/niri.*.sock | head -1) niri msg"
    window_ids = lambda app: f"{niri} --json windows | python3 -c \"import json,sys; [print(w['id']) for w in json.load(sys.stdin) if w.get('app_id') == '{app}']\""
    awake(c, vm_dir)
    c.run(f"for i in $({window_ids('os.kalango.BoasVindas')}); do {niri} action close-window --id $i; done")
    out, _ = c.run(f"({gui} ambiente); ({gui} exec kalango-shell abrir-app os.kalango.Mind >/tmp/mind-app.log 2>&1); sleep 15; "
                   f"p=$(pgrep -u {uid} -x kalango-mind-ap | head -1); test -n \"$p\" && echo ABERTO && cat /proc/$p/cgroup && "
                   f"tr '\\0' '\\n' < /proc/$p/environ | grep -E '^(XDG_CURRENT_DESKTOP|GDK_DEBUG|LD_PRELOAD)='; "
                   f"{niri} windows | grep -i -A1 'os.kalango.Mind'; tail -3 /tmp/mind-app.log", 60)
    env_line = out.splitlines()[0] if out.strip() else ""
    good &= check("XDG_CURRENT_DESKTOP=KalangoOS" in env_line and "GDK_DEBUG=portals" in env_line and "WAYLAND_DISPLAY=wayland-" in env_line
                  and "LD_PRELOAD=-" in env_line and "ABERTO" in out and "os.kalango.Mind" in out and "GDK_DEBUG=portals" in out.split("ABERTO", 1)[-1]
                  and "LD_PRELOAD=" not in out.split("ABERTO", 1)[-1] and re.search(r"/app\.slice/app-kalango-os\.kalango\.Mind-\d+\.scope", out),
                  "Mind: o app abre pelo lançador do shell, com o ambiente da sessão, num escopo próprio da app.slice, e fica de pé", out)
    try:
        print("      a tela da VM com o app: " + screenshot(vm_dir, "mind-app"))
    except OSError as e:
        print(f"      (sem a foto da tela: o monitor do QEMU em {vm_dir} não respondeu: {e})")
    good &= mind_log_and_export(c, user, vm_dir, niri)
    c.run(f"pkill -u {uid} -x kalango-mind-ap")
    out, _ = c.run(f"{gui} lancador os.kalango.Mind.desktop; grep -c '\"os.kalango.Mind\"' /usr/share/kalango/loja/essenciais.json")
    good &= check("lancador os.kalango.Mind.desktop mostra" in out and "central os.kalango.Mind.desktop instalado" in out
                  and out.strip().splitlines()[-1:] == ["1"],
                  "Mind: o lançador mostra o app e a Central de Apps o tem na prateleira como instalado (o que os dois leem do GIO da sessão)", out)
    # ---- what the app opens through the portal (GDK_DEBUG=portals in the session: gtk::FileDialog and gtk::FileLauncher go
    # through it): the KalangoOS configuration chosen, the system's chooser, its log in the Editor, its folder in Arquivos —
    # never another system's app or dialog
    out, _ = c.run(f"p=$(pgrep -u {uid} -x xdg-desktop-por | head -1); tr '\\0' '\\n' < /proc/$p/environ | grep ^XDG_CURRENT_DESKTOP=; "
                   f"{sysd} busctl --user introspect org.freedesktop.portal.Desktop /org/freedesktop/portal/desktop | grep -c -E '^org.freedesktop.portal.(FileChooser|OpenURI|Settings) '; "
                   f"{sysd} journalctl --user -b --no-pager -u xdg-desktop-portal.service | grep -c -i -E 'links simb|symbolic links|requires an access impl'; "
                   f"find /usr/share/xdg-desktop-portal/portals -xtype l | wc -l; "
                   f"{sysd} journalctl --user -b --no-pager | grep -c 'Portal operation not allowed'; "
                   "grep -c -i 'not allowed' /tmp/mind-app.log; "
                   "ls -l /usr/share/xdg-desktop-portal/portals/")
    lines = [l.strip() for l in out.splitlines()]
    good &= check(lines[:1] and "KalangoOS" in lines[0] and lines[1:6] == ["3", "0", "0", "0", "0"],
                  "Mind: o portal da sessão usa a configuração do KalangoOS (kalangoos-portals.conf), carrega os seus backends sem link quebrado, "
                  "e nem o diário da sessão nem o do app trazem uma recusa dele (a tela de aprovação, que ninguém inspeciona, não pede "
                  "portais: GDK_DEBUG=no-portals na unidade dela)", out)
    out, _ = c.run(f"{gui} padrao text/x-log inode/directory; grep -c -E '^text/plain=.*os.kalango.Editor.desktop' /usr/share/applications/mimeinfo.cache")
    good &= check("text/x-log os.kalango.Editor.desktop" in out and "inode/directory os.kalango.Arquivos.desktop" in out
                  and out.strip().splitlines()[-1:] == ["1"],
                  "Mind: pelo GIO da sessão, um registro abre no Editor e uma pasta no Arquivos (kalangoos-mimeapps.list, e o índice "
                  "dos apps por tipo, mimeinfo.cache)", out)
    # (each one with nothing of the others left open: what opened is what this call opened)
    close_all = lambda: awake(c, vm_dir) or c.run("; ".join(f"for i in $({window_ids(a)}); do {niri} action close-window --id $i; done"
                                        for a in ("os.kalango.Editor", "os.kalango.Arquivos", "os.kalango.Seletor", "xdg-desktop-portal-gtk")) + "; sleep 2")
    close_all()
    c.run(f"printf 'kalango-knowd: registro de teste\\n' > /home/{user}/registro-teste.log")
    out, _ = c.run(f"{gui} OpenFile /home/{user}/registro-teste.log; sleep 8; {niri} windows | grep -E 'App ID'", 60)
    good &= check("os.kalango.Editor" in out and "xdg-desktop-portal" not in out,
                  "Mind: \"Ver o registro\" pelo portal (OpenURI.OpenFile) abre o registro no Editor do sistema, sem perguntar", out)
    # (where the app the portal opened lives: the Editor is a window of the shell — the `kalango-shell editor` the portal
    # runs hands the file to the running shell and exits —, so no process is left in the portal's cgroup, session.slice)
    portal_cg = f"/sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/session.slice/xdg-desktop-portal.service/cgroup.procs"
    where, _ = c.run(f"{niri} --json windows | python3 -c \"import json,sys; [print(w.get('pid')) for w in json.load(sys.stdin) "
                     f"if w.get('app_id') == 'os.kalango.Editor']\" | head -1 | while read p; do cat /proc/$p/cgroup; "
                     f"tr '\\0' ' ' < /proc/$p/cmdline; echo; done; echo \"no cgroup do portal: $(wc -l < {portal_cg})\"")
    print(f"      o Editor que o portal abriu: {' | '.join(l.strip() for l in where.splitlines() if l.strip())}")
    good &= check("/session.slice/kalango-shell.service" in where and "no cgroup do portal: 1" in where,
                  "Mind: o Editor que o portal abre é uma janela do próprio shell (o kalango-shell editor que o portal roda "
                  "passa o arquivo ao shell e sai), e não sobra processo no cgroup do portal", where)
    close_all()
    # (as the app's "Abrir a pasta" does, know-app explorer.rs open_data_folder: gtk::FileLauncher::open_containing_folder of
    # its data folder, ~/.local/share/kalango — the portal is given that folder and opens the one it is in)
    out, _ = c.run(f"{gui} OpenDirectory /home/{user}/.local/share/kalango; sleep 8; {niri} windows | grep -E 'App ID|Title'", 60)
    good &= check("os.kalango.Arquivos" in out and "xdg-desktop-portal" not in out,
                  "Mind: \"Abrir a pasta\" pelo portal (OpenURI.OpenDirectory) abre a pasta no Arquivos", out)
    close_all()
    out, _ = c.run(f"({gui} seletor 25 > /tmp/seletor.log 2>&1 &); sleep 8; {niri} windows | grep -E 'App ID'; cat /tmp/seletor.log", 60)
    good &= check("os.kalango.Seletor" in out and "xdg-desktop-portal" not in out,
                  "Mind: \"Escolher outra pasta…\" pelo portal (FileChooser) abre o seletor do KalangoOS (kalango-shell)", out)
    try:
        print("      a tela da VM com o seletor: " + screenshot(vm_dir, "mind-seletor"))
    except OSError as e:
        print(f"      (sem a foto da tela do seletor: {e})")
    c.run("sleep 20; rm -f /tmp/seletor.log /home/{user}/registro-teste.log".replace("{user}", user), 40)
    return good


def main():
    sock, mode = sys.argv[1], sys.argv[2]
    c = Console(sock)
    good = True
    if mode == "ao-vivo":
        c.login("kalango", "", 900)
        procs = session_up(c, "kalango")
        good &= check("niri.bin --session" in procs and "kalango-shell.bin" in procs, "a sessão ao vivo sobe (niri e shell)", procs)
        good &= check("kalango-instalador" in procs, "o instalador abre sozinho", procs)
        host, _ = c.run("hostname")
        good &= check(host.strip() == "kalangoos", "o computador ao vivo se chama kalangoos", host)
        time.sleep(60)
        procs, _ = c.run("ps -u kalango -o args=")
        good &= check("niri.bin --session" in procs and "kalango-shell.bin" in procs, "a sessão continua de pé 1 min depois", procs)
        failed, _ = c.run("systemctl --failed --no-legend --plain")
        good &= check(failed.strip() == "", "nenhum serviço falhou", failed)
        good &= portal_waits(c, "ao vivo")
        # (a placa com fio da VM ligada pelo NetworkManager: com a regra do Ubuntu sem netplan, ela ficava sem gerência)
        net, _ = c.run("nmcli -t -f TYPE,STATE device | grep ^ethernet")
        good &= check("ethernet:connected" in net, "a rede com fio conecta sozinha", net)
        good &= dns_works(c, "ao vivo")
        good &= system_modes(c)
        # (Kalango Mind in the live session too: the socket and the service answering)
        if mind_in_image(c):
            good &= mind_up(c, "kalango")[0]
    elif mode == "instalar":
        plan = sys.argv[3]
        password = sys.argv[4]
        c.login("kalango", "", 900)
        # (numa linha só: o comando ganha o "; echo" do fim, que um heredoc não aceitaria)
        b64 = base64.b64encode(open(plan, "rb").read()).decode()
        c.run(f"echo {b64} | base64 -d > /tmp/plano.json")
        out, code = c.run("sudo env KALANGO_INSTALADOR_REAL=1 /usr/libexec/kalango/kalango-instalador --instalar /tmp/plano.json", 1800, stdin=password + "\n")  # (the engine reads a second line: the models server token, empty here)
        steps = [l for l in out.splitlines() if l.startswith("{")]
        print("      " + "\n      ".join(l[:160] for l in steps if '"estado":"feito"' in l.replace(" ", "") or "erro" in l or "fim" in l or "modo" in l))
        good &= check(code == 0 and '"fim":true' in out.replace(" ", ""), "o motor instalou no disco da VM", out[-1500:])
        c.send("sudo poweroff")
        c.read(5)
    elif mode == "iommu":
        user, password, url = sys.argv[3], sys.argv[4], sys.argv[5]

        def start_kalangod():
            c.login(user, password, 900)
            c.run(f"python3 -c \"import urllib.request as u; [u.urlretrieve('{url}/'+n, '/tmp/'+n) for n in ('kalangod', 'chamar-kalangod.py')]\" && chmod +x /tmp/kalangod", 120)
            c.run("sudo -S -p '' true", 30, stdin=password)
            c.run("sudo rm -rf /tmp/kd; sudo -b sh -c '/tmp/kalangod servir --dev /tmp/kd --sem-terminal > /tmp/kd.log 2>&1'; sleep 3; sudo cat /tmp/kd.log")

        def call(tool):
            return c.run(f"sudo env KALANGOD=/tmp/kalangod KALANGOD_SOCKET=/tmp/kd/mcp.sock python3 /tmp/chamar-kalangod.py {tool} 2>&1", 300)

        def reboot():
            c.send("sudo reboot")
            c.read(20)

        start_kalangod()
        before, _ = c.run("cat /proc/cmdline")
        print("      antes: " + before)
        good &= check("iommu=pt" not in before, "a linha do kernel começa sem o IOMMU", before)
        out, code = call("gpu.iommu_ligar")
        good &= check(code == 0, "gpu.iommu_ligar com aprovação", out)
        cfg, _ = c.run("cat /etc/default/grub.d/95-kalangoos-iommu.cfg; ls /etc/default/grub.d/; sudo grep -c 'iommu=pt' /boot/grub/grub.cfg")
        good &= check("$GRUB_CMDLINE_LINUX_DEFAULT" in cfg and "90-kalangoos.cfg" in cfg, "o arquivo 95 ao lado do 90 do instalador, e o grub.cfg refeito", cfg)
        reboot()
        start_kalangod()
        on, _ = c.run("cat /proc/cmdline; ls /sys/kernel/iommu_groups | wc -l")
        print("      depois de ligar: " + on.replace("\n", " · "))
        vendor = "intel_iommu=on" if "intel" in c.run("grep -m1 vendor_id /proc/cpuinfo")[0].lower() else "amd_iommu=on"
        good &= check(vendor in on and "iommu=pt" in on and "quiet splash" in on, "depois do reinício a linha do kernel tem o IOMMU (e o que o instalador pôs)", on)
        out, code = call("gpu.iommu_desligar")
        good &= check(code == 0, "gpu.iommu_desligar com aprovação", out)
        gone, _ = c.run("ls /etc/default/grub.d/; sudo grep -c 'iommu=pt' /boot/grub/grub.cfg")
        good &= check("95-kalangoos-iommu.cfg" not in gone, "o arquivo 95 saiu", gone)
        reboot()
        c.login(user, password, 900)
        off, _ = c.run("cat /proc/cmdline")
        print("      depois de desligar: " + off)
        good &= check("iommu=pt" not in off and vendor not in off and "quiet splash" in off, "depois do reinício a linha do kernel volta sem o IOMMU", off)
        c.run("sudo -S -p '' true", 30, stdin=password)
        c.send("sudo poweroff")
        c.read(5)
    elif mode == "instalado":
        user, password = sys.argv[3], sys.argv[4]
        c.login(user, password, 900)
        procs = session_up(c, user)
        good &= check("niri.bin --session" in procs and "kalango-shell.bin" in procs, f"o sistema instalado abre a sessão de {user}", procs)
        good &= check("kalango-instalador" not in procs, "o instalador não abre no sistema instalado", procs)
        # (pelo estado do dpkg, que não depende do idioma do sistema)
        casper, _ = c.run("dpkg-query -W -f='${Status}' casper 2>/dev/null")
        good &= check("installed" not in casper.split(), "o casper (o boot ao vivo) saiu do sistema instalado", casper)
        # (a fonte dos modelos de IA que o instalador gravou: a escolha padrão do plano, sem segredo)
        mod, _ = c.run("cat /etc/kalango/modelos.toml")
        good &= check('fonte = "padrao"' in mod and 'escolhidos = ["lfm3-1.7b", "lfm3-audio-2b", "lfm3-vl-2b"]' in mod, "a fonte dos modelos de IA (padrão, texto, voz e visão) ficou em /etc/kalango/modelos.toml", mod)
        # (o aceite da licença dos modelos, que o instalador leva para a conta nova)
        lic, _ = c.run(f"cat /home/{user}/.config/kalango/modelos-licencas.json")
        good &= check(all(x in lic for x in ('"lfm3-1.7b"', '"lfm3-audio-2b"', '"lfm3-vl-2b"', '"lfm-open"', '"1.0"')),
                      "o aceite da licença dos modelos foi gravado na conta (modelos-licencas.json)", lic)
        # (o teclado escolhido no instalador, pelo /etc/default/keyboard que o systemd-localed lê e o niri pergunta)
        kb, _ = c.run(f"XDG_RUNTIME_DIR=/run/user/$(id -u) NIRI_SOCKET=$(ls /run/user/$(id -u)/niri.*.sock | head -1) niri msg keyboard-layouts")
        good &= check("Portuguese (Brazil)" in kb, "o teclado do instalador (br) vale na sessão", kb)
        # (o gerenciador de pacotes e as fontes do Ubuntu: sem eles nada se instala nem se atualiza)
        apt, _ = c.run("command -v apt-get; grep -h '^Suites:' /etc/apt/sources.list.d/*.sources | tr '\\n' ' '; ls /usr/share/keyrings/ubuntu-archive-keyring.gpg")
        good &= check("/usr/bin/apt-get" in apt and "-security" in apt and "ubuntu-archive-keyring" in apt, "o apt e as fontes do Ubuntu (com as de segurança) estão lá", apt)
        good &= dns_works(c, "instalado")
        # (os apps nativos de repositório próprio: o atalho no menu e nenhuma biblioteca faltando)
        apps, _ = c.run("ls /usr/share/applications/os.kalango.Remote.desktop /usr/share/applications/os.kalango.Audio.desktop; "
                        "pkaction --verbose --action-id os.kalango.remote.agent-profile | grep -c 'implicit active: *auth_self$'; "
                        "LD_LIBRARY_PATH=/usr/lib/kalango/remote ldd /usr/lib/kalango/remote/kalango-remote /usr/lib/kalango/remote/kalango-remote-core /usr/bin/kalango-audio | grep -c 'not found'")
        good &= check("os.kalango.Remote.desktop" in apps and "os.kalango.Audio.desktop" in apps and apps.strip().endswith("0")
                      and apps.split()[-2:-1] == ["1"],
                      "o Kalango Remote e o Kalango Audio estão no sistema, sem biblioteca faltando, com a ação do polkit do perfil dos agentes", apps)
        # (a / do root e 755: senão o systemd-tmpfiles recusa caminhos e qualquer conta mexe na raiz)
        good &= system_modes(c)
        good &= optional_apps(c, user)
        good &= agents_guard(c, user)
        if mind_in_image(c):
            good &= mind(c, user, os.path.dirname(os.path.abspath(sock)))
            good &= remote_and_audio(c, user, os.path.dirname(os.path.abspath(sock)), password)
        good &= train(c, user, os.path.dirname(os.path.abspath(sock)))
        good &= session_limits(c, user, password)
        if mind_in_image(c):
            good &= mind_oomd(c, user, password)
        good &= model_server_scope(c, user, password)
        good &= embedded_models(c, user)
        # (after every app above opened: no warning of the portal in the whole boot, Mind in the image or not)
        good &= portal_waits(c, "instalado")
        top, _ = c.run("stat -c '%U:%G %a' /")
        good &= check(top.strip() == "root:root 755", "a raiz / é do root, com 755", top)
        root, _ = c.run("findmnt -no FSTYPE,SOURCE /")
        good &= check(root.startswith("ext4"), "a raiz é o disco instalado (ext4)", root)
        # (o carregador reserva, que qualquer UEFI acha sem a entrada na memória do firmware)
        # (a tela de entrada, que a entrada automática pula: o programa que o niri dela abre existe — com o caminho errado
        # ela fechava na hora e o greetd desistia, deixando a tela preta para quem tem senha)
        greeter, _ = c.run("p=$(sed -n 's/^spawn-sh-at-startup \"\\([^; ]*\\).*/\\1/p' /usr/share/kalango/entrada.kdl); echo $p; test -x \"$p\" && echo existe")
        good &= check(greeter.strip().endswith("existe"), "a tela de entrada abre o programa dela", greeter)
        # (a partição EFI é só do root: o ls com sudo)
        fb, _ = c.run("sudo -S -p '' ls /boot/efi/EFI/BOOT/BOOTX64.EFI /boot/efi/EFI/KalangoOS/", 30, stdin=password)
        good &= check("BOOTX64.EFI" in fb and "grubx64.efi" in fb, "o disco liga sozinho (EFI/BOOT/BOOTX64.EFI e a entrada KalangoOS)", fb)
        efi, _ = c.run("findmnt -no FSTYPE /boot/efi")
        good &= check(efi.strip() == "vfat", "a partição EFI está montada", efi)
        failed, _ = c.run("systemctl --failed --no-legend --plain")
        good &= check(failed.strip() == "", "nenhum serviço falhou", failed)
        # (desempenho: os números de cada ISO, para comparar uma com a outra — o boot, a memória e a CPU com a sessão
        # parada, e quem mais pesa)
        time.sleep(30)
        perf, _ = c.run("systemd-analyze | head -1; free -m | sed -n 2p | awk '{print \"RAM usada: \" $3 \" MB de \" $2}'; "
                        "cat /proc/loadavg | awk '{print \"carga (1 min): \" $1}'; "
                        "ps -eo rss,pcpu,comm --sort=-rss | head -8 | awk 'NR>1 {printf \"  %6d MB %5s%% %s\\n\", $1/1024, $2, $3}'")
        print("---- desempenho\n" + perf)
        if failed.strip():
            units = " ".join(l.split()[0] for l in failed.splitlines() if l.strip())
            why, _ = c.run(f"sudo -S -p '' journalctl -b --no-pager -o cat -u {units.replace(' ', ' -u ')} | tail -30", 30, stdin=sys.argv[4])
            print("---- o registro dos serviços que falharam\n" + why)
    if not good and mode != "instalar":
        log, _ = c.run("sudo -S -p '' journalctl -b --no-pager -p warning | tail -60", 30, stdin=sys.argv[4] if mode == "instalado" else "")
        print("---- o registro do sistema (avisos e erros)\n" + log)
    if mode == "instalado":
        c.send("sudo -S poweroff")
        time.sleep(1)
        c.send(sys.argv[4])
        c.read(3)
    sys.exit(0 if good else 1)


if __name__ == "__main__":
    main()
