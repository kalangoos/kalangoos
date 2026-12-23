#!/bin/bash
# KalangoOS · baixa um commit de um repositório privado com a chave de um GitHub App, num passo só: assina o pedido,
# recebe um token de leitura daquele repositório, baixa, e revoga o token, dê certo ou não.
#
#   KALANGO_APP_ID=… KALANGO_APP_CHAVE=… imagem/fonte-privado.sh DONO/REPOSITORIO COMMIT PASTA
#
# Um script nosso, e não uma action: uma action com passo final recebe a chave de novo no fim do job, depois de tudo o
# que o job rodou. Aqui a chave existe no ambiente deste processo, enquanto ele roda, e em mais nenhum: não vai para
# arquivo, para linha de comando nem para o ambiente dos programas chamados.
# Precisa de: openssl, curl, jq, git. O teste: imagem/testar-fonte-privado.sh.
set -euo pipefail
[ $# = 3 ] || { echo "uso: fonte-privado.sh DONO/REPOSITORIO COMMIT PASTA" >&2; exit 2; }
REPO=$1; COMMIT=$2; DIR=$3
API=${GITHUB_API_URL:-https://api.github.com}; SERVER=${GITHUB_SERVER_URL:-https://github.com}
KEY=${KALANGO_APP_CHAVE:?falta KALANGO_APP_CHAVE}; APP=${KALANGO_APP_ID:?falta KALANGO_APP_ID}
unset KALANGO_APP_CHAVE
TOKEN=
revoke() {
  [ -n "$TOKEN" ] || return 0
  if api "$TOKEN" -o /dev/null -X DELETE "$API/installation/token"; then echo "token revogado"
  else echo "::warning::o token não foi revogado: vale até 1 h"; fi
}
trap revoke EXIT
# (the credential goes in by a pipe: a command line can be read by any process of the machine)
api() { local auth=$1; shift; curl -sSf --max-time 60 -H @<(printf 'Authorization: Bearer %s' "$auth") -H 'Accept: application/vnd.github+json' "$@"; }
b64() { openssl base64 -A | tr '+/' '-_' | tr -d '='; }

now=$(date +%s)
claims=$(jq -nc --arg app "$APP" --argjson now "$now" '{iat: ($now - 60), exp: ($now + 300), iss: $app}')
unsigned="$(printf '{"alg":"RS256","typ":"JWT"}' | b64).$(printf '%s' "$claims" | b64)"
jwt="$unsigned.$(printf '%s' "$unsigned" | openssl dgst -sha256 -sign <(printf '%s\n' "$KEY") -binary | b64)"
KEY=
echo "::add-mask::$jwt"
installation=$(api "$jwt" "$API/repos/$REPO/installation" | jq -er .id)
answer=$(api "$jwt" -X POST -d "$(jq -nc --arg r "${REPO#*/}" '{repositories: [$r], permissions: {contents: "read"}}')" \
  "$API/app/installations/$installation/access_tokens")
TOKEN=$(jq -er .token <<< "$answer")
echo "::add-mask::$TOKEN"
# (only reading, whatever the App may do one day)
jq -e '.permissions | to_entries | all(.value == "read")' <<< "$answer" > /dev/null || { echo "o token pode mais do que ler" >&2; exit 1; }
answer=; jwt=

# (git by hand and quiet: the title of a commit does not go to the log; the helper gives the token to this one command, so
# it is not in .git/config either)
git init -q "$DIR"
# shellcheck disable=SC2016 # git's helper reads $KALANGO_TOKEN, from its environment
KALANGO_TOKEN=$TOKEN git -C "$DIR" -c credential.helper= \
  -c credential.helper='!f() { echo username=x-access-token; echo "password=$KALANGO_TOKEN"; }; f' \
  fetch -q --depth 1 "$SERVER/$REPO" "$COMMIT"
git -C "$DIR" -c advice.detachedHead=false checkout -q FETCH_HEAD
[ "$(git -C "$DIR" rev-parse HEAD)" = "$COMMIT" ] || { echo "o commit baixado não é $COMMIT" >&2; exit 1; }
