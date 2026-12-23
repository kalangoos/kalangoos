"""Testes do kalangod como root dentro da VM (eBPF LSM ligado, cgroups, usuários, firewall, pontos, btrfs)."""
import json, os, socket, subprocess, sys, threading, time, hashlib
sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import tar_estranho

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
            t = threading.Thread(target=aprova, args=(self.sock, nome)); t.start()
        r = self.rpc("tools/call", {"name": nome, "arguments": args or {}})["result"]
        if t: t.join()
        return r

def aprova(sock, nome): # (só o pedido desta chamada: o kalangod também pergunta sozinho se a pessoa quer desfazer)
    for _ in range(400):
        c = Cliente(sock); p = [x for x in c.rpc("kalango/pendentes")["result"] if x["tool"] == nome]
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
    # nenhum soquete local de fora das pastas dela (Landlock ABI 9; antes, seccomp): nem o do kalangod. Que o cgroup dos
    # agentes identifica quem chama fica em `parte_sistema`, com um processo posto nele pelo root
    r = v(c.call("tarefas.executar", {"programa": K, "argumentos": ["quem"]}))
    check("uma tarefa não alcança o soquete do kalangod", r.get("codigo") not in (0, None) and "regra" not in r.get("saida", ""), r)
    # regra do kernel: ~/.ssh fica fora do alcance mesmo estando dentro da casa (onde o Landlock deixaria)
    r = v(c.call("tarefas.executar", {"programa": "ls", "argumentos": ["/home/home/.ssh"]}))
    check("kernel bloqueia agente em ~/.ssh", r.get("codigo") != 0 and "Operation not permitted" in r.get("erros", ""), r)
    r = v(c.call("tarefas.executar", {"programa": "cat", "argumentos": ["/home/home/.local/share/kalango/cofre.json"]}))
    # (o Landlock nega primeiro, "Permission denied"; a guarda do kernel sozinha é vista abaixo, com o root, que não o tem)
    check("kernel bloqueia agente no cofre de segredos", r.get("codigo") not in (0, None) and "segredo" not in r.get("saida", "") and any(x in r.get("erros", "") for x in ("Permission denied", "Operation not permitted")), r)
    # a lista branca: um agente escreve nas pastas de trabalho, e não no resto da casa
    os.makedirs("/home/home/Documentos", exist_ok=True)
    r = v(c.call("tarefas.executar", {"programa": "sh", "argumentos": ["-c", "echo x > /home/home/Documentos/kalango-vm-teste.txt && cat /home/home/Documentos/kalango-vm-teste.txt"]}))
    check("agente escreve nas pastas de trabalho", r.get("saida") == "x\n", r)
    r = v(c.call("tarefas.executar", {"programa": "sh", "argumentos": ["-c", "echo x > /home/home/kalango-vm-fora.txt"]}))
    check("e não no resto da casa", r.get("codigo") not in (0, None) and not os.path.exists("/home/home/kalango-vm-fora.txt"), r)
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
    r = c.call("arquivos.escrever", {"caminho": "~/Documentos/kalango-vm-arq.txt", "conteudo": "ok"})
    st = os.stat("/home/home/Documentos/kalango-vm-arq.txt") if os.path.exists("/home/home/Documentos/kalango-vm-arq.txt") else None
    check("arquivos.escrever cria com o dono certo (auxiliar com seccomp)", not r["isError"] and st and st.st_uid == 1000, r)
    # nível total: root, sem Landlock, mas ainda agente → /etc/shadow bloqueado pelo kernel
    r = v(c.call("sistema.executar", {"programa": "sh", "argumentos": ["-c", "id -u; head -c 4 /etc/shadow"]}, aprovar=True))
    check("nível total roda como root", r.get("saida", "").startswith("0\n"), r)
    check("kernel bloqueia até root-agente em /etc/shadow", "Operation not permitted" in r.get("erros", ""), r)
    r = v(c.call("sistema.executar", {"programa": "cat", "argumentos": ["/home/home/.local/share/kalango/cofre.json"]}, aprovar=True))
    check("kernel bloqueia até root-agente no cofre de segredos", "Operation not permitted" in r.get("erros", "") and "segredo" not in r.get("saida", ""), r)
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
    r = "/srv/vm-repo"; r2 = "/srv/vm-repo2"; os.makedirs(r, exist_ok=True); os.makedirs(r2, exist_ok=True)
    def faz(nome, versao, extra="", arquivos=None, depois=None, r=r):
        d = f"/srv/vm-{nome}_{versao}"; os.makedirs(f"{d}/DEBIAN")
        for f, texto in (arquivos or {}).items():
            os.makedirs(os.path.dirname(d + f), exist_ok=True); open(d + f, "w").write(texto)
        if any(f.startswith("/etc/") for f in arquivos or {}): open(f"{d}/DEBIAN/conffiles", "w").write("".join(f"{f}\n" for f in arquivos))
        if depois: open(f"{d}/DEBIAN/postinst", "w").write(f"#!/bin/sh\n{depois}\n"); os.chmod(f"{d}/DEBIAN/postinst", 0o755)
        open(f"{d}/DEBIAN/control", "w").write(f"Package: {nome}\nVersion: {versao}\nArchitecture: all\nMaintainer: t <t@example.invalid>\n{extra}Description: t\n")
        subprocess.run(["dpkg-deb", "--root-owner-group", "-b", d, f"{r}/{nome}_{versao}.deb"], capture_output=True, check=True)
    faz("vm-um", "1.0"); faz("vm-um", "2.0"); faz("vm-briga", "1.0", "Conflicts: vm-um\n"); faz("vm-usa", "1.0", "Depends: vm-um\n")
    faz("vm-oferecea", "1.0", "Provides: vm-virtual\n"); faz("vm-ofereceb", "1.0", "Provides: vm-virtual\n"); faz("vm-mais++", "1.0")
    # um que ocupa o lugar de outro, um com arquivo de configuração, um que demora, um que falha enquanto /run/vm-falha existe
    faz("vm-velho", "1.0", arquivos={"/usr/share/vm-velho/a": "a"}); faz("vm-novo", "1.0", "Replaces: vm-velho\n", {"/usr/share/vm-velho/a": "b"})
    # um que diz numa linha de continuação que ocupa o lugar, e um de que o índice do repositório não diz nada (lido mais abaixo)
    faz("vm-dobra", "1.0", "Replaces: vm-nada,\n vm-velho\n", {"/usr/share/vm-velho/a": "c"}); faz("vm-mente", "1.0", "Replaces: vm-velho\n", {"/usr/share/vm-velho/a": "d"})
    faz("vm-conf", "1.0", arquivos={"/etc/vm-conf.conf": "um\n"}); faz("vm-conf", "2.0", arquivos={"/etc/vm-conf.conf": "dois\n"})
    faz("vm-lento", "1.0", depois="sleep 4; date +%s%N > /run/vm-lento"); faz("vm-meio", "1.0", depois="test ! -e /run/vm-falha")
    faz("vm-fora", "1.0", r=r2)
    # um que cria um grupo e o dá a um arquivo no dpkg (como o postfix), e um cuja versão nova o traz junto
    faz("vm-grupo", "1.0", arquivos={"/usr/share/vm-g/a": "a"}, depois="getent group vmgrupo || groupadd -r vmgrupo; dpkg-statoverride --list /usr/share/vm-g/a || dpkg-statoverride --update --add root vmgrupo 2750 /usr/share/vm-g/a")
    faz("vm-meta", "1.0", r=r2); faz("vm-meta", "2.0", "Depends: vm-grupo\n")
    # dois com o mesmo arquivo, de nome com acento, e um que um desvio do dpkg leva para cima do arquivo de outro
    faz("vm-cafe", "1.0", arquivos={"/usr/share/vm-café/á": "a"}); faz("vm-mente-cafe", "1.0", "Replaces: vm-cafe\n", {"/usr/share/vm-café/á": "b"})
    faz("vm-dono", "1.0", arquivos={"/usr/share/vm-d/b": "b"}); faz("vm-desviado", "1.0", arquivos={"/usr/share/vm-d/a": "a"})
    faz("vm-mente-logo", "1.0", "Replaces: vm-velho\n", {"/usr/share/vm-velho/a": "e"})
    # tars que dois leitores podem ler de dois jeitos, cada um com um arquivo do vm-velho escondido (o índice não diz nada)
    for caso, tar in tar_estranho.casos(b"./usr/share/vm-velho/a").items():
        open(f"{r}/vm-mente-tar-{caso}.deb", "wb").write(tar_estranho.deb(f"Package: vm-mente-tar-{caso}\nVersion: 1.0\nArchitecture: all\nMaintainer: t <t@example.invalid>\nReplaces: vm-velho\nDescription: t\n".encode(), tar))
    # um repositório assinado
    r3 = "/srv/vm-repo3"; os.makedirs(r3); faz("vm-assinado", "1.0", r=r3); faz("vm-assinado", "2.0", r=r3)
    indice = subprocess.run(["dpkg-scanpackages", "-m", "."], cwd=r3, capture_output=True, check=True).stdout; open(f"{r3}/Packages", "wb").write(indice)
    open(f"{r3}/Release", "w").write(f"Origin: vm\nDate: {time.strftime('%a, %d %b %Y %H:%M:%S UTC', time.gmtime())}\nSHA256:\n {hashlib.sha256(indice).hexdigest()} {len(indice)} Packages\n")
    g = ["gpg", "--homedir", "/srv/vm-gpg", "--batch", "--quiet", "--pinentry-mode", "loopback", "--passphrase", ""]; os.makedirs("/srv/vm-gpg", mode=0o700)
    subprocess.run(g + ["--quick-generate-key", "vm <vm@example.invalid>", "ed25519", "sign", "never"], capture_output=True, check=True)
    subprocess.run(g + ["--output", f"{r3}/InRelease", "--clearsign", f"{r3}/Release"], capture_output=True, check=True)
    open("/srv/vm-chave.gpg", "wb").write(subprocess.run(g + ["--export"], capture_output=True, check=True).stdout)
    for x in (r, r2):
        open(f"{x}/Packages", "w").write(subprocess.run(["dpkg-scanpackages", "-m", "."], cwd=x, capture_output=True, text=True, check=True).stdout)
    blocos = open(f"{r}/Packages").read().split("\n\n")
    open(f"{r}/Packages", "w").write("\n\n".join("\n".join(l for l in b.split("\n") if not l.startswith("Replaces:")) if b.strip().startswith("Package: vm-mente") else b for b in blocos))
    # (uma versão que o repositório passa a ter durante um teste, escrita por quem testa)
    os.makedirs("/srv/vm-depois"); faz("vm-um", "3.0", r="/srv/vm-depois")
    open("/srv/vm-depois/Packages", "w").write(subprocess.run(["dpkg-scanpackages", "-m", "vm-depois"], cwd="/srv", capture_output=True, text=True, check=True).stdout.replace("vm-depois/", "../vm-depois/"))
    f = "/etc/apt/sources.list.d/vm.list"; open(f, "w").write(f"deb [trusted=yes] file:{r} ./\n")
    o = subprocess.run(["apt-get", "update", "-o", f"Dir::Etc::sourcelist={f}", "-o", "Dir::Etc::sourceparts=-", "-o", "APT::Get::List-Cleanup=0"], capture_output=True, text=True)
    check("o repositório local existe para o apt", "vm-um" in subprocess.run(["apt-cache", "policy", "vm-um"], capture_output=True, text=True).stdout, o.stdout + o.stderr)

def parte_pacotes():
    """Como uid 1000, com o apt de verdade: só nomes e versões exatos, e roda só o que a pessoa viu e aprovou."""
    c = Cliente()
    def versao(n):
        o = subprocess.run(["dpkg-query", "-W", "-f", "${db:Status-Abbrev}${Version}", n], capture_output=True, text=True).stdout
        return o[3:] if o[1:2] == "i" else None # (a primeira letra é só o que se quer dele: um preso é "hi")
    def olha_e_aprova(nome, enquanto=None, sempre=False, visto=None, resposta="aprovar"):
        for _ in range(2400):
            p = [p for p in Cliente().rpc("kalango/pendentes")["result"] if p["tool"] == nome]
            if p:
                if enquanto: enquanto()
                if visto is not None: visto.update(p[0])
                subprocess.run([K, resposta, str(p[0]["id"])] + ["--sempre"] * sempre, capture_output=True); return p[0]
            time.sleep(0.05)
        return {}
    def pede(nome, args, enquanto=None, sempre=False, resposta="aprovar"):
        """Pede, guarda o que a pessoa veria, faz `enquanto` com o pedido na tela e aprova."""
        visto = {}
        threading.Thread(target=olha_e_aprova, args=(nome, enquanto, sempre, visto, resposta), daemon=True).start()
        return Cliente().call(nome, args), visto
    def espera(pronto):
        for _ in range(600):
            if pronto(): return
            time.sleep(0.05)
    def cartao(visto, o): return sorted((visto.get("cartao") or {}).get(o, []))
    def recusa(nome, args): # (antes de perguntar: ninguém aprova aqui)
        t0 = time.time(); r = c.call(nome, args); return r["isError"] and time.time() - t0 < 30, r
    linhas = str(v(c.call("linha_do_tempo.listar", {"limite": 500})))
    check("uma volta a um ponto que o kalangod não terminou fica na Linha do tempo, e a cópia do /etc some", "p-vm" in linhas and "p-antes" in linhas and not os.path.exists("/var/lib/kalango/restaurando/p-vm"), linhas[:600])
    for n in ("vm+um", "vm-u.", "vm-um-", "vm-um+", "vm-virtual", "vm-nada"):
        ok, r = recusa("pacotes.instalar", {"nomes": [n]}); check(f"pacotes.instalar recusa {n}", ok and "invalid name" in str(r) and versao("vm-um") is None, r)
    r, card = pede("pacotes.instalar", {"nomes": ["vm-um:all", "vm-mais++"]})
    check("instala pelo nome exato (nome:arquitetura e nome com +)", not r["isError"] and versao("vm-um") == "2.0" and versao("vm-mais++") == "1.0", r)
    check("o cartão diz o que o apt vai instalar", cartao(card, "instala") == ["vm-mais++ 1.0", "vm-um 2.0"] and card.get("no_always") is False, card)
    for x in ("vm-um=1.0-", "vm-um=1.0+", "vm-um=3.0", "vm-u.=1.0"):
        ok, r = recusa("pacotes.versoes", {"versoes": [x]}); check(f"pacotes.versoes recusa {x}", ok and "invalid" in str(r) and versao("vm-um") == "2.0", r)
    r, card = pede("pacotes.versoes", {"versoes": ["vm-um=1.0"]})
    check("pacotes.versoes troca pela versão exata, e o cartão diz", not r["isError"] and versao("vm-um") == "1.0" and cartao(card, "muda") == ["vm-um 2.0 → 1.0"], (r, card))
    ok, r = recusa("pacotes.instalar", {"nomes": ["vm-briga"]})
    check("instalar nunca remove outro pacote: recusa e diz qual sairia", ok and "vm-um" in str(r) and versao("vm-um") == "1.0" and versao("vm-briga") is None, r)

    # o que se aprova e o que roda
    r, card = pede("pacotes.instalar", {"nomes": ["vm-usa"]}, lambda: pede("pacotes.remover", {"nomes": ["vm-um"]}))
    check("se os pacotes mudam enquanto a pessoa lê, o pedido aprovado não roda", r["isError"] and cartao(card, "instala") == ["vm-usa 1.0"] and versao("vm-um") is None and versao("vm-usa") is None, (r, card))
    pede("pacotes.instalar", {"nomes": ["vm-usa"]})
    r, card = pede("pacotes.remover", {"nomes": ["vm-um"]})
    check("remover mostra também o que sai junto, sem Sempre", not r["isError"] and versao("vm-usa") is None and cartao(card, "remove") == ["vm-um 2.0", "vm-usa 1.0"] and card.get("no_always") is True, (r, card))
    r, card = pede("linha_do_tempo.desfazer", {"id": v(r).get("registro", 0)})
    check("desfazer mostra o que o apt vai fazer, e traz também o que saiu junto", not r["isError"] and cartao(card, "instala") == ["vm-um 2.0", "vm-usa 1.0"] and versao("vm-um") == "2.0" and versao("vm-usa") == "1.0", (r, card))
    r = c.call("pontos.criar", {"descricao": "vm"}, aprovar=True); ponto = (v(r).get("ponto") or {}).get("id", "")
    time.sleep(1.1); desde = int(time.time())
    pede("pacotes.remover", {"nomes": ["vm-um"]}); r, _ = pede("pacotes.instalar", {"nomes": ["vm-briga"]})
    check("(o pacote que conflita entra depois que o outro sai)", versao("vm-um") is None and versao("vm-briga") == "1.0", r)
    r, card = pede("linha_do_tempo.desfazer_desde", {"desde": desde})
    check("desfazer vários: cada passo conta com o anterior, e há remoção, então sem Sempre", not r["isError"] and not v(r).get("falhas") and cartao(card, "remove") == ["vm-briga 1.0"]
          and cartao(card, "instala") == ["vm-um 2.0", "vm-usa 1.0"] and not cartao(card, "erros") and card.get("no_always") is True and versao("vm-um") == "2.0" and versao("vm-briga") is None, (r, card))
    time.sleep(1.1); desde = int(time.time())
    r, card = pede("linha_do_tempo.desfazer_desde", {"desde": desde}, lambda: pede("pacotes.instalar", {"nomes": ["vm-oferecea"]}))
    check("o que foi feito depois do pedido não é desfeito por ele", versao("vm-oferecea") == "1.0" and not v(r).get("desfeitos"), (r, card))
    pede("pacotes.remover", {"nomes": ["vm-um"]}); pede("pacotes.instalar", {"nomes": ["vm-briga"]})
    r, card = pede("pontos.restaurar", {"id": ponto})
    check("voltar a um ponto mostra os pacotes e faz só aquilo", not r["isError"] and cartao(card, "remove") == ["vm-briga 1.0", "vm-oferecea 1.0"] and cartao(card, "instala") == ["vm-um 2.0", "vm-usa 1.0"]
          and card.get("no_always") is True and versao("vm-um") == "2.0" and versao("vm-briga") is None and versao("vm-oferecea") is None, (r, card))
    def raiz(script): return v(Cliente().call("sistema.executar", {"programa": "sh", "argumentos": ["-c", script]}, aprovar=True))
    def atualiza(f): return f"apt-get update -o Dir::Etc::sourcelist=/etc/apt/sources.list.d/{f} -o Dir::Etc::sourceparts=- -o APT::Get::List-Cleanup=0"
    def registro(r): return int((str(r).split("undo #") + ["0"])[1].split()[0])

    # de onde vem, o que some sem o apt dizer, e o que uma instalação interrompida deixou
    r, card = pede("pacotes.instalar", {"nomes": ["vm-velho"]})
    check("o cartão diz de que repositório vem o que não é do Ubuntu", not r["isError"] and cartao(card, "de_fora") == ["vm-velho (/srv/vm-repo)"], (r, card))
    r, card = pede("pacotes.instalar", {"nomes": ["vm-novo"]})
    check("um pacote que ocupa o lugar de outro é mostrado como remoção, sem Sempre", cartao(card, "substitui") == ["vm-velho 1.0 (vm-novo)"] and card.get("no_always") is True, (r, card))
    check("e o resultado diz o que sumiu", versao("vm-velho") is None and versao("vm-novo") == "1.0" and v(r).get("sumiram") == ["vm-velho:all 1.0"], r)
    r, card = pede("linha_do_tempo.desfazer", {"id": v(r).get("registro", 0)})
    check("desfazer traz de volta o que sumiu", not r["isError"] and versao("vm-velho") == "1.0" and versao("vm-novo") is None, (r, card))
    r, card = pede("pacotes.instalar", {"nomes": ["vm-dobra"]})
    check("também quando o campo continua na linha de baixo", cartao(card, "substitui") == ["vm-velho 1.0 (vm-dobra)"] and card.get("no_always") is True and versao("vm-velho") is None, (r, card))
    # o que o repositório não diz: o "Sempre" não vale, e o que sai sem estar no cartão é dito na hora, com a volta na mão
    pede("pacotes.remover", {"nomes": ["vm-dobra"]})
    r, card = pede("pacotes.instalar", {"nomes": ["vm-mente"]}, sempre=True)
    check("(o Sempre é oferecido quando nada diz que algo sai)", not r["isError"] and card.get("no_always") is False, (r, card))
    pede("pacotes.remover", {"nomes": ["vm-mente"]}); r = c.call("pacotes.instalar", {"nomes": ["vm-mente"]})
    check("com o Sempre, e nada a tirar de ninguém, instala sem perguntar", not r["isError"] and versao("vm-mente") == "1.0", r)
    pede("pacotes.remover", {"nomes": ["vm-mente"]}); pede("pacotes.instalar", {"nomes": ["vm-velho"]})
    ok, r = recusa("pacotes.instalar", {"nomes": ["vm-mente"]})
    check("o Sempre não deixa pegar os arquivos de outro pacote, mesmo que o repositório não diga", ok and "vm-velho" in str(r) and versao("vm-velho") == "1.0" and versao("vm-mente") is None, r)
    aviso, demora = {}, {}
    def le_com_calma(): time.sleep(6); demora["ate"] = time.time()
    th = threading.Thread(target=lambda: aviso.update(olha_e_aprova("linha_do_tempo.desfazer", le_com_calma))); th.start()
    antes = time.time(); r, card = pede("pacotes.instalar", {"nomes": ["vm-mente-logo"]}); voltou = time.time(); th.join()
    check("o que sai sem estar no cartão é dito à pessoa em seguida, com a volta, e o agente não espera a resposta dela", "vm-velho" in aviso.get("reason", "") and aviso.get("no_always") is True and not r["isError"]
          and v(r).get("fora_do_cartao") == ["vm-velho:all 1.0"] and v(r).get("desfazer_perguntado") is True and voltou < demora["ate"], (r, aviso, antes, voltou, demora))
    espera(lambda: versao("vm-velho") == "1.0" and versao("vm-mente-logo") is None)
    check("e, com a resposta dela, volta", versao("vm-velho") == "1.0" and versao("vm-mente-logo") is None, r)
    r, card = pede("pacotes.instalar", {"nomes": ["vm-mente"]})
    check("depois de uma recusa, o cartão diz de quem são os arquivos, sem Sempre", cartao(card, "toma") == ["vm-velho"] and card.get("no_always") is True and v(r).get("sumiram") == ["vm-velho:all 1.0"] and not v(r).get("fora_do_cartao"), (r, card))
    # nomes com acento, e um desvio do dpkg: o Sempre também não deixa
    for novo, dono, antes_de_pedir in (("vm-mente-cafe", "vm-cafe", "true"), ("vm-desviado", "vm-dono", "dpkg-divert --local --no-rename --divert /usr/share/vm-d/b --add /usr/share/vm-d/a")):
        _, card = pede("pacotes.instalar", {"nomes": [novo]}, sempre=True); check(f"({novo}: o Sempre foi oferecido)", card.get("no_always") is False and versao(novo) == "1.0", card)
        pede("pacotes.remover", {"nomes": [novo]}); pede("pacotes.instalar", {"nomes": [dono]}); raiz(antes_de_pedir)
        ok, r = recusa("pacotes.instalar", {"nomes": [novo]})
        check(f"o Sempre não deixa {novo} pegar o arquivo de {dono}", ok and dono in str(r) and versao(dono) == "1.0" and versao(novo) is None, r)
    raiz("dpkg-divert --local --no-rename --remove /usr/share/vm-d/a")
    # um tar que o dpkg poderia ler de outro jeito não entra, nem com o Sempre
    # (o Sempre é de cada pacote: dado com o vm-velho fora, quando não há de quem pegar, e o dpkg recuse ou não o tar)
    pede("pacotes.remover", {"nomes": ["vm-mente"]}); dados = []
    for caso in tar_estranho.casos(b"./usr/x/a"):
        _, card = pede("pacotes.instalar", {"nomes": [f"vm-mente-tar-{caso}"]}, sempre=True); dados.append(card.get("no_always")); raiz(f"dpkg --purge --force-all vm-mente-tar-{caso}")
    check("(o Sempre foi oferecido para cada tar estranho)", dados and not any(d is not False for d in dados), dados)
    pede("pacotes.instalar", {"nomes": ["vm-velho"]}); entraram = []
    for caso in tar_estranho.casos(b"./usr/x/a"):
        ok, r = recusa("pacotes.instalar", {"nomes": [f"vm-mente-tar-{caso}"]})
        if not ok or versao(f"vm-mente-tar-{caso}") or not versao("vm-velho") or open("/usr/share/vm-velho/a").read() != "a": entraram.append((caso, r))
    check("um pacote com um tar que se lê de dois jeitos não entra, nem com o Sempre", not entraram, entraram)
    caso = next(iter(tar_estranho.casos(b"./usr/x/a"))); r, card = pede("pacotes.instalar", {"nomes": [f"vm-mente-tar-{caso}"]}, resposta="negar")
    check("e a pergunta seguinte diz que não deu para ler, e não oferece o Sempre", cartao(card, "ilegivel") == [f"vm-mente-tar-{caso}"] and card.get("no_always") is True, (r, card))
    # um repositório assinado: instala, e um arquivo trocado depois da assinatura não entra
    raiz(f"echo 'deb [signed-by=/srv/vm-chave.gpg] file:/srv/vm-repo3 ./' > /etc/apt/sources.list.d/vm3.list; {atualiza('vm3.list')}")
    r, card = pede("pacotes.instalar", {"nomes": ["vm-assinado"]}, sempre=True)
    check("de um repositório assinado, instala o que o cartão diz", not r["isError"] and versao("vm-assinado") == "2.0" and cartao(card, "de_fora") == ["vm-assinado (/srv/vm-repo3)"], (r, card))
    pede("pacotes.remover", {"nomes": ["vm-assinado"]}); raiz("cp /srv/vm-repo3/vm-assinado_1.0.deb /srv/vm-repo3/vm-assinado_2.0.deb")
    r = c.call("pacotes.instalar", {"nomes": ["vm-assinado"]})
    check("um pacote trocado depois da assinatura não entra, nem com o Sempre", r["isError"] and versao("vm-assinado") is None, r)
    raiz("rm /etc/apt/sources.list.d/vm3.list")
    raiz("touch /run/vm-falha"); r, card = pede("pacotes.instalar", {"nomes": ["vm-meio"]}); raiz("rm /run/vm-falha")
    check("uma instalação que para no meio é um erro, com o registro que volta atrás", r["isError"] and registro(r) > 0, r)
    r, card = pede("pacotes.instalar", {"nomes": ["vm-oferecea"]})
    check("o que ficou pela metade aparece no cartão antes de terminar", cartao(card, "termina") == ["vm-meio 1.0"] and versao("vm-meio") == "1.0" and card.get("no_always") is True, (r, card))
    # um arquivo de configuração que a pessoa mudou fica como está, e o pacote não fica pela metade
    pede("pacotes.versoes", {"versoes": ["vm-conf=1.0"]}); raiz("echo meu > /etc/vm-conf.conf")
    r, _ = pede("pacotes.versoes", {"versoes": ["vm-conf=2.0"]})
    check("um arquivo de configuração mudado pela pessoa fica, e a atualização termina", not r["isError"] and versao("vm-conf") == "2.0" and open("/etc/vm-conf.conf").read() == "meu\n", r)

    # as listas de pacotes: buscar espera a vez, e o que chega depois da aprovação não entra
    antes = {}
    def busca():
        for _ in range(400):
            if subprocess.run(["pgrep", "-f", "vm-lento.postinst"], capture_output=True).returncode == 0: break
            time.sleep(0.05)
        antes["comecou"] = time.time_ns(); Cliente().call("atualizacoes.verificar", aprovar=True); antes["voltou"] = time.time_ns()
    th = threading.Thread(target=busca); th.start(); r, _ = pede("pacotes.instalar", {"nomes": ["vm-lento"]}); th.join()
    fim = int(open("/run/vm-lento").read()) if os.path.exists("/run/vm-lento") else 0
    check("buscar as listas espera a instalação em curso", not r["isError"] and antes["comecou"] < fim < antes["voltou"], (antes, fim, r))
    pede("pacotes.remover", {"nomes": ["vm-um"]})
    r, card = pede("pacotes.instalar", {"nomes": ["vm-um"]}, lambda: raiz(f"cat /srv/vm-depois/Packages >> /srv/vm-repo/Packages; {atualiza('vm.list')}"))
    check("uma versão que aparece enquanto a pessoa lê não é instalada", r["isError"] and cartao(card, "instala") == ["vm-um 2.0"] and versao("vm-um") is None, (r, card))

    # voltar a um ponto que tinha outro repositório
    raiz(f"echo 'deb [trusted=yes] file:/srv/vm-repo2 ./' > /etc/apt/sources.list.d/vm2.list; {atualiza('vm2.list')}")
    pede("pacotes.instalar", {"nomes": ["vm-fora"]}); r = c.call("pontos.criar", {"descricao": "vm2"}, aprovar=True); ponto2 = (v(r).get("ponto") or {}).get("id", "")
    pede("pacotes.remover", {"nomes": ["vm-fora"]}); raiz("rm /etc/apt/sources.list.d/vm2.list; touch /etc/vm-a-mais")
    r, card = pede("pontos.restaurar", {"id": ponto2}); etc = (card.get("cartao") or {}).get("etc") or {}
    check("voltar a um ponto com outro repositório usa o dele", not r["isError"] and versao("vm-fora") == "1.0" and os.path.exists("/etc/apt/sources.list.d/vm2.list"), (r, card))
    check("e o cartão diz os arquivos do /etc", "/etc/vm-a-mais" in etc.get("apaga", []) and "/etc/apt/sources.list.d/vm2.list" in etc.get("recria", []) and not os.path.exists("/etc/vm-a-mais"), etc)
    volta = v(r).get("registro", 0)
    ok, r = recusa("linha_do_tempo.desfazer_desde", {"desde": desde})
    check("um ponto junto com outras mudanças: recusa antes de perguntar, e nada muda", ok and "in parts" in str(r) and versao("vm-fora") == "1.0", r)
    pede("pacotes.remover", {"nomes": ["vm-fora"]}); raiz("rm /etc/apt/sources.list.d/vm2.list; rm -f /var/lib/apt/lists/*vm-repo2*; echo fica > /etc/vm-a-mais")
    r = c.call("pontos.restaurar", {"id": ponto2, "so_plano": True}, aprovar=True); nao_volta = str(v(r).get("nao_volta"))
    check("uma versão que as listas daqui não têm: o plano diz qual, e que buscar as listas pode trazê-la", "vm-fora:all=1.0" in nao_volta and "package lists on this computer" in nao_volta and "no repository" not in nao_volta, r)
    r, card = pede("pontos.restaurar", {"id": ponto2})
    check("o cartão também, e o resto volta", not r["isError"] and cartao(card, "ficam") == ["vm-fora:all=1.0"] and card.get("no_always") is True and "vm-fora" in str(v(r).get("nao_volta"))
          and versao("vm-fora") is None and not os.path.exists("/etc/vm-a-mais") and os.path.exists("/etc/apt/sources.list.d/vm2.list"), (r, card))
    raiz(atualiza("vm2.list")); r, card = pede("pontos.restaurar", {"id": ponto2})
    check("e, com as listas buscadas de novo depois da volta, ele volta inteiro", not r["isError"] and versao("vm-fora") == "1.0" and not v(r).get("nao_volta") and cartao(card, "ficam") == [], (r, card))
    pede("pacotes.remover", {"nomes": ["vm-fora"]})
    raiz("rm /etc/apt/sources.list.d/vm2.list; dpkg --purge vm-conf"); r = c.call("pontos.criar", {"descricao": "vm4"}, aprovar=True); ponto4 = (v(r).get("ponto") or {}).get("id", "")
    pede("pacotes.instalar", {"nomes": ["vm-conf"]}); raiz("apt-mark hold vm-conf; echo sai > /etc/vm-a-mais")
    ok, r = recusa("pontos.restaurar", {"id": ponto4})
    check("quando o apt recusa os pacotes, a volta é recusada antes de perguntar, diz qual impede, e nada muda", ok and "vm-conf" in str(r) and versao("vm-conf") == "2.0" and os.path.exists("/etc/vm-conf.conf") and os.path.exists("/etc/vm-a-mais"), r)
    raiz("apt-mark unhold vm-conf; echo fica > /etc/vm-a-mais")
    # um pacote que cria um grupo e o dá a um arquivo no dpkg: sem o grupo, uma linha dessas para o dpkg inteiro
    def dpkg_anda(): return subprocess.run(["grep", "-c", "vmgrupo", "/var/lib/dpkg/statoverride"], capture_output=True, text=True).stdout.strip(), raiz("dpkg -i /srv/vm-repo/vm-oferecea_1.0.deb && echo ANDA").get("saida", "").strip().endswith("ANDA"), subprocess.run(["getent", "group", "vmgrupo"], capture_output=True).returncode == 0
    r = c.call("pontos.criar", {"descricao": "vm5"}, aprovar=True); ponto5 = (v(r).get("ponto") or {}).get("id", "")
    pede("pacotes.instalar", {"nomes": ["vm-grupo"]}); antes = dpkg_anda(); r, card = pede("pontos.restaurar", {"id": ponto5}); depois = dpkg_anda()
    check("voltar a antes de um pacote que criou um grupo não deixa o dpkg parado", antes == ("1", True, True) and not r["isError"] and versao("vm-grupo") is None and depois == ("0", True, False), (r, antes, depois))
    r, card = pede("linha_do_tempo.desfazer", {"id": v(r).get("registro", 0)}); depois = dpkg_anda()
    check("e desfazer essa volta traz o pacote, o grupo e a linha do dpkg", not r["isError"] and versao("vm-grupo") == "1.0" and depois == ("1", True, True), (r, depois))
    # o mesmo pacote, trazido pela versão nova de um cuja versão antiga não está nas listas: sem ele nada volta
    raiz(f"dpkg --purge vm-grupo; dpkg-statoverride --remove /usr/share/vm-g/a; groupdel vmgrupo; echo 'deb [trusted=yes] file:/srv/vm-repo2 ./' > /etc/apt/sources.list.d/vm2.list; {atualiza('vm2.list')}")
    pede("pacotes.versoes", {"versoes": ["vm-meta=1.0"]}); r = c.call("pontos.criar", {"descricao": "vm6"}, aprovar=True); ponto6 = (v(r).get("ponto") or {}).get("id", "")
    raiz("rm /etc/apt/sources.list.d/vm2.list; rm -f /var/lib/apt/lists/*vm-repo2*"); pede("pacotes.versoes", {"versoes": ["vm-meta=2.0"]})
    check("(o vm-grupo veio com o vm-meta)", versao("vm-meta") == "2.0" and versao("vm-grupo") == "1.0")
    ok, r = recusa("pontos.restaurar", {"id": ponto6}); depois = dpkg_anda()
    check("um pacote que o ponto não tinha e não pode sair: recusa antes de perguntar, dizendo quem impede, e nada muda", ok and "vm-meta:all=1.0" in str(r) and versao("vm-grupo") == "1.0" and depois == ("1", True, True)
          and not os.path.exists("/etc/apt/sources.list.d/vm2.list"), (r, depois))
    # e um que falha no meio
    pede("pacotes.remover", {"nomes": ["vm-meio"]}); pede("pacotes.instalar", {"nomes": ["vm-ofereceb"]})
    pede("pacotes.instalar", {"nomes": ["vm-meio"]}); r = c.call("pontos.criar", {"descricao": "vm3"}, aprovar=True); ponto3 = (v(r).get("ponto") or {}).get("id", "")
    pede("pacotes.remover", {"nomes": ["vm-meio"]}); raiz("touch /run/vm-falha; echo depois > /etc/vm-a-mais")
    r, card = pede("pontos.restaurar", {"id": ponto3}); raiz("rm -f /run/vm-falha")
    check("se um passo falha, o /etc volta a ser o de antes e o erro diz como voltar atrás", r["isError"] and registro(r) > 0 and open("/etc/vm-a-mais").read() == "depois\n", r)
    r, card = pede("linha_do_tempo.desfazer", {"id": registro(r)})
    check("e o registro dele desfaz o que ficou feito", not r["isError"] and versao("vm-meio") is None and open("/etc/vm-a-mais").read() == "depois\n", (r, card))
    sobra = raiz("ls -d /var/lib/kalango/apt-*/ /var/lib/kalango/restaurando/* 2>/dev/null").get("saida", "?")
    check("a simulação não deixa arquivos", sobra.strip() == "", sobra)

def identifica_pelo_cgroup():
    """Como root: um processo da pessoa posto no cgroup dos agentes é reconhecido como agente pelo kalangod."""
    g = "/sys/fs/cgroup/kalango.slice/kalango-agentes.slice/vm-quem"; os.makedirs(g, exist_ok=True)
    def entra(): open(f"{g}/cgroup.procs", "w").write("0"); os.setgroups([]); os.setgid(1000); os.setuid(1000)
    de_fora = subprocess.run([K, "quem"], preexec_fn=lambda: (os.setgroups([]), os.setgid(1000), os.setuid(1000)), capture_output=True, text=True)
    r = subprocess.run([K, "quem"], preexec_fn=entra, capture_output=True, text=True)
    check("um processo é identificado pelo cgroup como agente nativo, e só por ele", '"regra": "agentes-nativos"' in r.stdout and '"regra"' in de_fora.stdout and "agentes-nativos" not in de_fora.stdout, (r.stdout, r.stderr, de_fora.stdout))
    os.rmdir(g)

def parte_sistema(c):
    identifica_pelo_cgroup()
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
