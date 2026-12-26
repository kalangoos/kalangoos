#!/bin/bash
# KalangoOS · compila os quatro programas do Kalango Train que a ISO leva.
#
#   imagem/compilar-train.sh PASTA-DO-KALANGO-TRAIN
#
# Uma compilação por programa, de propósito: num "cargo build" só, o cargo junta os recursos (features) dos pacotes
# pedidos, e cada programa ganharia o jeito do outro de registrar a aprovação da pessoa (person-ui é só da janela, que pede
# a senha; person-cli é só da linha de comando). Veja crates/train-core/Cargo.toml do Kalango Train.
set -euo pipefail
cd "${1:?uso: imagem/compilar-train.sh PASTA-DO-KALANGO-TRAIN}"
cargo build --release --locked -p train-runner --bin kalango-train-sandbox
cargo build --release --locked -p train-setup --bin kalango-train-ambiente
cargo build --release --locked -p train-cli --bin kalango-train
cargo build --release --locked -p kalango-train-app --bin kalango-train-app
