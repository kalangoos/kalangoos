#!/bin/bash
# KalangoOS · the root filesystem of Ubuntu packages (raiz.tar, stage 1 of imagem/construir.sh) is whole. The SHA-256 of its
# manifest says only that the file is the one that was saved: an archive that was already damaged when it was written passes
# it, and the ISO finds out much later, or leaves out files without a word.
#
#   imagem/raiz-confere.sh <raiz.tar>
#
# Exits 0 when the archive can be read to its end, has no device node (they cannot be made again without root) and holds the
# files of every package it says is installed; says why and exits 1 otherwise.
set -uo pipefail
export LC_ALL=C
TAR=${1:?raiz.tar}
no() { echo "raiz de pacotes $TAR: $*" >&2; exit 1; }
[ -s "$TAR" ] || no "não existe ou está vazia"
t=$(mktemp -d) || exit 1
trap 'rm -rf "$t"' EXIT
tar --numeric-owner -tvf "$TAR" > "$t/lista" 2> "$t/erros" || no "danificada: $(head -1 "$t/erros")"
node=$(awk '$1 ~ /^[cb]/ {print $6; exit}' "$t/lista")
[ -z "$node" ] || no "tem nós de dispositivo ($node)"
tar -xOf "$TAR" ./var/lib/dpkg/status > "$t/status" 2> /dev/null || no "sem a lista de pacotes do dpkg"
# (the list of files of each package is named after it, with the architecture when the package exists for several at once)
awk '/^Package: /{p=$2} /^Status: .* installed$/{print p}' "$t/status" | sort -u > "$t/instalados"
sed -nE 's#^.* \./var/lib/dpkg/info/([^/: ]+)(:[a-z0-9]+)?\.list$#\1#p' "$t/lista" | sort -u > "$t/com-arquivos"
[ -s "$t/instalados" ] || no "nenhum pacote instalado"
missing=$(comm -23 "$t/instalados" "$t/com-arquivos" | head -3 | tr '\n' ' ')
[ -z "$missing" ] || no "faltam os arquivos de pacotes instalados: $missing"
echo "raiz de pacotes: $(wc -l < "$t/lista") arquivos, $(wc -l < "$t/instalados") pacotes, inteira"
