#!/bin/bash
# KalangoOS · for the daily run of the release workflow: is there anything new for the ISO since the last one that was made,
# installed and passed on main? Prints "completo=sim" or "completo=nao" (the rest goes to stderr). Without such a run, or when
# the comparison is not whole (the API gives at most 300 files), the answer is sim: the ISO is made.
#
#   GITHUB_REPOSITORY=... GH_TOKEN=... imagem/iso-desde-a-ultima.sh <commit>
set -euo pipefail
cd "$(dirname "$0")/.."
SHA=${1:?commit}; API=repos/${GITHUB_REPOSITORY:?}
JOB="ISO (montar e instalar numa VM)"   # (the name of the job imagem in release.yml)
grep -qF "name: $JOB" .github/workflows/release.yml || { echo "o job \"$JOB\" mudou de nome em release.yml" >&2; exit 1; }
last=""
for r in $(gh api "$API/actions/workflows/release.yml/runs?branch=main&status=completed&per_page=60" --jq '.workflow_runs[].id'); do
  ok=$(gh api "$API/actions/runs/$r/jobs?per_page=100" --jq "[.jobs[]|select(.name==\"$JOB\" and .conclusion==\"success\")]|length")
  if [ "$ok" != 0 ]; then last=$(gh api "$API/actions/runs/$r" --jq .head_sha); break; fi
done
whole=sim
if [ -z "$last" ]; then
  echo "nenhuma ISO que passou nas últimas execuções do main" >&2
elif files=$(gh api "$API/compare/$last...$SHA" --jq '.files[]|.filename,(.previous_filename // empty)'); then
  n=$(grep -c . <<< "$files" || true)
  echo "última ISO que passou: $last; $n caminhos mudaram desde então" >&2
  [ "$n" -ge 300 ] || whole=$(imagem/iso-mudou.sh <<< "$files")
fi
echo "montar a ISO: $whole" >&2
echo "completo=$whole"
