#!/bin/bash
# KalangoOS · imagem/fonte-privado.sh contra uma API de mentira e um repositório local que pede a senha: baixa, revoga
# sempre, e a chave e o token não ficam em arquivo, no registro (fora das máscaras) nem no ambiente dos programas chamados.
# Chaves e tokens inventados aqui; nada sai da máquina.
#
#   imagem/testar-fonte-privado.sh
set -euo pipefail
cd "$(dirname "$0")/.."
T=$(mktemp -d); SERVER_PID=
trap '[ -z "$SERVER_PID" ] || kill "$SERVER_PID"; rm -rf "$T"' EXIT
openssl genrsa -out "$T/chave.pem" 2048 2> /dev/null; openssl rsa -in "$T/chave.pem" -pubout -out "$T/publica.pem" 2> /dev/null
openssl genrsa -out "$T/outra.pem" 2048 2> /dev/null
git init -q "$T/fonte"; echo conteudo > "$T/fonte/a.txt"
git -C "$T/fonte" add a.txt; git -C "$T/fonte" -c user.name=t -c user.email=t@example.invalid commit -q -m "titulo-que-nao-sai"
C=$(git -C "$T/fonte" rev-parse HEAD); mkdir "$T/git"; git clone -q --bare "$T/fonte" "$T/git/fonte"; git -C "$T/git/fonte" config uploadpack.allowAnySHA1InWant true
cat > "$T/api.py" <<'PY'
import base64, http.server, json, os, subprocess, sys, time
T = sys.argv[1]
class H(http.server.BaseHTTPRequestHandler):
    def log_message(self, *a): pass
    def note(self, t): open(f"{T}/chamadas", "a").write(t + "\n")
    def answer(self, code, body=b"", head=()):
        self.send_response(code)
        for k, v in head: self.send_header(k, v)
        self.send_header("Content-Length", str(len(body))); self.end_headers(); self.wfile.write(body)
    def jwt(self):
        h, _, s = self.headers["Authorization"].removeprefix("Bearer ").rpartition(".")
        dec = lambda x: base64.urlsafe_b64decode(x + "=" * (-len(x) % 4))
        open(f"{T}/s", "wb").write(dec(s))
        ok = subprocess.run(["openssl", "dgst", "-sha256", "-verify", f"{T}/publica.pem", "-signature", f"{T}/s"], input=h.encode(), capture_output=True).returncode == 0
        c = json.loads(dec(h.split(".")[1]))
        return ok and c["iss"] == "77" and c["iat"] <= time.time() < c["exp"] <= time.time() + 600
    def do_GET(self):
        if self.path == "/repos/dono/fonte/installation": return self.answer(200, b'{"id": 5}') if self.jwt() else self.answer(401)
        self.git(b"")
    def do_DELETE(self):
        self.note("revogado" if self.path == "/installation/token" and self.headers["Authorization"] == "Bearer token-inventado" else "revogar errado"); self.answer(204)
    def do_POST(self):
        b = self.rfile.read(int(self.headers.get("Content-Length", 0)))
        if self.path == "/app/installations/5/access_tokens":
            if not self.jwt() or json.loads(b) != {"repositories": ["fonte"], "permissions": {"contents": "read"}}: return self.answer(401)
            level = "write" if os.path.exists(f"{T}/escreve") else "read"
            return self.answer(201, json.dumps({"token": "token-inventado", "permissions": {"contents": level, "metadata": "read"}}).encode())
        self.git(b)
    def git(self, body):
        if self.headers.get("Authorization") != "Basic " + base64.b64encode(b"x-access-token:token-inventado").decode():
            return self.answer(401, head=[("WWW-Authenticate", "Basic")])
        path, _, query = self.path.partition("?")
        env = dict(os.environ, GIT_PROJECT_ROOT=f"{T}/git", GIT_HTTP_EXPORT_ALL="1", PATH_INFO=path.removeprefix("/dono"), QUERY_STRING=query, REQUEST_METHOD=self.command,
                   CONTENT_TYPE=self.headers.get("Content-Type", ""), CONTENT_LENGTH=str(len(body)), GIT_PROTOCOL=self.headers.get("Git-Protocol", ""), HTTP_CONTENT_ENCODING=self.headers.get("Content-Encoding", ""))
        out = subprocess.run(["git", "http-backend"], input=body, env=env, capture_output=True).stdout
        head, _, rest = out.partition(b"\r\n\r\n")
        hs = [l.split(": ", 1) for l in head.decode().split("\r\n")]
        code = next((int(v.split()[0]) for k, v in hs if k == "Status"), 200)
        self.answer(code, rest, [(k, v) for k, v in hs if k != "Status"])
s = http.server.HTTPServer(("127.0.0.1", 0), H); open(f"{T}/porta", "w").write(str(s.server_port)); s.serve_forever()
PY
python3 -I "$T/api.py" "$T" & SERVER_PID=$!
for _ in $(seq 50); do [ -s "$T/porta" ] && break; sleep 0.1; done
URL="http://127.0.0.1:$(cat "$T/porta")"
# each program it calls leaves its environment and command line here (the process substitutions included)
mkdir "$T/bin"
for p in openssl curl jq git date tr; do
  printf '#!/bin/bash\n{ /usr/bin/env; printf "%%s\\n" "$@"; } >> "%s/vistos-%s"\nexec %s "$@"\n' "$T" "$p" "$(command -v "$p")" > "$T/bin/$p"
done
chmod 755 "$T"/bin/*
run() { # run CHAVE COMMIT PASTA
  : > "$T/chamadas"; rm -f "$T"/vistos-*
  PATH="$T/bin:$PATH" GITHUB_API_URL=$URL GITHUB_SERVER_URL=$URL KALANGO_APP_ID=77 KALANGO_APP_CHAVE=$(cat "$1") imagem/fonte-privado.sh dono/fonte "$2" "$3" > "$T/log" 2>&1
}
fails=0
check() { if [ "$2" = 0 ]; then echo "ok    $1"; else echo "FALHOU $1"; sed 's/^/        /' "$T/log"; fails=$((fails + 1)); fi; }
yes() { if "$@" > /dev/null 2>&1; then echo 0; else echo 1; fi; }
no() { if "$@" > /dev/null 2>&1; then echo 1; else echo 0; fi; }
line=$(sed -n 5p "$T/chave.pem")

check "baixa o commit" "$(yes run "$T/chave.pem" "$C" "$T/d1")"
check "o conteúdo é o do commit" "$(yes cmp "$T/fonte/a.txt" "$T/d1/a.txt")"
check "o token é revogado" "$(yes grep -qx revogado "$T/chamadas")"
check "o registro tem o token só na linha que o mascara, e não o título do commit" "$(no sh -c "grep -v '^::add-mask::' '$T/log' | grep -E 'token-inventado|titulo-que'")"
check "a chave não chega a nenhum programa chamado, por ambiente ou por argumento" "$(no grep -rqF -- "$line" "$T"/vistos-*)"
check "(o teste vê mesmo o ambiente dos programas)" "$(yes grep -qF token-inventado "$T/vistos-git")"
check "o token só aparece no ambiente do git que baixa" "$(no sh -c "grep -rlF token-inventado '$T'/vistos-* | grep -v vistos-git")"
check "nem a chave nem o token ficam na pasta baixada" "$(no grep -rqE -- "token-inventado|PRIVATE KEY" "$T/d1")"
check "um commit que não existe falha" "$(no run "$T/chave.pem" 0123456789012345678901234567890123456789 "$T/d2")"
check "e o token é revogado assim mesmo" "$(yes grep -qx revogado "$T/chamadas")"
check "outra chave não vale" "$(no run "$T/outra.pem" "$C" "$T/d3")"
touch "$T/escreve"
check "um token que pode escrever é recusado" "$(no run "$T/chave.pem" "$C" "$T/d4")"
check "e revogado" "$(yes grep -qx revogado "$T/chamadas")"
if [ "$fails" = 0 ]; then echo "fonte-privado: tudo certo"; else echo "fonte-privado: $fails falha(s)"; exit 1; fi
