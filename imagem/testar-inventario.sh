#!/bin/bash
# KalangoOS · o que imagem/construir.sh deixa na imagem de cada app de outro repositório (licença, crates, commit, oferta do
# código-fonte, licenças do que vai junto), em repositórios inventados: com tudo, aceita; na ISO publicável, cada coisa que
# falta é recusada; fora dela, é aviso.
#
#   imagem/testar-inventario.sh
set -uo pipefail
cd "$(dirname "$0")/.."
T=$(mktemp -d); trap 'rm -rf "$T"' EXIT
export GIT_CONFIG_GLOBAL=/dev/null GIT_CONFIG_SYSTEM=/dev/null
# the functions, out of the script that has them
{ echo 'd() { install -d "$C/$1"; }'; for f in aviso_ou_erro inventario oferta submodulos terceiros_do_remote; do sed -n "/^$f() {/,/^}/p" imagem/construir.sh; done; } > "$T/funcoes.sh"
for f in aviso_ou_erro inventario oferta submodulos terceiros_do_remote; do grep -q "^$f() {" "$T/funcoes.sh" || { echo "FALHOU não achei a função $f em construir.sh"; exit 1; }; done
fails=0
g() { git -C "$T/app" -c user.name=t -c user.email=t@example.invalid "$@"; }
app() {  # a complete app, with a submodule
  rm -rf "$T/app" "$T/camada"; mkdir -p "$T/app/target/release" "$T/app/kalangoos/scripts" "$T/camada/usr/lib/kalango/remote"
  echo target > "$T/app/.gitignore"; echo "texto da licença" > "$T/app/LICENCE"
  echo cloudflared > "$T/camada/usr/lib/kalango/remote/cloudflared"
  printf 'VERSAO=1.2.3\nSHA=%s\n' "$(sha256sum < "$T/camada/usr/lib/kalango/remote/cloudflared" | cut -d' ' -f1)" > "$T/app/kalangoos/scripts/cloudflared.sh"
  printf '[submodule "libs/x"]\n\tpath = libs/x\n\turl = https://example.invalid/x\n' > "$T/app/.gitmodules"
  git init -q "$T/app"; g add -A
  g update-index --add --cacheinfo 160000,1111111111111111111111111111111111111111,libs/x
  mkdir -p "$T/app/libs/x"   # (what a checkout without the submodules leaves)
  g commit -q -m a; HEAD=$(g rev-parse HEAD)
  echo "abc 1.0 MIT" > "$T/app/target/release/DEPENDENCIAS.txt"; echo "licença da vpx" > "$T/app/target/release/LICENCA-libvpx.txt"
  touch "$T/app/target/release/app"
}
run() {  # run PUBLICAVEL
  C=$T/camada PUBLICAVEL=$1 T=$T bash -euo pipefail -c '. "$T/funcoes.sh"
    inventario "$T/app" doc "$T/app/target/release/app"; oferta "$T/app" doc "Um App" AGPL-3.0-only dono/app; terceiros_do_remote "$T/app" doc' > "$T/log" 2>&1
}
ok() { if "$@"; then echo "ok    $N"; else echo "FALHOU $N"; sed 's/^/        /' "$T/log"; fails=$((fails + 1)); fi; }
refused() { ! run 1 && grep -q "recusado" "$T/log" && grep -q -- "$1" "$T/log" && run 0 && ! grep -q recusado "$T/log"; }

app; N="com tudo, a ISO publicável aceita"; ok run 1
N="a licença escrita LICENCE vai como LICENSE"; ok cmp -s "$T/app/LICENCE" "$T/camada/doc/LICENSE"
N="a oferta tem o endereço e o commit do app"; ok grep -q "https://github.com/dono/app  commit $HEAD" "$T/camada/doc/FONTE.txt"
N="e os do submódulo"; ok grep -q "libs/x  https://example.invalid/x  commit 1111111111111111111111111111111111111111" "$T/camada/doc/FONTE.txt"
N="o cloudflared com a versão e a licença, e a da libvpx"; ok eval 'grep -q "cloudflared 1.2.3" "$T/camada/doc/TERCEIROS.txt" && grep -q "Apache License" "$T/camada/doc/TERCEIROS.txt" && grep -q "licença da vpx" "$T/camada/doc/TERCEIROS.txt"'
app; rm "$T/app/LICENCE"; g commit -qam b; touch "$T/app/target/release/app"; N="sem licença: recusa, e fora da publicável avisa"; ok refused "sem o texto da licença"
app; : > "$T/app/LICENCE"; g commit -qam b; touch "$T/app/target/release/app"; N="licença vazia: recusa"; ok refused "sem o texto da licença"
app; rm "$T/app/target/release/DEPENDENCIAS.txt"; N="sem a lista de crates: recusa"; ok refused "sem a lista de dependências"
app; rm -rf "$T/app/.git"; N="sem o commit: recusa"; ok refused "não sei de que commit"
app; sed -i '/url/d' "$T/app/.gitmodules"; g commit -qam b; touch "$T/app/target/release/app"; N="submódulo sem endereço: recusa"; ok refused "submódulo"
app; echo outro > "$T/camada/usr/lib/kalango/remote/cloudflared"; N="outro cloudflared: recusa"; ok refused "cloudflared não é o que"
app; g commit -q --allow-empty -m b; touch -d '2001-01-01' "$T/app/target/release/app"; N="binário mais antigo que o commit: recusa"; ok refused "mais antigo"
if [ $fails = 0 ]; then echo "inventario: tudo certo"; else echo "inventario: $fails falha(s)"; exit 1; fi
