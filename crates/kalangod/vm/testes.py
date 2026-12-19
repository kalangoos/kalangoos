"""Testes do kalangod como root dentro da VM (eBPF LSM ligado, cgroups, usuários, firewall, pontos, btrfs)."""
import json, os, socket, subprocess, sys, threading, time

K = os.environ["KALANGOD"]
SOCK = "/run/kalango/mcp.sock"
falhas = []

def check(nome, ok, detalhe=""):
    print(("  ok   " if ok else "  FALHOU ") + nome + ("" if ok else f"\n         {str(detalhe)[:1500]}"), flush=True)
    if not ok:
        falhas.append(nome)

class Cliente:
    def __init__(self, sock=SOCK):
        self.s = socket.socket(socket.AF_UNIX); self.s.connect(sock); self.f = self.s.makefile("rw"); self.n = 0; self.sock = sock
    def rpc(self, m, p=None):
        self.n += 1
        self.f.write(json.dumps({"jsonrpc": "2.0", "id": self.n, "method": m, "params": p or {}}) + "\n"); self.f.flush()
        return json.loads(self.f.readline())
    def call(self, nome, args=None, aprovar=False):
        t = None
        if aprovar:
            t = threading.Thread(target=aprova, args=(self.sock,)); t.start()
        r = self.rpc("tools/call", {"name": nome, "arguments": args or {}})["result"]
        if t: t.join()
        return r

def aprova(sock):
    for _ in range(400):
        c = Cliente(sock); p = c.rpc("kalango/pendentes")["result"]
        if p:
            subprocess.run([K, "aprovar", str(p[0]["id"])], env={**os.environ, "KALANGOD_SOCKET": sock}, capture_output=True); return
        time.sleep(0.05)

def como_usuario(uid):
    """Os próximos sockets são abertos por um processo filho com esse uid (o agente)."""
    pass

def v(r): return r.get("structuredContent") or {}

def linha_do_tempo(c):
    # pela ferramenta: a pasta de estado é 0700 e cada usuário só vê os próprios registros
    return v(c.call("linha_do_tempo.listar", {"limite": 500}))["registros"]

def parte_agente():
    """Roda como uid 1000: o agente de uma pessoa."""
    c = Cliente()
    ks = v(c.call("kernel.seguranca"))
    check("eBPF LSM ativo no kernel", ks.get("bpf_lsm_ativo") is True, ks)
    check("guarda eBPF carregada pelo kalangod", ks.get("guarda_ebpf_ativa") is True, ks.get("guarda_ebpf"))
    # tarefa como a pessoa, em cgroup próprio dentro de kalango-agentes.slice
    r = v(c.call("tarefas.executar", {"programa": "sh", "argumentos": ["-c", "id -u; cat /proc/self/cgroup"]}))
    check("tarefa roda com o uid de quem pediu", r.get("saida", "").startswith("1000\n"), r)
    check("tarefa roda no cgroup dos agentes (cgroupfs)", "/kalango.slice/kalango-agentes.slice/kalango-tarefa-" in r.get("saida", "") and r.get("modo") == "cgroupfs", r)
    # um processo dentro do cgroup dos agentes é reconhecido como agente pelo kalangod (regra por cgroup)
    r = v(c.call("tarefas.executar", {"programa": K, "argumentos": ["quem"]}))
    check("tarefa é identificada pelo cgroup como agente nativo", '"regra": "agentes-nativos"' in r.get("saida", ""), r)
    # regra do kernel: ~/.ssh fica fora do alcance mesmo estando dentro da casa (onde o Landlock deixaria)
    r = v(c.call("tarefas.executar", {"programa": "ls", "argumentos": ["/home/home/.ssh"]}))
    check("kernel bloqueia agente em ~/.ssh", r.get("codigo") != 0 and "Operation not permitted" in r.get("erros", ""), r)
    r = v(c.call("tarefas.executar", {"programa": "cat", "argumentos": ["/home/home/.local/share/kalango/cofre.json"]}))
    check("kernel bloqueia agente no cofre de segredos", r.get("codigo") != 0 and "Operation not permitted" in r.get("erros", ""), r)
    r = v(c.call("tarefas.executar", {"programa": "sh", "argumentos": ["-c", "echo x > /home/home/kalango-vm-teste.txt && cat /home/home/kalango-vm-teste.txt"]}))
    check("agente escreve na própria casa", r.get("saida") == "x\n", r)
    # limites
    r = v(c.call("tarefas.executar", {"programa": "python3", "argumentos": ["-c", "x=bytearray(800*1024*1024)"], "memoria_mb": 128}))
    check("tarefa morre ao passar do limite de memória", r.get("estourou_memoria") is True and r.get("sinal") == 9, r)
    r = v(c.call("tarefas.executar", {"programa": "sleep", "argumentos": ["20"], "tempo_s": 1}))
    check("tarefa encerrada ao passar do tempo", r.get("estourou_tempo") is True and r.get("tempo_ms", 99999) < 4000, r)
    r = v(c.call("tarefas.executar", {"programa": "python3", "argumentos": ["-c", "import os,time\nn=0\nfor i in range(40):\n  try:\n    if os.fork()==0:\n      time.sleep(2); os._exit(0)\n    n+=1\n  except OSError: pass\nprint(n)"], "processos": 8}))
    check("limite de processos", r.get("saida", "99").strip().isdigit() and int(r["saida"]) < 8, r)
    left = os.listdir("/sys/fs/cgroup/kalango.slice/kalango-agentes.slice")
    check("cgroups das tarefas removidos ao fim", not [d for d in left if d.startswith("kalango-tarefa-")], left)
    # operações de arquivo (auxiliar com uid 1000 + Landlock + seccomp, lançado por um kalangod root)
    r = c.call("arquivos.escrever", {"caminho": "~/kalango-vm-arq.txt", "conteudo": "ok"})
    st = os.stat("/home/home/kalango-vm-arq.txt") if os.path.exists("/home/home/kalango-vm-arq.txt") else None
    check("arquivos.escrever cria com o dono certo (auxiliar com seccomp)", not r["isError"] and st and st.st_uid == 1000, r)
    # nível total: root, sem Landlock, mas ainda agente → /etc/shadow bloqueado pelo kernel
    r = v(c.call("sistema.executar", {"programa": "sh", "argumentos": ["-c", "id -u; head -c 4 /etc/shadow"]}, aprovar=True))
    check("nível total roda como root", r.get("saida", "").startswith("0\n"), r)
    check("kernel bloqueia até root-agente em /etc/shadow", "Operation not permitted" in r.get("erros", ""), r)
    time.sleep(2)
    tl = linha_do_tempo(c)
    bloq = [e for e in tl if e["tool"] == "auditoria.bloqueio"]
    check("bloqueio de ~/.ssh na linha do tempo da pessoa", any(e["args"]["nome"] == ".ssh" for e in bloq), bloq[-5:])
    check("a pessoa não lê a pasta de estado direto", not os.access("/var/lib/kalango/linha-do-tempo.jsonl", os.R_OK))
    check("auditoria de execução", any(e["tool"] == "auditoria.execucao" and "python3" in e["args"]["nome"] for e in tl), [e for e in tl if e["tool"] == "auditoria.execucao"][-3:])
    check("auditoria de escrita", any(e["tool"] == "auditoria.escrita" and e["args"]["nome"] == "kalango-vm-teste.txt" for e in tl))
    return c

def parte_pastas():
    """Como uid 1000: o que a pessoa deixou no caminho (pasta, link, FIFO, outro nome de um arquivo) não leva o kalangod a gravar, criar ou dar nada como root."""
    import http.server, shutil, struct
    casa, estado = "/home/home", "/home/home/.local/state/kalango"
    def troca_por_link(nome, alvo):
        os.makedirs(estado, exist_ok=True)
        if os.path.lexists(f"{estado}/{nome}"): shutil.rmtree(f"{estado}/{nome}")
        os.symlink(alvo, f"{estado}/{nome}")
    c = Cliente(); c.s.settimeout(90)
    # (o que uma versão antiga, ou um desligamento no meio, deixou: do root, em pastas dela; o dentro.sh os criou)
    sobras = [(p, os.lstat(p)) for p in (f"{estado}/{n}/123-1" for n in ("importar", "vm-copias"))]
    # o navegador dos agentes: as pastas com os nomes que ele usava já existem, com um link no lugar do registro de erros
    pid = struct.unpack("3i", c.s.getsockopt(socket.SOL_SOCKET, socket.SO_PEERCRED, 12))[0]
    for n in range(1, 6):
        os.makedirs(f"/tmp/kalango-navegador-vivo-{pid}-{n}"); os.symlink("/etc/vm-prova-navegador", f"/tmp/kalango-navegador-vivo-{pid}-{n}/moli.err")
    r = c.rpc("kalango/navegador", {"acao": "html", "conteudo": "<h1>ola</h1>"}); (r.get("result") or {}).pop("foto", None)
    check("o navegador não grava como root por uma pasta da pessoa em /tmp", not os.path.exists("/etc/vm-prova-navegador"), r)
    if os.environ.get("VM_MOLI"):
        check("o navegador abre a página", bool(r.get("result")), r)
        ds = [d for d in os.listdir("/tmp") if d.startswith("kalango-navegador-vivo-") and not d.startswith(f"kalango-navegador-vivo-{pid}-")] or [f"kalango-navegador-vivo-{pid}-1"]
        st = os.stat(f"/tmp/{ds[0]}")
        check("a pasta do navegador é da pessoa, 0700, com um nome imprevisível", len(ds) == 1 and st.st_uid == 1000 and st.st_mode & 0o777 == 0o700 and not ds[0].startswith(f"kalango-navegador-vivo-{pid}-"), ds)
        c.rpc("kalango/navegador", {"acao": "fechar"})
        check("a pasta do navegador some ao fechar", not os.path.exists(f"/tmp/{ds[0]}"), ds)
        # o navegador dos agentes (web.ler), numa página desta máquina
        class Pagina(http.server.BaseHTTPRequestHandler):
            def do_GET(self):
                self.send_response(200); self.send_header("Content-Type", "text/html"); self.end_headers(); self.wfile.write(b"<h1>pagina de prova</h1>")
            def log_message(self, *a): pass
        s = http.server.HTTPServer(("127.0.0.1", 0), Pagina); threading.Thread(target=s.serve_forever, daemon=True).start()
        for n in range(1, 6): os.makedirs(f"/tmp/kalango-navegador-{pid}-{n}", exist_ok=True)
        r = c.call("web.ler", {"url": f"http://127.0.0.1:{s.server_port}/"}); s.shutdown()
        check("o navegador dos agentes lê a página", not r["isError"] and "pagina de prova" in str(r), r)
        sobrou = [d for d in os.listdir("/tmp") if d.startswith("kalango-navegador-") and not d.startswith(("kalango-navegador-vivo-", f"kalango-navegador-{pid}-"))]
        check("nada sobra do navegador dos agentes", sobrou == [], sobrou)
    # um arquivo que sai de uma máquina virtual
    copiar = lambda nome: c.call("vm.copiar_arquivo", {"id": "x", "de": "/x", "para": f"{casa}/Documentos/{nome}", "sentido": "da_maquina"}, aprovar=True)
    os.makedirs(f"{casa}/Documentos", exist_ok=True)
    r = copiar("vm-copia-1.txt"); p = f"{casa}/Documentos/vm-copia-1.txt"
    check("um arquivo que sai da máquina chega, com o dono certo", os.path.exists(p) and open(p).read() == "copiado" and os.stat(p).st_uid == 1000, r)
    check("nada sobra da cópia", os.listdir(f"{estado}/vm-copias") == ["123-1"], os.listdir(f"{estado}/vm-copias"))
    open(f"{casa}/Documentos/vm-outro.txt", "w").write("fica"); os.link(f"{casa}/Documentos/vm-outro.txt", f"{casa}/Documentos/vm-copia-3.txt")
    r = copiar("vm-copia-3.txt"); check("a cópia não grava por outro nome do mesmo arquivo", open(f"{casa}/Documentos/vm-outro.txt").read() == "fica", r)
    os.mkfifo(f"{casa}/Documentos/vm-copia-4.txt"); t0 = time.time(); r = copiar("vm-copia-4.txt")
    check("a cópia não espera por um FIFO no destino", time.time() - t0 < 30, (time.time() - t0, r))
    # a pasta da cópia trocada por um link enquanto o VirtualDesk grava (o de mentira demora com este nome)
    trocas = []
    def troca():
        for _ in range(600):
            for d in [d for d in os.listdir(f"{estado}/vm-copias") if d != "123-1"]:
                os.rename(f"{estado}/vm-copias/{d}", f"{estado}/vm-copias-longe"); os.symlink("/etc/vm-prova-copias", f"{estado}/vm-copias/{d}"); trocas.append(d); return
            time.sleep(0.01)
    th = threading.Thread(target=troca); th.start(); r = copiar("vm-lenta.txt"); th.join()
    check("a pasta da cópia trocada durante o uso não leva a gravar como root", trocas and os.listdir("/etc/vm-prova-copias") == [] and os.stat("/etc/vm-prova-copias").st_uid == 0, (trocas, r))
    for d in trocas:
        if os.path.islink(f"{estado}/vm-copias/{d}"): os.remove(f"{estado}/vm-copias/{d}")
    # uma pasta fora das de trabalho, que a pessoa concedeu
    g = f"{casa}/vm-concedida"; os.makedirs(g)
    r = c.call("tarefas.pedir_pasta", {"pasta": g}, aprovar=True); check("a pessoa concede uma pasta", not r["isError"], r)
    r = c.call("vm.copiar_arquivo", {"id": "x", "de": "/x", "para": f"{g}/a.txt", "sentido": "da_maquina"}, aprovar=True)
    check("a cópia de uma máquina chega a uma pasta concedida, com o dono certo", os.path.exists(f"{g}/a.txt") and open(f"{g}/a.txt").read() == "copiado" and os.stat(f"{g}/a.txt").st_uid == 1000, r)
    antes = os.stat("/etc/vm-prova-copias").st_mtime_ns
    os.rename(f"{estado}/vm-copias", f"{estado}/vm-copias-antes"); troca_por_link("vm-copias", "/etc/vm-prova-copias")
    r = copiar("vm-copia-2.txt")
    check("a cópia de uma máquina não cria pastas do root por um link", os.stat("/etc/vm-prova-copias").st_mtime_ns == antes, r)
    # o que vem de outro sistema
    def importa(quem="ana", durante=lambda: None):
        r = c.call("importar.copiar", {"dispositivo": os.environ["VM_DISCO"], "usuario": quem}, aprovar=True)
        durante()
        for _ in range(600):
            e = v(c.call("importar.estado"))
            if e.get("fase") == "terminou": break
            time.sleep(0.1)
        return r, e
    r = importa(); d = f"{casa}/Documentos"
    ok = os.path.exists(f"{d}/sub/carta.txt")
    check("os arquivos de outro sistema chegam, da pessoa", ok and all(os.stat(x).st_uid == 1000 for x in (f"{d}/sub", f"{d}/sub/carta.txt")), r)
    check("um dispositivo do outro disco não é criado na casa", ok and not os.path.lexists(f"{d}/disco"), r)
    check("um link do outro disco para fora dele não traz arquivos deste computador", not os.path.exists(f"{casa}/Imagens/segredo.txt"), r)
    check("nada sobra da importação", os.listdir(f"{estado}/importar") == ["123-1"], os.listdir(f"{estado}/importar"))
    # a pasta Documentos dela é outra, concedida; e já há lá um FIFO com o nome de um arquivo que vem
    os.makedirs(f"{casa}/.config", exist_ok=True); open(f"{casa}/.config/user-dirs.dirs", "w").write('XDG_DOCUMENTS_DIR="$HOME/vm-concedida"\n')
    os.mkfifo(f"{g}/fila.txt"); r = importa()
    ok = os.path.exists(f"{g}/sub/carta.txt") and os.stat(f"{g}/sub/carta.txt").st_uid == 1000
    check("a importação chega a uma pasta concedida, com o dono certo, e não espera por um FIFO", ok and r[1].get("fase") == "terminou", r)
    os.remove(f"{casa}/.config/user-dirs.dirs"); os.mkfifo(f"{casa}/.config/user-dirs.dirs")
    t0 = time.time(); r = importa(); check("um FIFO no lugar das preferências dela não prende a importação", time.time() - t0 < 30 and r[1].get("fase") == "terminou", r)
    os.remove(f"{casa}/.config/user-dirs.dirs")
    # a pasta do root, durante o uso, levada para o lugar em que os comandos dela têm os caches
    cache = f"{casa}/.cache"; do_root = []
    if os.path.lexists(cache): os.rename(cache, f"{casa}/vm-cache-antes")
    def leva():
        for _ in range(3000):
            novas = [d for d in os.listdir(f"{estado}/importar") if d != "123-1"]
            if novas and os.path.isdir(f"{estado}/importar/{novas[0]}"):
                os.rename(f"{estado}/importar", cache); os.rename(f"{cache}/{novas[0]}", f"{cache}/kalango-agentes")
                do_root.append(os.stat(f"{cache}/kalango-agentes").st_uid); r = c.call("tarefas.executar", {"programa": "true"})
                st = os.stat(f"{cache}/kalango-agentes") if os.path.exists(f"{cache}/kalango-agentes") else None
                do_root.append((st.st_uid, st.st_mode & 0o777) if st else None); do_root.append(r); return
            time.sleep(0.002)
    r = importa("bia", leva)
    check("uma pasta do root nunca passa a ser da pessoa", do_root[:2] == [0, (0, 0o700)], (do_root, r))
    check("sem uma pasta de cache dela, o comando ainda roda", len(do_root) == 3 and not do_root[2]["isError"], do_root)
    os.rename(cache, f"{casa}/vm-cache-levado"); os.makedirs(f"{estado}/importar")
    # FIFO e outro nome de um arquivo no lugar dos que o kalangod grava na pasta de cache
    c.call("tarefas.executar", {"programa": "true"}); cargos = [f"{cache}/kalango-agentes/{d}/cargo/config.toml" for d in os.listdir(f"{cache}/kalango-agentes")]
    check("a pasta de cache é feita de novo, dela", len(cargos) == 1 and os.stat(cargos[0]).st_uid == 1000, cargos)
    for f in cargos: os.remove(f); os.link(f"{casa}/Documentos/vm-outro.txt", f)
    r = c.call("tarefas.executar", {"programa": "true"}); check("os ajustes do cache não são gravados por outro nome de um arquivo", open(f"{casa}/Documentos/vm-outro.txt").read() == "fica" and not r["isError"], r)
    for f in cargos: os.remove(f); os.mkfifo(f)
    t0 = time.time(); r = c.call("tarefas.executar", {"programa": "true"}); check("um FIFO no cache não prende o kalangod", time.time() - t0 < 30 and not r["isError"], r)
    for f in cargos: os.remove(f)
    agora = [f"{casa}/vm-cache-levado/123-1", f"{estado}/vm-copias-antes/123-1"]
    check("o que uma versão antiga deixou continua do root, como estava", all((a.st_uid, a.st_mode, a.st_ino) == (b.st_uid, b.st_mode, b.st_ino) == (0, a.st_mode, a.st_ino) for (_, a), b in zip(sobras, map(os.lstat, agora))), agora)
    r = importa()
    troca_por_link("importar", "/etc/vm-prova-importar")
    r = importa(); st = os.stat("/etc/vm-prova-importar")
    check("a importação não dá à pessoa uma pasta do root por um link", st.st_uid == 0 and os.listdir("/etc/vm-prova-importar") == [], (st, r))

def parte_programas():
    """Como uid 1000: o que a pessoa (e portanto um agente) consegue gravar não roda como root nem responde pelo sistema."""
    casa = "/home/home"
    marca = lambda n: f"{casa}/vm-rodou-{n}"
    def planta(caminho, nome, saida=""):
        os.makedirs(os.path.dirname(caminho), exist_ok=True)
        if os.path.lexists(caminho): os.remove(caminho)
        open(caminho, "w").write(f"#!/bin/sh\nid -u > {marca(nome)}\necho '{saida}'\n"); os.chmod(caminho, 0o755)
    def rodou(nome): return open(marca(nome)).read().strip() if os.path.exists(marca(nome)) else None
    planta(f"{casa}/.local/bin/kalango-virtualdesk", "virtualdesk", '{"pedir": false, "valor": {}, "resumo": "x"}')
    planta(f"{casa}/.local/bin/kalango-fluxosd", "fluxosd", '{"result": []}')
    planta(f"{casa}/vm-programa", "programa")
    planta(f"{casa}/vm-flatpak", "flatpak")
    open(f"{casa}/vm-moli", "w").write("#!/bin/sh\nsleep 5\n"); os.chmod(f"{casa}/vm-moli", 0o755)
    c = Cliente()
    c.call("vm.listar"); check("um kalango-virtualdesk da pasta da pessoa não roda", rodou("virtualdesk") is None, rodou("virtualdesk"))
    c.call("agentes.listar"); check("um kalango-fluxosd da pasta da pessoa não roda", rodou("fluxosd") is None, rodou("fluxosd"))
    r = c.call("sistema.executar", {"programa": f"{casa}/vm-programa"}, aprovar=True)
    check("sistema.executar recusa um programa da pasta da pessoa", r["isError"] and rodou("programa") is None, (r, rodou("programa")))
    # um pacote de verdade, com um script de instalação que deixa uma marca
    p = f"{casa}/vm-pacote"; os.makedirs(f"{p}/DEBIAN", exist_ok=True)
    open(f"{p}/DEBIAN/control", "w").write("Package: vm-pacote\nVersion: 1\nArchitecture: all\nMaintainer: t <t@example.invalid>\nDescription: t\n")
    planta(f"{p}/DEBIAN/preinst", "pacote")
    os.chmod(p, 0o755); os.chmod(f"{p}/DEBIAN", 0o755)
    subprocess.run(["dpkg-deb", "--root-owner-group", "-b", p, f"{p}.deb"], capture_output=True, check=True)
    r = c.call("pacotes.instalar", {"nomes": [f"{p}.deb"]}, aprovar=True)
    check("pacotes.instalar recusa um arquivo .deb", r["isError"] and "invalid name" in str(r) and rodou("pacote") is None, (r, rodou("pacote")))
    r = c.call("pacotes.versoes", {"versoes": [f"{p}.deb=1"]}, aprovar=True)
    check("pacotes.versoes recusa um caminho", r["isError"] and "invalid name" in str(r), r)
    r = c.call("servicos.acao", {"nome": f"{casa}/vm-x.service", "acao": "habilitar"}, aprovar=True)
    check("servicos.acao recusa uma unidade por caminho", r["isError"] and "invalid name" in str(r), r)
    # o dentro.sh sobe o kalangod com o PATH, a HOME e o GI_TYPELIB_PATH apontando para a pasta da pessoa
    amb = v(c.call("sistema.executar", {"programa": "env"}, aprovar=True)).get("saida", "")
    check("nada do ambiente de quem subiu o kalangod aponta para a pasta da pessoa", "PATH=" in amb and casa not in amb, amb)
    check("nenhuma variável KALANGO* que não é dado passa adiante", "PATH=" in amb and "KALANGO_" not in amb and "KALANGOD_MOLI" not in amb, amb)
    r = v(c.call("sistema.executar", {"programa": "python3", "argumentos": ["-c", "import os; print(os.getcwd())"]}, aprovar=True))
    check("o que roda como root não começa na pasta de quem subiu o kalangod", r.get("saida", "").strip() == "/", r)
    c.call("craft.apps")
    check("um flatpak dito por uma variável não roda", rodou("flatpak") is None, rodou("flatpak"))
    # (o navegador roda preso, sem gravar na pasta da pessoa: procura-se o processo)
    vistos = []; fim = threading.Event()
    def espia():
        while not fim.is_set():
            for d in os.listdir("/proc"):
                try: linha = open(f"/proc/{d}/cmdline", "rb").read() if d.isdigit() else b""
                except OSError: continue
                if b"vm-moli" in linha: vistos.append(linha)
            time.sleep(0.02)
    t = threading.Thread(target=espia); t.start()
    c.rpc("kalango/navegador", {"acao": "html", "conteudo": "<h1>ola</h1>"}); c.rpc("kalango/navegador", {"acao": "fechar"})
    fim.set(); t.join()
    check("um navegador dito por uma variável não roda", not vistos, vistos[:1])

def prepara_pacotes():
    """Como root, antes de tudo: um repositório local, para o apt de verdade sem rede."""
    r = "/srv/vm-repo"; os.makedirs(r, exist_ok=True)
    def faz(nome, versao, extra=""):
        d = f"/srv/vm-{nome}_{versao}"; os.makedirs(f"{d}/DEBIAN")
        open(f"{d}/DEBIAN/control", "w").write(f"Package: {nome}\nVersion: {versao}\nArchitecture: all\nMaintainer: t <t@example.invalid>\n{extra}Description: t\n")
        subprocess.run(["dpkg-deb", "--root-owner-group", "-b", d, f"{r}/{nome}_{versao}.deb"], capture_output=True, check=True)
    faz("vm-um", "1.0"); faz("vm-um", "2.0"); faz("vm-briga", "1.0", "Conflicts: vm-um\n")
    faz("vm-oferecea", "1.0", "Provides: vm-virtual\n"); faz("vm-ofereceb", "1.0", "Provides: vm-virtual\n"); faz("vm-mais++", "1.0")
    pk = subprocess.run(["dpkg-scanpackages", "-m", "."], cwd=r, capture_output=True, text=True, check=True).stdout
    open(f"{r}/Packages", "w").write(pk)
    f = "/etc/apt/sources.list.d/vm.list"; open(f, "w").write(f"deb [trusted=yes] file:{r} ./\n")
    o = subprocess.run(["apt-get", "update", "-o", f"Dir::Etc::sourcelist={f}", "-o", "Dir::Etc::sourceparts=-", "-o", "APT::Get::List-Cleanup=0"], capture_output=True, text=True)
    check("o repositório local existe para o apt", "vm-um" in subprocess.run(["apt-cache", "policy", "vm-um"], capture_output=True, text=True).stdout, o.stdout + o.stderr)

def parte_pacotes():
    """Como uid 1000, com o apt de verdade: só nomes e versões exatos, e instalar não remove."""
    c = Cliente()
    def versao(n):
        o = subprocess.run(["dpkg-query", "-W", "-f", "${db:Status-Abbrev}${Version}", n], capture_output=True, text=True).stdout
        return o[3:] if o.startswith("ii") else None
    def recusa(nome, args, motivo="invalid"):
        r = c.call(nome, args, aprovar=True); return r["isError"] and motivo in str(r), r
    for n in ("vm+um", "vm-u.", "vm-um-", "vm-um+", "vm-virtual", "vm-nada"):
        ok, r = recusa("pacotes.instalar", {"nomes": [n]}, "invalid name"); check(f"pacotes.instalar recusa {n}", ok and versao("vm-um") is None, r)
    r = c.call("pacotes.instalar", {"nomes": ["vm-um:all", "vm-mais++"]}, aprovar=True)
    check("instala pelo nome exato (nome:arquitetura e nome com +)", not r["isError"] and versao("vm-um") == "2.0" and versao("vm-mais++") == "1.0", r)
    for x in ("vm-um=1.0-", "vm-um=1.0+", "vm-um=3.0", "vm-u.=1.0"):
        ok, r = recusa("pacotes.versoes", {"versoes": [x]}); check(f"pacotes.versoes recusa {x}", ok and versao("vm-um") == "2.0", r)
    r = c.call("pacotes.versoes", {"versoes": ["vm-um=1.0"]}, aprovar=True)
    check("pacotes.versoes troca pela versão exata", not r["isError"] and versao("vm-um") == "1.0", r)
    ok, r = recusa("pacotes.instalar", {"nomes": ["vm-briga"]}, "remove")
    check("instalar nunca remove outro pacote", ok and versao("vm-um") == "1.0" and versao("vm-briga") is None, r)

def parte_sistema(c):
    bloq = [e for e in linha_do_tempo(c) if e["tool"] == "auditoria.bloqueio"]
    check("bloqueio de /etc/shadow (agente root) na linha do tempo", any(e["args"]["nome"] == "shadow" for e in bloq), bloq[-5:])
    # usuários
    r = c.call("usuarios.criar", {"nome": "kalangoteste", "nome_completo": "Teste VM"}, aprovar=True)
    existe = subprocess.run(["id", "kalangoteste"], capture_output=True).returncode == 0
    check("usuarios.criar cria a conta e a casa", not r["isError"] and existe and os.path.isdir("/home/kalangoteste"), r)
    check("ação de sistema cria ponto de restauração antes", "arquivos" in str(v(r).get("ponto_de_restauracao")), v(r))
    g = c.call("usuarios.grupo", {"nome": "kalangoteste", "grupo": "video", "acao": "adicionar"}, aprovar=True)
    em = "video" in subprocess.run(["id", "-nG", "kalangoteste"], capture_output=True, text=True).stdout
    check("usuarios.grupo adiciona", em, g)
    c.call("linha_do_tempo.desfazer", {"id": v(g)["registro"]}, aprovar=True)
    em = "video" in subprocess.run(["id", "-nG", "kalangoteste"], capture_output=True, text=True).stdout
    check("desfazer tira do grupo", not em)
    u = c.call("linha_do_tempo.desfazer", {"id": v(r)["registro"]}, aprovar=True)
    existe = subprocess.run(["id", "kalangoteste"], capture_output=True).returncode == 0
    check("desfazer remove a conta criada", not existe and not os.path.exists("/home/kalangoteste"), u)
    r = c.call("usuarios.remover", {"nome": "root"}, aprovar=True)
    check("não remove conta do sistema", r["isError"], r)
    # firewall
    r = c.call("firewall.ligar", {"ligado": True}, aprovar=True)
    check("firewall.ligar", not r["isError"], r)
    r = c.call("firewall.regra", {"acao": "permitir", "porta": "8080/tcp"}, aprovar=True)
    est = v(c.call("firewall.estado"))
    check("firewall.regra permite 8080/tcp", est.get("ligado") is True and any("8080/tcp" in x for x in est.get("regras", [])), est)
    c.call("linha_do_tempo.desfazer", {"id": v(r).get("registro", 0)}, aprovar=True)
    est = v(c.call("firewall.estado"))
    check("desfazer remove a regra", not any("8080/tcp" in x for x in est.get("regras", [])), est)
    # atualizações: índice real pela rede da VM
    r = c.call("atualizacoes.verificar", {}, aprovar=True)
    check("atualizacoes.verificar (apt-get update)", not r["isError"], r)
    lst = v(c.call("atualizacoes.listar")).get("atualizacoes", [])
    check("atualizacoes.listar", isinstance(lst, list), lst)
    print(f"         {len(lst)} atualizações disponíveis na VM")
    if lst:
        alvo = lst[0]["pacote"]
        antes = subprocess.run(["dpkg-query", "-W", "-f", "${Version}", alvo], capture_output=True, text=True).stdout
        r = c.call("atualizacoes.aplicar", {"pacotes": [alvo]}, aprovar=True)
        depois = subprocess.run(["dpkg-query", "-W", "-f", "${Version}", alvo], capture_output=True, text=True).stdout
        check(f"atualizacoes.aplicar {alvo} {antes} → {depois}", not r["isError"] and depois != antes and v(r).get("desfazivel") is True, r)
        u = c.call("linha_do_tempo.desfazer", {"id": v(r).get("registro", 0)}, aprovar=True)
        volta = subprocess.run(["dpkg-query", "-W", "-f", "${Version}", alvo], capture_output=True, text=True).stdout
        check(f"desfazer volta {alvo} para {antes}", not u["isError"] and volta == antes, (u, volta))
    else:
        check("há atualização para testar atualizacoes.aplicar", False, "nenhuma disponível")

def parte_pontos(c):
    p = v(c.call("pontos.criar", {"descricao": "teste VM"}, aprovar=True))["ponto"]
    check("ponto real do /etc + pacotes", p["tipo"] == "arquivos" and p["pacotes"] > 500 and p["bytes"] > 100000, p)
    # muda o sistema por fora do kalangod: conta nova, arquivo novo, arquivo alterado, pacote removido
    subprocess.run(["useradd", "-M", "intruso"], check=True)
    open("/etc/kalango-intruso.conf", "w").write("x")
    host_antes = open("/etc/hostname").read()
    open("/etc/hostname", "w").write("mudado\n")
    subprocess.run(["dpkg", "-r", "ncdu"], capture_output=True, check=True)
    pl = v(c.call("pontos.restaurar", {"id": p["id"], "so_plano": True}, aprovar=True))["plano"]
    check("plano: apagar arquivo novo, trocar alterados", "kalango-intruso.conf" in pl["etc"]["apagar"] and "hostname" in pl["etc"]["trocar"] and "passwd" in pl["etc"]["trocar"], pl["etc"])
    check("plano: reinstalar ncdu", any(x.startswith("ncdu:amd64=") for x in pl["pacotes"]["instalar"]), pl["pacotes"])
    r = c.call("pontos.restaurar", {"id": p["id"]}, aprovar=True)
    intruso = subprocess.run(["id", "intruso"], capture_output=True).returncode == 0
    ncdu = subprocess.run(["dpkg-query", "-W", "-f", "${db:Status-Abbrev}", "ncdu"], capture_output=True, text=True).stdout.startswith("ii")
    check("restaurar: /etc volta (conta, arquivo novo, hostname)", not r["isError"] and not intruso and not os.path.exists("/etc/kalango-intruso.conf") and open("/etc/hostname").read() == host_antes, r)
    check("restaurar: pacote removido volta (apt pela rede)", ncdu, v(r).get("saida_pacotes", "")[-800:])
    u = c.call("linha_do_tempo.desfazer", {"id": v(r)["registro"]}, aprovar=True)
    intruso = subprocess.run(["id", "intruso"], capture_output=True).returncode == 0
    check("desfazer a restauração volta ao estado de antes", not u["isError"] and intruso and os.path.exists("/etc/kalango-intruso.conf"), u)

def parte_btrfs():
    img, mnt = "/tmp/btrfs.img", "/mnt/raiz-btrfs"
    subprocess.run(["truncate", "-s", "512M", img], check=True)
    subprocess.run(["mkfs.btrfs", "-q", img], check=True)
    os.makedirs(mnt, exist_ok=True)
    m = subprocess.run(["mount", "-o", "loop", img, mnt], capture_output=True, text=True)
    check("monta btrfs de teste", m.returncode == 0, m.stderr)
    if m.returncode: return
    os.makedirs(f"{mnt}/etc/rede"); open(f"{mnt}/etc/hostname", "w").write("kalango\n"); open(f"{mnt}/etc/rede/cfg", "w").write("a\n")
    sock = "/run/kalango/btrfs.sock"
    cfg = open("/etc/kalango/kalangod.toml").read().replace('socket = "/run/kalango/mcp.sock"', f'socket = "{sock}"').replace('state_dir = "/var/lib/kalango"', 'state_dir = "/var/lib/kalango-btrfs"')
    cfg = cfg.replace("pontos_max = 20", f'pontos_max = 20\nrestore_root = "{mnt}"')
    open("/etc/kalango/btrfs.toml", "w").write(cfg)
    d = subprocess.Popen([K, "servir", "--config", "/etc/kalango/btrfs.toml"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        if os.path.exists(sock): break
        time.sleep(0.05)
    c = Cliente(sock)
    p = v(c.call("pontos.criar", {"descricao": "btrfs"}, aprovar=True)).get("ponto", {})
    subs = subprocess.run(["btrfs", "subvolume", "list", mnt], capture_output=True, text=True).stdout
    check("ponto btrfs é snapshot somente leitura", p.get("tipo") == "btrfs" and ".kalango-pontos/" in subs, (p, subs))
    ro = subprocess.run(["btrfs", "property", "get", p.get("snapshot", "/x"), "ro"], capture_output=True, text=True).stdout.strip()
    check("snapshot ro=true", ro == "ro=true", ro)
    open(f"{mnt}/etc/hostname", "w").write("mudou\n"); os.remove(f"{mnt}/etc/rede/cfg"); open(f"{mnt}/etc/novo", "w").write("n")
    r = c.call("pontos.restaurar", {"id": p["id"]}, aprovar=True)
    ok = open(f"{mnt}/etc/hostname").read() == "kalango\n" and os.path.exists(f"{mnt}/etc/rede/cfg") and not os.path.exists(f"{mnt}/etc/novo")
    check("restaurar do snapshot btrfs", not r["isError"] and ok, r)
    d.terminate()

def main():
    # parte do agente roda como uid 1000 num processo filho
    prepara_pacotes()
    pid = os.fork()
    if pid == 0:
        os.setgroups([]); os.setgid(1000); os.setuid(1000)
        os.environ["HOME"] = "/home/home"
        c = parte_agente()
        parte_pastas()
        parte_programas()
        parte_pacotes()
        sys.exit(1 if falhas else 0)
    _, st = os.waitpid(pid, 0)
    if os.waitstatus_to_exitcode(st) != 0:
        falhas.append("parte do agente")
    c = Cliente()
    parte_sistema(c)
    parte_pontos(c)
    parte_btrfs()
    print("KALANGO-VM: " + ("TUDO OK" if not falhas else f"{len(falhas)} FALHAS: {falhas}"), flush=True)
    sys.exit(1 if falhas else 0)

main()
