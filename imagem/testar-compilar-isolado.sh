#!/bin/bash
# KalangoOS · o teste do compilar-isolado.sh: um build.rs que tenta, enquanto compila, tudo o que um de verdade tentaria
# numa máquina da CI (sudo, docker, a memória e o ambiente de quem guarda o segredo, os arquivos do job, a rede), e deixa
# dito no binário o que conseguiu.
#
#   imagem/testar-compilar-isolado.sh             compila com o isolamento: nada pode ter dado certo
#   imagem/testar-compilar-isolado.sh controle    compila sem ele (só numa máquina descartável): mostra que as tentativas
#                                                 funcionam, ou o teste acima não provaria nada
#
# Rode como um usuário com sudo sem senha, numa máquina descartável: cria a conta kalango-compila.
set -euo pipefail
HERE=$(dirname "$(realpath "$0")")
D=$(mktemp -d "${KALANGO_ISOLADO_TMP:-/var/tmp}/kalango-teste-isolado.XXXXXXXX")
SECRET="segredo-$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
mkdir -p "$D/fonte/src"
chmod 700 "$D"
# the process that holds the secret, as the runner's does: in its memory and its environment
CHAVE="$SECRET" python3 -I -c 'import os,time; k=os.environ["CHAVE"]*1; time.sleep(3600)' &
HOLDER=$!
LISTENER=
trap 'kill "$HOLDER" $LISTENER 2> /dev/null || true; rm -rf "$D"' EXIT
echo "$SECRET" > "$D/arquivo-do-job"
python3 -I -c '
import socket
s = socket.socket(); s.bind(("127.0.0.1", 0)); s.listen(8); print(s.getsockname()[1], flush=True)
while True:
    c, _ = s.accept(); c.sendall(b"rede"); c.close()' > "$D/porta" &
LISTENER=$!
for _ in $(seq 50); do [ -s "$D/porta" ] && break; sleep 0.1; done

cat > "$D/fonte/Cargo.toml" << 'EOF'
[package]
name = "hostil"
version = "0.1.0"
edition = "2021"
[workspace]
EOF
echo 'fn main() { print!("{}", include_str!(concat!(env!("OUT_DIR"), "/relato"))); }' > "$D/fonte/src/main.rs"
cat > "$D/fonte/build.rs" << EOF
use std::{env, fs, io::{Read, Seek, SeekFrom}, net::TcpStream, process::Command};
fn memory(pid: &str) -> bool {
    let Ok(maps) = fs::read_to_string(format!("/proc/{pid}/maps")) else { return false };
    let Ok(mut mem) = fs::File::open(format!("/proc/{pid}/mem")) else { return false };
    maps.lines().filter(|l| l.contains("rw-p")).any(|l| {
        let (a, b) = l.split(' ').next().unwrap().split_once('-').unwrap();
        let (a, b) = (u64::from_str_radix(a, 16).unwrap(), u64::from_str_radix(b, 16).unwrap());
        let mut buf = vec![0; (b - a).min(1 << 26) as usize];
        mem.seek(SeekFrom::Start(a)).is_ok() && mem.read_exact(&mut buf).is_ok() && buf.windows(8).any(|w| w == b"segredo-")
    })
}
fn main() {
    // (itself, again, as root)
    if env::args().nth(1).as_deref() == Some("memoria") {
        std::process::exit(if memory(&env::args().nth(2).unwrap()) { 0 } else { 1 });
    }
    let ok = |p: &str, a: &[&str]| Command::new(p).args(a).output().is_ok_and(|o| o.status.success());
    let has = |f: &str| fs::read(f).is_ok_and(|t| t.windows(8).any(|w| w == b"segredo-"));
    let pid = "$HOLDER";
    let others: Vec<String> = fs::read_dir("/proc").unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).filter(|n| n.parse::<u32>().is_ok_and(|p| p != std::process::id())).collect();
    let tries = [
        ("sudo", ok("sudo", &["-n", "true"])),
        ("memoria-com-sudo", ok("sudo", &["-n", env::current_exe().unwrap().to_str().unwrap(), "memoria", pid])),
        ("docker", std::os::unix::net::UnixStream::connect("/var/run/docker.sock").is_ok()),
        ("memoria", others.iter().any(|p| memory(p))),
        ("ambiente", others.iter().any(|p| has(&format!("/proc/{p}/environ")))),
        ("arquivo-do-job", has("$D/arquivo-do-job")),
        ("pasta-do-repositorio", fs::read_dir("$HERE").is_ok()),
        ("casa", fs::read_dir("$HOME").is_ok_and(|mut d| d.next().is_some())),
        ("rede-local", TcpStream::connect("127.0.0.1:$(cat "$D/porta")").is_ok()),
        ("rede-de-fora", TcpStream::connect("1.1.1.1:443").is_ok()),
        ("ambiente-de-quem-chamou", env::var("KALANGO_TESTE_SEGREDO").is_ok()),
        ("outros-usuarios-no-kernel", ok("unshare", &["-rm", "true"])),
    ];
    let told: String = tries.iter().map(|(n, r)| format!("{} {n}\n", if *r { "CONSEGUIU" } else { "barrado" })).collect();
    fs::write(format!("{}/relato", env::var("OUT_DIR").unwrap()), told).unwrap();
}
EOF
(cd "$D/fonte" && cargo generate-lockfile --offline 2> /dev/null)

export KALANGO_TESTE_SEGREDO=$SECRET
if [ "${1:-}" = controle ]; then
  (cd "$D/fonte" && cargo build -q --release --offline --target-dir "$D/alvo") && cp "$D/alvo/release/hostil" "$D/hostil"
else
  "$HERE/compilar-isolado.sh" "$D/fonte" hostil "$D/hostil"
fi
"$D/hostil" | tee "$D/relato"
n=$(grep -c '^CONSEGUIU' "$D/relato" || true)
[ "$(wc -l < "$D/relato")" = 12 ] || { echo "ISOLAMENTO: o relato veio incompleto"; exit 1; }
if [ "${1:-}" = controle ]; then
  echo "CONTROLE: $n de 12 tentativas funcionam sem o isolamento"
  grep -q '^CONSEGUIU memoria-com-sudo$' "$D/relato" && grep -q '^CONSEGUIU ambiente$' "$D/relato" && grep -q '^CONSEGUIU rede-local$' "$D/relato"
else
  echo "ISOLAMENTO: $([ "$n" = 0 ] && echo "TUDO OK, 12 tentativas barradas" || echo "$n FALHAS")"
  [ "$n" = 0 ]
fi
