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
  echo "Do binário com o SHA-256 $(sha256sum < "$T/camada/usr/lib/kalango/remote/cloudflared" | cut -d' ' -f1)" > "$T/app/target/release/LICENCAS-cloudflared.txt"
  echo "texto da zlib" > "$T/app/target/release/LICENCAS-C.txt"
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
N="e as dos módulos em Go e das bibliotecas em C"; ok eval 'grep -q SHA-256 "$T/camada/doc/TERCEIROS-cloudflared.txt" && grep -q "texto da zlib" "$T/camada/doc/TERCEIROS-C.txt"'
app; rm "$T/app/LICENCE"; g commit -qam b; touch "$T/app/target/release/app"; N="sem licença: recusa, e fora da publicável avisa"; ok refused "sem o texto da licença"
app; : > "$T/app/LICENCE"; g commit -qam b; touch "$T/app/target/release/app"; N="licença vazia: recusa"; ok refused "sem o texto da licença"
app; rm "$T/app/target/release/DEPENDENCIAS.txt"; N="sem a lista de crates: recusa"; ok refused "sem a lista de dependências"
app; rm -rf "$T/app/.git"; N="sem o commit: recusa"; ok refused "não sei de que commit"
app; sed -i '/url/d' "$T/app/.gitmodules"; g commit -qam b; touch "$T/app/target/release/app"; N="submódulo sem endereço: recusa"; ok refused "submódulo"
app; echo outro > "$T/camada/usr/lib/kalango/remote/cloudflared"; N="outro cloudflared: recusa"; ok refused "cloudflared não é o que"
app; g commit -q --allow-empty -m b; touch -d '2001-01-01' "$T/app/target/release/app"; N="binário mais antigo que o commit: recusa"; ok refused "mais antigo"
app; g rm -q --cached libs/x; g commit -qm b; touch "$T/app/target/release/app"; N="submódulo sem commit: recusa"; ok refused "submódulo"
# (the host may have the package, and its licence: not here)
app; rm "$T/app/target/release/LICENCA-libvpx.txt"; export VPX_SISTEMA="$T/nada"; N="sem a licença da libvpx: recusa"; ok refused "falta a licença da libvpx"; unset VPX_SISTEMA
app; export APACHE="$T/nada"; N="sem o texto da Apache-2.0: recusa"; ok refused "falta o texto da Apache-2.0"; unset APACHE
app; rm "$T/app/target/release/LICENCAS-cloudflared.txt"; N="sem as licenças dos módulos do cloudflared: recusa"; ok refused "licenças dos módulos"
app; echo "Do binário com o SHA-256 de outro" > "$T/app/target/release/LICENCAS-cloudflared.txt"; N="com as de outro cloudflared: recusa"; ok refused "licenças dos módulos"
app; : > "$T/app/target/release/LICENCAS-C.txt"; N="sem as licenças das bibliotecas em C: recusa"; ok refused "bibliotecas em C"
app; echo "xyz 2.0 (sem licença declarada)" >> "$T/app/target/release/DEPENDENCIAS.txt"; N="uma crate sem licença: recusa, dizendo qual"; ok refused "xyz 2.0"

# the texts of the Go modules, with a stand-in for go (the real one needs the network: KALANGO_REDE=1, below)
mkdir -p "$T/bin" "$T/goroot" "$T/m/a" "$T/m/b"; echo "licença do Go" > "$T/goroot/LICENSE"; echo "licença de a" > "$T/m/a/LICENSE.md"; echo "licença de b" > "$T/m/b/COPYING"
cat > "$T/bin/go" <<'GO'
#!/bin/bash
case $1 in
  env) echo "$FAKE/goroot" ;;
  mod) for m in "${@:4}"; do n=${m%%@*}; printf '{"Path":"%s","Version":"%s","Sum":"h1:%s","Dir":"%s"}\n' "$n" "${m#*@}" "$n" "$FAKE/m/$n"; done ;;
esac
GO
chmod +x "$T/bin/go"
lista() { printf 'x: go1.2\n\tpath\tx\n\tdep\ta\tv1\th1:a\n\tdep\tvelho\tv1\n\t=>\tb\tv2\t%s\n' "${1:-h1:b}" > "$T/lista"; }
go_texts() { FAKE=$T PATH="$T/bin:$PATH" imagem/licencas-go.sh --lista "$T/lista" > "$T/log" 2>&1; }
lista; N="cada módulo do Go sai com o texto dele (o substituto, no lugar do substituído)"
ok eval 'go_texts && grep -q "^a@v1" "$T/log" && grep -q "licença de a" "$T/log" && grep -q "^b@v2" "$T/log" && grep -q "licença de b" "$T/log" && grep -q "licença do Go" "$T/log" && ! grep -q velho "$T/log"'
lista h1:outra; N="um módulo com outra soma: recusa"; ok eval '! go_texts && grep -q "b@v2: não veio com a soma" "$T/log"'
lista; mv "$T/m/b/COPYING" "$T/m/b/NOTICE"; N="um módulo sem licença: recusa"; ok eval '! go_texts && grep -q "b@v2: sem o texto" "$T/log"'
if [ "${KALANGO_REDE:-0}" = 1 ]; then
  N="os módulos do cloudflared que vai na ISO (imagem/licencas/cloudflared.modulos), baixados de verdade"
  ok eval 'imagem/licencas-go.sh --lista imagem/licencas/cloudflared.modulos > "$T/log" 2>&1 && [ "$(grep -c "@v" "$T/log")" -ge 60 ]'
  echo "      $(grep -c "@v" "$T/log") módulos, $(wc -c < "$T/log") bytes de textos"
fi

# the C libraries inside crates
mkdir -p "$T/c/app/src" "$T/c/zlibby/src" "$T/c/zlibby/c"; echo "int x;" > "$T/c/zlibby/c/x.c"; : > "$T/c/zlibby/src/lib.rs"; echo "fn main() {}" > "$T/c/app/src/main.rs"
printf '[package]\nname = "zlibby"\nversion = "1.0.0"\nedition = "2021"\nlicense = "MIT"\n' > "$T/c/zlibby/Cargo.toml"; git init -q "$T/c/zlibby"
crate() {
  git -C "$T/c/zlibby" add -A; git -C "$T/c/zlibby" -c user.name=t -c user.email=t@example.invalid commit -q -m a
  printf '[package]\nname = "app"\nversion = "1.0.0"\nedition = "2021"\n[dependencies]\nzlibby = { git = "file://%s" }\n[workspace]\n' "$T/c/zlibby" > "$T/c/app/Cargo.toml"
  rm -f "$T/c/app/Cargo.lock"; (cd "$T/c/app" && CARGO_HOME=$T/c/home cargo fetch -q) > "$T/log" 2>&1
}
c_texts() { CARGO_HOME=$T/c/home imagem/licencas-c.sh "$T/c/app" > "$T/log" 2>&1; }
if command -v cargo > /dev/null; then
  crate; N="uma biblioteca em C sem texto de licença: recusa, dizendo qual"; ok eval '! c_texts && grep -q "zlibby 1.0.0" "$T/log"'
  echo "licença da zlibby em C" > "$T/c/zlibby/c/LICENSE"; crate; N="com o texto junto do fonte: vai"; ok eval 'c_texts && grep -q "licença da zlibby em C" "$T/log"'
fi
if [ $fails = 0 ]; then echo "inventario: tudo certo"; else echo "inventario: $fails falha(s)"; exit 1; fi
