#!/bin/bash
# Roda dentro da VM, como root, sobre a camada descartável. Sobe o kalangod como serviço do sistema e testa
# como um agente (uid 1000) e como root.
set -u
D=$(dirname "$(realpath "$0")")
K=$(realpath "$D/../../../target/release/kalangod")
export PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin LC_ALL=C
mkdir -p /etc/kalango /var/lib/kalango
sed -e 's/^approval_requires_tty = true/approval_requires_tty = false/' "$D/../dist/kalangod.toml" > /etc/kalango/kalangod.toml
# os testes de limites usam valores pequenos
sed -i 's/^memoria_mb = .*/memoria_mb = 512/; s/^tempo_s = .*/tempo_s = 60/' /etc/kalango/kalangod.toml
modprobe loop 2>/dev/null; modprobe btrfs 2>/dev/null
# (o /dev desta VM é só o do kernel; as tarefas montam um /dev/shm delas em cima do do sistema)
mkdir -p /dev/shm && mount -t tmpfs tmpfs /dev/shm
# um cofre de arquivo do usuário (a guarda precisa protegê-lo de agentes). (Sem -R: com modelos na pasta, trocar o dono deles
# copiaria gigabytes para a camada em memória, até encher)
mkdir -p /home/home/.local/share/kalango && echo '{"x":"segredo"}' > /home/home/.local/share/kalango/cofre.json && chown 1000:1000 /home/home/.local/share/kalango /home/home/.local/share/kalango/cofre.json && chmod 600 /home/home/.local/share/kalango/cofre.json
# para parte_pastas: um disco de outro sistema (com um arquivo, um dispositivo e uma pasta que é um link para fora do disco),
# pastas do root que nada pode mudar, um VirtualDesk de mentira (só grava o arquivo pedido) e o navegador dos agentes, quando há um
mkdir -p /etc/vm-prova-importar /etc/vm-prova-copias /etc/vm-prova-segredo /home/home/vm-disco/etc /home/home/vm-disco/home/ana/Documentos/sub
echo segredo > /etc/vm-prova-segredo/segredo.txt; chmod 700 /etc/vm-prova-segredo
echo 'NAME="Outro"' > /home/home/vm-disco/etc/os-release; echo carta > /home/home/vm-disco/home/ana/Documentos/sub/carta.txt
mknod /home/home/vm-disco/home/ana/Documentos/disco b 7 0; ln -s /etc/vm-prova-segredo /home/home/vm-disco/home/ana/Imagens
mkdir -p /home/home/vm-disco/home/bia/Documentos; truncate -s 700M /home/home/vm-disco/home/bia/Documentos/grande; echo x > /home/home/vm-disco/home/ana/Documentos/fila.txt
# (o que uma versão antiga deixou em pastas da pessoa: do root, só dele)
for n in importar vm-copias; do install -d -o 1000 -g 1000 /home/home/.local/state /home/home/.local/state/kalango "/home/home/.local/state/kalango/$n"; install -d -m 700 "/home/home/.local/state/kalango/$n/123-1"; echo x > "/home/home/.local/state/kalango/$n/123-1/resto"; done
# (para o web.ler ler uma página desta máquina)
echo 'web_local = true' | cat - /etc/kalango/kalangod.toml > /run/k.toml && cp /run/k.toml /etc/kalango/kalangod.toml
truncate -s 5G /run/vm-disco.img; echo ',,L' | sfdisk -q /run/vm-disco.img
L=$(losetup -fP --show /run/vm-disco.img); export VM_DISCO="${L}p1"; mkfs.ext4 -q -E lazy_itable_init=1,lazy_journal_init=1 -d /home/home/vm-disco "$VM_DISCO"
# (sem udev na VM, o lsblk não diz o tipo do disco: a nota que o udev deixaria)
mkdir -p /run/udev/data; printf 'I:1\nE:ID_FS_TYPE=ext4\n' > "/run/udev/data/b$(stat -c '%Hr:%Lr' "$VM_DISCO")"
cat > /usr/bin/kalango-virtualdesk <<'VD'
#!/usr/bin/python3 -I
import json, sys
if sys.argv[2] == "vm.copiar_arquivo":
    para = json.loads(sys.argv[3])["para"]
    if "lenta" in para: import time; time.sleep(2)
    open(para, "w").write("copiado")
print(json.dumps({"pedir": False, "valor": {}, "resumo": "copiado"}))
VD
chmod 755 /usr/bin/kalango-virtualdesk
# (o navegador, num lugar em que só o root grava: uma variável não o diz a um serviço do root)
MOLI="${MOLI:-$D/../../../poc/.deps/moli/moli}"; if [ -f "$MOLI" ]; then install -m 755 "$MOLI" /usr/local/bin/moli; export VM_MOLI=1; fi
# (uma volta a um ponto que o kalangod de antes não chegou a terminar)
mkdir -p /var/lib/kalango/restaurando/p-vm/etc
echo '{"ponto":"p-vm","anterior":"p-antes","pedido":{"uid":1000,"pid":1,"quem":"vm"}}' > /var/lib/kalango/restauracao-em-andamento.json
# (como quem o subisse do terminal da pessoa, na pasta dela: nada disto pode chegar ao que o kalangod roda como root)
cd /home/home
PATH="/home/home/.local/bin:$PATH" HOME=/home/home GI_TYPELIB_PATH=/home/home/tl PYTHONPATH=/home/home/py \
  KALANGO_FLATPAK=/home/home/vm-flatpak KALANGOD_MOLI=/home/home/vm-moli KALANGO_QUALQUER=/home/home/vm-x "$K" servir --config /etc/kalango/kalangod.toml > /tmp/kalangod.log 2>&1 &
cd /
for i in $(seq 100); do [ -S /run/kalango/mcp.sock ] && break; sleep 0.1; done
sleep 1
echo "--- kalangod:"; head -5 /tmp/kalangod.log
# referência: fora do cgroup dos agentes, root lê /etc/shadow normalmente
head -c 4 /etc/shadow >/dev/null && echo "root fora dos agentes lê /etc/shadow: sim"
KALANGOD="$K" python3 -I "$D/testes.py"
rc=$?
echo "--- últimas linhas do kalangod:"; tail -5 /tmp/kalangod.log
exit $rc
