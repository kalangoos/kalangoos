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

    def read(self, seconds):
        end, out = time.time() + seconds, b""
        while time.time() < end:
            try:
                out += self.s.recv(1 << 16)
            except socket.timeout:
                pass
            except (ConnectionResetError, BrokenPipeError):
                # (a VM desligou e fechou o console: o que veio até ali vale)
                break
        return ESC.sub("", out.decode(errors="replace"))

    def until(self, pattern, seconds):
        end, out = time.time() + seconds, ""
        while time.time() < end:
            out += self.read(2)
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
        self.send(f"{cmd}; echo {tag} $?")
        if stdin is not None:
            time.sleep(1)
            self.send(stdin)
        out = self.until(rf"{tag} \d+", seconds)
        body, code = out.rsplit(tag, 1)
        return body.strip(), int(code.split()[0])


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
    return ok


def session_up(c, user, seconds=240):
    """Espera o niri, o shell (e, ao vivo, o instalador) da conta de pé."""
    wanted = ["niri.bin --session", "kalango-shell.bin"]
    end = time.time() + seconds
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
    uid, _ = c.run(f"id -u {user}")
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
    uid, _ = c.run(f"id -u {user}")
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
    uid, _ = c.run(f"id -u {user}")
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
    uid = c.run(f"id -u {user}")[0].strip()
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
    uid = c.run(f"id -u {user}")[0].strip()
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
    # (what does not reach the kernel in this image, said in the log: the I/O weight, the oomd line and the idle I/O class)
    ctl, _ = c.run(f"cat /sys/fs/cgroup/user.slice/user-{uid}.slice/user@{uid}.service/cgroup.controllers; "
                   "systemctl is-enabled systemd-oomd.service 2>&1 | head -1; cat /sys/block/[sv]da/queue/scheduler 2>/dev/null | head -1")
    ctl = [l.strip() for l in ctl.splitlines()] + ["?", "?", "?"]
    print(f"      não valem nesta imagem: IOWeight (o gerenciador da pessoa recebe só: {ctl[0]}); ManagedOOMMemoryPressure (systemd-oomd: {ctl[1]}); "
          f"IOSchedulingClass=idle (escalonador do disco: {ctl[2]})")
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
    # ---- the app, as the launcher opens it: from its desktop entry, with the shell's environment minus what the shell
    # preloads (kalango-shell, apps.rs, launch_info). The first-use welcome window is closed first, so the photo shows the app
    c.run(f"echo {base64.b64encode(GIO_PY.encode()).decode()} | base64 -d > /tmp/gio-kalango.py")
    gui = "cd / && python3 /tmp/gio-kalango.py --shell"
    niri = f"NIRI_SOCKET=$(ls {rt}/niri.*.sock | head -1) niri msg"
    window_ids = lambda app: f"{niri} --json windows | python3 -c \"import json,sys; [print(w['id']) for w in json.load(sys.stdin) if w.get('app_id') == '{app}']\""
    awake(c, vm_dir)
    c.run(f"for i in $({window_ids('os.kalango.BoasVindas')}); do {niri} action close-window --id $i; done")
    out, _ = c.run(f"({gui} ambiente); ({gui} abrir /usr/share/applications/os.kalango.Mind.desktop >/tmp/mind-app.log 2>&1); sleep 15; "
                   f"pgrep -u {uid} -x kalango-mind-ap >/dev/null && echo ABERTO; {niri} windows | grep -i -A1 'os.kalango.Mind'; tail -3 /tmp/mind-app.log", 60)
    env_line = out.splitlines()[0] if out.strip() else ""
    good &= check("XDG_CURRENT_DESKTOP=KalangoOS" in env_line and "GDK_DEBUG=portals" in env_line and "WAYLAND_DISPLAY=wayland-" in env_line
                  and "LD_PRELOAD=-" in env_line and "ABERTO" in out and "os.kalango.Mind" in out,
                  "Mind: o app abre pelo atalho como o lançador o abre (o ambiente do shell), na sessão da pessoa, e fica de pé", out)
    try:
        print("      a tela da VM com o app: " + screenshot(vm_dir, "mind-app"))
    except OSError as e:
        print(f"      (sem a foto da tela: o monitor do QEMU em {vm_dir} não respondeu: {e})")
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
                   f"{sysd} journalctl --user -b --no-pager | grep 'Portal operation not allowed' | grep -v -c 'kalango-aprovacao'; "
                   "grep -c -i 'not allowed' /tmp/mind-app.log; "
                   "ls -l /usr/share/xdg-desktop-portal/portals/")
    lines = [l.strip() for l in out.splitlines()]
    good &= check(lines[:1] and "KalangoOS" in lines[0] and lines[1:6] == ["3", "0", "0", "0", "0"],
                  "Mind: o portal da sessão usa a configuração do KalangoOS (kalangoos-portals.conf), carrega os seus backends sem link quebrado, "
                  "e nem o diário da sessão nem o do app trazem uma recusa dele (fora a da tela de aprovação)", out)
    # (the approval screen's GTK asks the portal for its settings and an inhibit monitor, with or without GDK_DEBUG, and the
    # portal refuses it: it cannot identify a process that nobody may inspect, PR_SET_DUMPABLE=0. Before the portal worked
    # in the image these failed too — there was no such interface — so the screen keeps GTK's own settings, as it did)
    refused, _ = c.run(f"{sysd} journalctl --user -b --no-pager | grep 'Portal operation not allowed' | grep -c 'kalango-aprovacao'")
    print(f"      pedidos da tela de aprovação que o portal recusa (ninguém a inspeciona, PR_SET_DUMPABLE=0): {refused.strip()}")
    # (said in the log: the first Settings request, made while the shell starts, comes before the shell offers its backend)
    early, _ = c.run(f"{sysd} journalctl --user -b --no-pager -u xdg-desktop-portal.service | grep -c 'Failed to ReadAll() from Settings'")
    print(f"      pedidos de Settings ao portal antes de o shell oferecer o backend dele: {early.strip()}")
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
        good &= embedded_models(c, user)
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
