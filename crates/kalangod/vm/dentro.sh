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
# um cofre de arquivo do usuário (a guarda precisa protegê-lo de agentes)
mkdir -p /home/home/.local/share/kalango && echo '{"x":"segredo"}' > /home/home/.local/share/kalango/cofre.json && chown -R 1000:1000 /home/home/.local/share/kalango && chmod 600 /home/home/.local/share/kalango/cofre.json
# para parte_pastas: um disco de "outro sistema" (um arquivo, um dispositivo e uma pasta que é um link para fora do disco),
# pastas do root que nada pode mudar, um VirtualDesk de mentira (só grava o arquivo pedido) e o navegador dos agentes
mkdir -p /etc/vm-prova-importar /etc/vm-prova-copias /etc/vm-prova-segredo /home/home/vm-disco/etc /home/home/vm-disco/home/ana/Documentos/sub /home/home/casa
echo segredo > /etc/vm-prova-segredo/segredo.txt; chmod 700 /etc/vm-prova-segredo
echo 'NAME="Outro"' > /home/home/vm-disco/etc/os-release; echo carta > /home/home/vm-disco/home/ana/Documentos/sub/carta.txt
mknod /home/home/vm-disco/home/ana/Documentos/disco b 7 0; ln -s /etc/vm-prova-segredo /home/home/vm-disco/home/ana/Imagens
chown 1000:1000 /home/home/casa
cat > /usr/bin/kalango-virtualdesk <<'VD'
#!/usr/bin/python3 -I
import json, sys
if sys.argv[2] == "vm.copiar_arquivo": open(json.loads(sys.argv[3])["para"], "w").write("copiado")
print(json.dumps({"pedir": False, "valor": {}, "resumo": "copiado"}))
VD
chmod 755 /usr/bin/kalango-virtualdesk
MOLI="${MOLI:-$D/../../../poc/.deps/moli/moli}"; [ -f "$MOLI" ] || MOLI=/usr/bin/true
export KALANGOD_IMPORTAR_RAIZ=/home/home/vm-disco KALANGOD_MOLI="$MOLI"
"$K" servir --config /etc/kalango/kalangod.toml > /tmp/kalangod.log 2>&1 &
for i in $(seq 100); do [ -S /run/kalango/mcp.sock ] && break; sleep 0.1; done
sleep 1
echo "--- kalangod:"; head -5 /tmp/kalangod.log
# referência: fora do cgroup dos agentes, root lê /etc/shadow normalmente
head -c 4 /etc/shadow >/dev/null && echo "root fora dos agentes lê /etc/shadow: sim"
KALANGOD="$K" python3 -I "$D/testes.py"
rc=$?
echo "--- últimas linhas do kalangod:"; tail -5 /tmp/kalangod.log
exit $rc
