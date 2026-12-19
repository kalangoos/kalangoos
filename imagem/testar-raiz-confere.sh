#!/bin/bash
# The check of the root filesystem of packages (imagem/raiz-confere.sh) with small archives: a whole one, and the ways one
# was, or could be, damaged.
set -u
cd "$(dirname "$0")/.." || exit 1
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
falhas=0
expect() {  # ok|refused <what> <archive>
  if imagem/raiz-confere.sh "$3" > "$T/out" 2>&1; then r=ok; else r=refused; fi
  if [ "$r" = "$1" ]; then echo "ok    $2: $(head -1 "$T/out" | sed "s#$T/##g")"; else echo "FALHOU $2 ($r): $(head -1 "$T/out")"; falhas=$((falhas + 1)); fi
}
pack() { tar --numeric-owner --format=pax -cf "$1" -C "$T/r" .; }
mkdir -p "$T/r/var/lib/dpkg/info" "$T/r/usr/bin"
printf 'Package: um\nStatus: install ok installed\n\nPackage: dois\nStatus: install ok installed\n\nPackage: tres\nStatus: deinstall ok config-files\n' > "$T/r/var/lib/dpkg/status"
echo /usr/bin/um > "$T/r/var/lib/dpkg/info/um.list"; echo /usr/bin/dois > "$T/r/var/lib/dpkg/info/dois:amd64.list"
for i in $(seq 1 60); do head -c 3000 /dev/urandom > "$T/r/usr/bin/f$i"; done
pack "$T/boa.tar"; expect ok "uma raiz inteira" "$T/boa.tar"
# (a whole block missing in the middle is what "tar --delete" left behind)
N=$(($(stat -c %s "$T/boa.tar") / 1024))
{ head -c $((N * 512)) "$T/boa.tar"; tail -c +$((N * 512 + 513)) "$T/boa.tar"; } > "$T/meio.tar"; expect refused "um bloco a menos no meio" "$T/meio.tar"
head -c $((N * 512 + 100)) "$T/boa.tar" > "$T/cortada.tar"; expect refused "cortada" "$T/cortada.tar"
: > "$T/vazia.tar"; expect refused "vazia" "$T/vazia.tar"
expect refused "nenhum arquivo" "$T/nao-existe.tar"
rm "$T/r/var/lib/dpkg/info/dois:amd64.list"; pack "$T/falta.tar"; expect refused "um pacote sem os seus arquivos" "$T/falta.tar"
echo x > "$T/r/var/lib/dpkg/info/dois.list"
python3 - "$T" <<'P'
import sys, tarfile
t = tarfile.open(sys.argv[1] + '/no.tar', 'w')
i = tarfile.TarInfo('./dev/null'); i.type = tarfile.CHRTYPE; i.devmajor, i.devminor = 1, 3
t.addfile(i); t.add(sys.argv[1] + '/r', '.'); t.close()
P
expect refused "com nós de dispositivo" "$T/no.tar"
rm -r "$T/r/var"; pack "$T/sem.tar"; expect refused "sem o dpkg" "$T/sem.tar"
[ "$falhas" = 0 ] || { echo "$falhas falharam"; exit 1; }
