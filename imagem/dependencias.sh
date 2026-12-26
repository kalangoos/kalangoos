#!/bin/bash
# KalangoOS · prepara as peças da imagem que não são crates nossas, em poc/.deps, do mesmo jeito em qualquer máquina e
# na CI (sem sudo):
#   - o niri com os patches do KalangoOS (o fork kalangoos/niri, num commit fixo);
#   - o llama.cpp da imagem (num commit fixo): o modelo local na GPU pelo Vulkan (NVIDIA, AMD, Intel) ou na CPU (as
#     variantes para qualquer x86-64), backends escolhidos na hora;
#   - o resto pelo poc/setup-deps.sh (Moli, glslc e os cabeçalhos SPIR-V do Vulkan, gtk4-layer-shell…).
#
#   imagem/dependencias.sh            tudo o que falta
#   imagem/dependencias.sh niri       só o niri  ·  llama: só o llama.cpp  ·  treino: só o que o Kalango Train usa para treinar
#
# Pacotes do sistema que a compilação usa (a CI instala; aqui, se faltar algum, o erro diz qual): cmake, clang,
# libvulkan-dev e as bibliotecas de desenvolvimento do niri (libudev, libgbm, libxkbcommon, libinput, libseat,
# libpipewire, libpango, libdisplay-info, libdbus, libsystemd).
set -euo pipefail
cd "$(dirname "$0")/.."
ROOT=$PWD
DEPS=$ROOT/poc/.deps
mkdir -p "$DEPS/src"
O_QUE=${1:-tudo}

# as versões: mudar aqui muda a imagem (e a chave do cache da CI)
NIRI_REPO=https://github.com/kalangoos/niri.git
NIRI_COMMIT=cfc21a0bac01316446663379843737753b8b851a
LLAMA_REPO=https://github.com/ggml-org/llama.cpp.git
LLAMA_COMMIT=b1b770d90d94cad9e9ea5b993bdbc383a522fb28
# (a interface web do llama-server, que o agente não usa mas a compilação exige: a versão publicada para esse commit)
LLAMA_UI=b12428
# (a ferramenta de treino do Kalango Train: só o código, MIT; o commit é o mesmo que o Train confere antes de usar,
# PINNED_COMMIT em crates/train-runner/src/env.rs do repositório dele)
FINETUNE_REPO=https://github.com/Liquid4All/liquid-finetune.git
FINETUNE_COMMIT=f773cb715c34320d587f6c456ec0c031330c87c4

pegar() {  # pegar <repositório> <commit> <pasta>
  local repo=$1 commit=$2 dir=$3
  if [ ! -d "$dir/.git" ]; then
    git init -q "$dir"
    git -C "$dir" remote add origin "$repo"
  fi
  if [ "$(git -C "$dir" rev-parse HEAD 2>/dev/null)" != "$(git -C "$dir" rev-parse --verify -q "$commit^{commit}" 2>/dev/null || echo x)" ]; then
    git -C "$dir" fetch -q --depth 1 origin "$commit" 2>/dev/null || git -C "$dir" fetch -q origin
    git -C "$dir" checkout -q --detach "$commit"
  fi
}

if [ "$O_QUE" = tudo ]; then
  poc/setup-deps.sh
fi

if [ "$O_QUE" = tudo ] || [ "$O_QUE" = niri ]; then
  N=$DEPS/src/niri
  # (uma pasta do niri que não é o fork — o upstream com os patches aplicados à mão, no desenvolvimento — fica como está)
  if [ -d "$N/.git" ] && ! git -C "$N" remote get-url origin | grep -q kalangoos/niri; then
    echo ">> niri: $N não é o fork kalangoos/niri; usando o que está lá"
  else
    echo ">> niri ($NIRI_COMMIT)"
    pegar "$NIRI_REPO" "$NIRI_COMMIT" "$N"
  fi
  (cd "$N" && cargo build --release --locked)
fi

if [ "$O_QUE" = tudo ] || [ "$O_QUE" = llama ]; then
  L=$DEPS/src/llama.cpp
  echo ">> llama.cpp ($LLAMA_COMMIT)"
  [ -d "$L/.git" ] || pegar "$LLAMA_REPO" "$LLAMA_COMMIT" "$L"
  R=$DEPS/root
  # os cabeçalhos SPIR-V vêm do pacote spirv-headers em poc/.deps (o setup-deps.sh): uma pasta só com eles, para não
  # misturar o resto de poc/.deps/root nos cabeçalhos do sistema
  I=$DEPS/spirv-include
  mkdir -p "$I" && ln -sfn "$R/usr/include/spirv" "$I/spirv"
  GLSLC=$(command -v glslc || echo "$R/usr/bin/glslc")
  export PATH="$R/usr/bin:$PATH" LD_LIBRARY_PATH="$R/usr/lib/x86_64-linux-gnu${LD_LIBRARY_PATH:+:$LD_LIBRARY_PATH}"
  export HF_UI_VERSION=$LLAMA_UI
  cmake -S "$L" -B "$L/build-imagem" -DCMAKE_BUILD_TYPE=Release \
    -DGGML_BACKEND_DL=ON -DGGML_CPU_ALL_VARIANTS=ON -DGGML_NATIVE=OFF -DGGML_CUDA=OFF -DGGML_VULKAN=ON \
    -DVulkan_GLSLC_EXECUTABLE="$GLSLC" -DCMAKE_PREFIX_PATH="$R/usr" -DCMAKE_CXX_FLAGS="-I$I" \
    -DLLAMA_CURL=OFF -DLLAMA_OPENSSL=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_SERVER=ON \
    -DLLAMA_BUILD_MTMD=ON >/dev/null
  cmake --build "$L/build-imagem" --target llama-server ggml-vulkan -j"$(nproc)"
  ls "$L/build-imagem/bin/llama-server" "$L/build-imagem/bin/libggml-vulkan.so" >/dev/null
fi
if [ "$O_QUE" = tudo ] || [ "$O_QUE" = treino ]; then
  # poc/.deps/treino, que vira /usr/lib/kalango/treino: o código do liquid-finetune, o conversor para GGUF do llama.cpp e o
  # llama-quantize. Nenhum pacote do Python e nenhum modelo: isso a pessoa baixa pelo Train, se quiser treinar
  echo ">> treino (liquid-finetune $FINETUNE_COMMIT, llama.cpp $LLAMA_COMMIT)"
  L=$DEPS/src/llama.cpp F=$DEPS/src/liquid-finetune T=$DEPS/treino
  [ -d "$L/.git" ] || pegar "$LLAMA_REPO" "$LLAMA_COMMIT" "$L"
  pegar "$FINETUNE_REPO" "$FINETUNE_COMMIT" "$F"
  # (um programa só, sem bibliotecas ao lado: ele roda isolado; e para qualquer x86-64, porque é a conta simples que ele faz)
  cmake -S "$L" -B "$L/build-quantizar" -DCMAKE_BUILD_TYPE=Release -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF \
    -DGGML_SSE42=OFF -DGGML_AVX=OFF -DGGML_AVX2=OFF -DGGML_BMI2=OFF -DGGML_FMA=OFF -DGGML_F16C=OFF -DGGML_OPENMP=OFF \
    -DGGML_CUDA=OFF -DGGML_VULKAN=OFF -DLLAMA_CURL=OFF -DLLAMA_OPENSSL=OFF -DLLAMA_BUILD_TESTS=OFF \
    -DLLAMA_BUILD_EXAMPLES=OFF -DLLAMA_BUILD_SERVER=OFF >/dev/null
  cmake --build "$L/build-quantizar" --target llama-quantize -j"$(nproc)"
  rm -rf "$T"
  mkdir -p "$T/liquid-finetune" "$T/llama.cpp/build/bin"
  git -C "$F" archive "$FINETUNE_COMMIT" src pyproject.toml LICENSE | tar -x -C "$T/liquid-finetune"
  echo "$FINETUNE_COMMIT" > "$T/liquid-finetune/COMMIT"
  git -C "$L" archive "$LLAMA_COMMIT" convert_hf_to_gguf.py conversion gguf-py/gguf gguf-py/LICENSE gguf-py/pyproject.toml LICENSE \
    | tar -x -C "$T/llama.cpp"
  echo "$LLAMA_COMMIT" > "$T/llama.cpp/COMMIT"
  install -m 755 "$L/build-quantizar/bin/llama-quantize" "$T/llama.cpp/build/bin/llama-quantize"
fi
echo ">> pronto"
