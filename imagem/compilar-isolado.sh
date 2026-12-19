#!/bin/bash
# KalangoOS · compila um programa em Rust isolado da máquina: para o job que tem um segredo (a chave do App que lê o
# repositório privado) e compila código de terceiros. O build.rs e as macros das crates rodam durante a compilação, com
# os poderes de quem compila; na máquina da CI isso seria o usuário do runner, com sudo sem senha, o docker e a memória
# do processo que guarda os segredos.
#
#   imagem/compilar-isolado.sh PASTA-DO-FONTE PACOTE SAIDA      (o binário de PACOTE fica em SAIDA; o registro do
#                                                                compilador sai por aqui: redirecione)
#
# Duas camadas. Uma conta só para isto, sem sudo, sem grupos e sem casa (outro uid: não lê a memória nem os arquivos do
# runner). E, nela, o bubblewrap: sem rede, com os próprios processos, e do disco só o /usr, o compilador e uma cópia do
# fonte. As crates são baixadas antes, por quem chama: baixar não executa nada delas.
# Precisa de: sudo sem senha (só para criar a conta e entregar a pasta a ela), bubblewrap, cargo.
# O teste que tenta escapar: imagem/testar-compilar-isolado.sh.
set -euo pipefail
[ $# = 3 ] || { echo "uso: compilar-isolado.sh PASTA-DO-FONTE PACOTE SAIDA" >&2; exit 2; }
SRC=$(realpath "$1"); PACKAGE=$2; OUT=$(realpath -m "$3")
ACCOUNT=kalango-compila
BASE=$(mktemp -d "${KALANGO_ISOLADO_TMP:-/var/tmp}/kalango-isolado.XXXXXXXX")
trap 'cd /; sudo -n rm -rf "$BASE"' EXIT
chmod 711 "$BASE"

getent passwd "$ACCOUNT" > /dev/null || sudo -n /usr/sbin/useradd --system --user-group --no-create-home --home-dir /nonexistent --shell /usr/sbin/nologin "$ACCOUNT"
[ "$(id -G "$ACCOUNT" | wc -w)" = 1 ] || { echo "a conta $ACCOUNT tem outros grupos: $(id -Gn "$ACCOUNT")" >&2; exit 1; }
if sudo -n -u "$ACCOUNT" sudo -n true 2> /dev/null; then echo "a conta $ACCOUNT tem sudo" >&2; exit 1; fi

# the crates, with the network and before anything of theirs runs; the compiler itself (the caller's home is closed to
# the account); a copy of the source, so that nothing the build does reaches the caller's
(cd "$SRC" && CARGO_HOME="$BASE/cargo" cargo fetch --locked --target x86_64-unknown-linux-gnu)
cp -a "$(cd "$SRC" && rustc --print sysroot)" "$BASE/rust"
mkdir "$BASE/fonte" "$BASE/alvo"
tar -C "$SRC" --exclude=./target --exclude=./.git -cf - . | tar -C "$BASE/fonte" -xf -
sudo -n chown -R "$ACCOUNT:$ACCOUNT" "$BASE/cargo" "$BASE/fonte" "$BASE/alvo"
sudo -n chmod 700 "$BASE/cargo" "$BASE/fonte" "$BASE/alvo"

box() {
  (cd / && exec sudo -n -u "$ACCOUNT" /usr/bin/env -i /usr/bin/bwrap \
    --unshare-all --unshare-user --disable-userns --die-with-parent --new-session --cap-drop ALL --hostname isolado \
    --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/sbin /sbin --symlink usr/lib /lib --symlink usr/lib64 /lib64 \
    --ro-bind-try /etc/alternatives /etc/alternatives --ro-bind-try /etc/ld.so.cache /etc/ld.so.cache \
    --proc /proc --dev /dev --tmpfs /tmp \
    --ro-bind "$BASE/rust" /rust --bind "$BASE/cargo" /cargo --bind "$BASE/fonte" /fonte --bind "$BASE/alvo" /alvo \
    --setenv PATH /rust/bin:/usr/bin --setenv HOME /tmp --setenv CARGO_HOME /cargo --setenv CARGO_TARGET_DIR /alvo \
    --setenv CARGO_NET_OFFLINE true --setenv CARGO_INCREMENTAL 0 --setenv LC_ALL C.UTF-8 \
    --chdir /fonte -- "$@" < /dev/null)
}
box cargo build --release --locked --offline -p "$PACKAGE"
# (read from inside too: a link left in the place of the binary reaches only what the box has)
box cat "/alvo/release/$PACKAGE" > "$OUT.parcial"
[ "$(head -c 4 "$OUT.parcial" | tail -c 3)" = ELF ] || { rm -f "$OUT.parcial"; echo "a compilação não deixou um programa em release/$PACKAGE" >&2; exit 1; }
chmod 755 "$OUT.parcial"
mv -f "$OUT.parcial" "$OUT"
