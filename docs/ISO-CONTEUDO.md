# O que vai dentro da ISO: modelos de IA, VirtualDesk, Fluxos e Kalango Mind

> **Decisão do mantenedor (2026-11-24): o modelo padrão é o LFM3 e ele NÃO vai dentro da ISO.** Ele só é baixado, no
> passo "Modelos de IA" do instalador ou em Ajustes/Central de Apps, depois que a pessoa aceita a licença (seção 5). A ISO
> publicada continua sem modelo nenhum (`KALANGO_MODELOS=/nenhum`); o mecanismo de embutir modelos (seção 4) é só uma
> opção local, de desenvolvimento, e não serve para publicar. As seções 1 a 3 continuam valendo como relatório de licenças e
> de custo; este documento não é aconselhamento jurídico: resume os textos como estavam em 2026-11-24.

*English summary.* The released ISO carries no AI model and neither VirtualDesk nor Fluxos. This document (1) reports
the real licence of every model in the store catalogue and says which could ship inside an ISO, (2) describes the
build, runtime and CI changes needed to carry VirtualDesk and `kalango-fluxosd` (all optional, off by default, the CI
change is a patch file in `docs/ISO-CI.patch`), and (3) describes the "with models" variant (`KALANGO_IMAGEM_TODOS_MODELOS`
or `KALANGO_IMAGEM_MODELOS`) and the licence notice it installs. The maintainer decided that LFM3 is only downloaded, after the person accepts its licence (section 5); the other decisions (licence of
the private repositories, deploy keys) are the maintainer's.

## 1. Relatório de licenças dos modelos

Fonte de cada texto: o arquivo `README.md` (cabeçalho YAML) e o `LICENSE` do repositório do Hugging Face de onde o
catálogo (`sessao/dist/share/kalango/loja/modelos.json`) baixa o arquivo, lidos em **2026-11-24**. Para o Llama 3.1 e o
Gemma 3, o repositório usado (do bartowski) só traz o cabeçalho `license:`; os textos completos foram lidos nas
páginas oficiais da Meta (`https://www.llama.com/llama3_1/license/` e `.../use-policy/`) e do Google
(`https://ai.google.dev/gemma/terms`, "Last modified: April 1, 2026", e `.../prohibited_use_policy`). Citações são
curtas; o texto vale, não esta tradução.

| Modelo (id no catálogo) | Repositório | SPDX / declarado | Na lista do AGENTS.md? | Tamanho |
|---|---|---|---|---|
| LFM3 1.7B (`lfm3-1.7b`) | LiquidAI/LFM3-1.7B-GGUF | `other`, `license_name: lfm1.0` (**custom**, LFM Open License v1.0) | **Não** | 1,0 GiB |
| LFM3 Audio 2B (`lfm3-audio-2b`) | LiquidAI/LFM3-Audio-2B-GGUF | idem | **Não** | 1,3 GiB (com mmproj) |
| LFM3 VL 2B (`lfm3-vl-2b`) | LiquidAI/LFM3-VL-2B-GGUF | idem | **Não** | 1,2 GiB (com mmproj) |
| LFM3 Omni 2B (`lfm3-omni-2b`) | LiquidAI/LFM3-Omni-2B-GGUF | idem | **Não** | 1,5 GiB (com mmproj) |
| d1 2B (`d1-2b`) | LiquidAI/d1-2B-GGUF | idem | **Não** | 1,2 GiB (com mmproj) |
| d1-Omni 2B (`d1-omni-2b`) | LiquidAI/d1-Omni-2B-GGUF | idem | **Não** | 2,0 GiB (com mmproj) |
| Qwen3 8B (`qwen3-8b`) | Qwen/Qwen3-8B-GGUF | `apache-2.0` | **Sim** | 4,7 GiB |
| Qwen3 32B (`qwen3-32b`) | Qwen/Qwen3-32B-GGUF | `apache-2.0` | **Sim** | 18,4 GiB |
| Llama 3.1 8B (`llama-3.1-8b`) | bartowski/Meta-Llama-3.1-8B-Instruct-GGUF | `llama3.1` (**custom**, Llama 3.1 Community License) | **Não** | 4,6 GiB |
| Gemma 3 27B (`gemma-3-27b`) | bartowski/google_gemma-3-27b-it-GGUF | `gemma` (**custom**, Gemma Terms of Use) | **Não** | 15,4 GiB |

Os cinco repositórios da Liquid AI têm o mesmo `LICENSE` (10 574 bytes, idênticos), então valem as mesmas respostas.

### 1.1 Família LFM3 e d1 (Liquid AI): LFM Open License v1.0

- **Pode redistribuir os pesos dentro de uma ISO?** Sim, com condições. A seção 2 dá licença "perpetual, worldwide,
  non-exclusive, no-charge, royalty-free, irrevocable" para "reproduce ... sublicense, and distribute the Work", mas
  "including the Commercial Use limitation set forth in Section 5".
- **Deveres de aviso.** Seção 4: dar a cada destinatário "a copy of this License"; marcar arquivos modificados (os
  GGUF são quantizações dos pesos originais: tratar como obra derivada e dizer isso); manter avisos de copyright; se
  houver arquivo `NOTICE`, reproduzi-lo (não há `NOTICE` nesses repositórios). Seção 7: sem uso das marcas da Liquid AI
  além de descrever a origem.
- **Restrição de uso que pesa numa distribuição aberta.** Seção 5: o uso comercial ("any use ... for direct or
  indirect commercial advantage or monetary compensation") só é licenciado enquanto o usuário ou a entidade dele não
  passar do "Threshold" de **US$ 10 milhões de receita anual**; acima disso, o uso comercial "is not licensed under
  this Agreement" (sem esse limite para organização sem fins lucrativos qualificada, em uso não comercial ou de
  pesquisa). Consequências: (1) não é uma licença livre no sentido da DFSG/OSI (limita campo de uso e quantidade de
  receita); (2) uma empresa acima do limite que instalar o KalangoOS com esses modelos dentro precisaria de licença da
  Liquid AI; (3) o KalangoOS, que é GPL-3.0-or-later, ficaria com um componente que não segue a mesma liberdade.
  Não há política de uso aceitável separada nesse texto. Seção 3: a licença de patentes termina se o usuário abrir
  processo de patente contra o trabalho.
- **SPDX.** Nenhum: `LicenseRef-LFM-Open-1.0` (custom). **Não está na lista aceita do AGENTS.md; pergunta obrigatória.**

### 1.2 Qwen3 (Alibaba): Apache-2.0

- **Pode redistribuir?** Sim, sem condição de receita ou de campo de uso (cabeçalho `license: apache-2.0`, `LICENSE` é
  o texto padrão da Apache License 2.0, 11 544 bytes).
- **Deveres.** Incluir uma cópia da licença, avisar modificações (os GGUF são conversões do Qwen/Qwen3-*; o
  repositório é o oficial da Qwen) e manter os avisos de copyright e de atribuição; reproduzir o `NOTICE` se houver.
- **Restrições de uso.** Nenhuma além da licença e da lei.
- **SPDX.** `Apache-2.0`. **Está na lista aceita.** É o único dos dez que pode entrar sem pergunta de licença.
  (A decisão de gastar 4,7 GiB, ou 18,4 GiB no 32B, na ISO continua sendo de tamanho, não de licença.)

### 1.3 Llama 3.1 8B (Meta): Llama 3.1 Community License

- **Pode redistribuir?** Sim, com condições (seção 1.b). Quem distribui "the Llama Materials (or any derivative works
  thereof), or a product or service ... that contains any of them" deve **(A)** dar uma cópia do acordo e **(B)**
  "prominently display 'Built with Llama' on a related website, user interface, blogpost, about page, or product
  documentation"; também deve manter, num arquivo "Notice", a frase "Llama 3.1 is licensed under the Llama 3.1
  Community License, Copyright (c) Meta Platforms, Inc. All Rights Reserved." Quem usa o material para treinar ou
  melhorar outro modelo e o distribui deve pôr "Llama" no começo do nome desse modelo.
- **Restrições de uso.** Cumprir a Política de Uso Aceitável da Meta (incorporada por referência: proíbe, por
  exemplo, uso para violar a lei, para violência, exploração de crianças etc.; o distribuidor deve repassá-la);
  "700 million monthly active users" ou mais na data de lançamento exige pedir licença à Meta, "in its sole
  discretion"; a Meta pode rescindir se houver violação, e então é preciso apagar o material.
- **SPDX.** Nenhum (`LicenseRef-Llama-3.1`). **Fora da lista; pergunta obrigatória.** O repositório oficial da Meta é
  fechado (HTTP 401 sem aceite), e o catálogo baixa da cópia de um terceiro (bartowski); redistribuir exigiria
  também conferir que a Meta aceita essa origem.

### 1.4 Gemma 3 27B (Google): Gemma Terms of Use

- **Pode redistribuir?** Sim, se cumprir todas as condições da seção 3.1: incluir as restrições de uso (seção 3.2)
  "as an enforceable provision in any agreement ... governing the use and/or distribution" e avisar os usuários
  seguintes; dar uma cópia dos Termos; marcar arquivos modificados; e acompanhar toda distribuição de um arquivo
  "Notice" com "Gemma is provided under and subject to the Gemma Terms of Use found at gemma.ai/resources/terms".
- **Restrições de uso.** Seção 3.2: não usar para os usos restritos da Gemma Prohibited Use Policy (incorporada por
  referência) nem contra a lei; o Google "reserves the right to restrict (remotely or otherwise) usage ... that
  Google reasonably believes are in violation". Um distribuidor teria de impor a política a todos que recebem a
  ISO, o que um sistema livre não consegue fazer sem um contrato de uso próprio. Seção 4.5: o Google pode rescindir
  em caso de violação, e então é preciso apagar todas as cópias e parar de distribuir.
- **SPDX.** Nenhum (`LicenseRef-Gemma`). **Fora da lista; pergunta obrigatória.**

### 1.5 Recomendação (para o mantenedor decidir)

1. **Pode entrar sem pergunta de licença:** Qwen3 8B (Apache-2.0). Obriga a ISO "com modelos" a incluir o texto da
   Apache-2.0 e a atribuição à Alibaba/Qwen e a dizer que são conversões GGUF. Custo: +4,7 GiB (o squashfs passa de
   4 GiB; o `construir.sh` já usa `-iso-level 3` com modelos).
2. **Depende de decisão de licença (a mais útil na prática):** LFM3 1.7B, o modelo de texto que o agente usa por
   padrão (1 GiB). Entra com o texto da LFM Open License v1.0 e o aviso de que o uso comercial acima de US$ 10
   milhões de receita anual precisa de licença da Liquid AI. É a única mudança que torna o agente utilizável sem
   internet no primeiro uso. Os outros LFM3/d1 (voz, visão, omni, decisão) seguem a mesma licença; entrariam só se o
   mantenedor aceitar a licença para a família toda.
3. **Só por download (não incluir):** Llama 3.1 8B (exige "Built with Llama" visível, Política de Uso Aceitável
   repassada e origem de terceiro) e Gemma 3 27B (exige impor a Política de Uso a todo destinatário e permite ao
   Google restringir o uso). Também Qwen3 32B e Gemma 3 27B pelo tamanho (18,4 e 15,4 GiB não cabem numa ISO útil).
   Baixar pelo instalador ou pela Central de Apps, com o aceite da licença na tela, deixa a pessoa como parte do
   acordo com o fornecedor e não faz do KalangoOS um redistribuidor.
4. **Nenhuma dessas licenças é aceita hoje pelo AGENTS.md** exceto a Apache-2.0 do Qwen3. Para incluir qualquer
   modelo LFM, Llama ou Gemma a regra 8 manda parar e perguntar; este documento é o material para essa pergunta.

### 1.6 O que o instalador e a Central de Apps mostram (feito: seção 5)

- Na etapa "Modelos de IA" do instalador, para cada modelo que já está na ISO: o nome, "já está neste
  computador", a licença (nome e link) e o aceite quando a licença tem condição (LFM: limite de receita; Llama e Gemma:
  política de uso). Sem aceite, o modelo não é ativado para os agentes.
- Na Central de Apps (Modelos): a mesma linha de licença antes de baixar ou de usar, e um link para o texto completo
  instalado em `/usr/share/doc/kalango/modelos/LICENCAS.txt`.
- O arquivo `LICENCAS.txt` com o texto de aviso e os links de cada modelo que a ISO traz (ver a seção 4).
- Se um dia o Llama entrar: "Built with Llama" na tela do instalador e na Central, e o arquivo `Notice` exigido.
- Para qualquer ISO com modelos: no site, na página de download dessa ISO, os mesmos avisos.

## 2. VirtualDesk e Fluxos dentro da ISO

### 2.1 O que são, de verdade, e que licença têm

Os dois repositórios são **privados** (`kalangoos/kalango-virtualdesk`, `kalangoos/kalango-fluxos`), mas, ao
contrário do que se supunha, **os dois têm arquivo de licença** em `origin/main` (conferido em 2026-11-24):

| Programa | Licença (arquivo `LICENSE` e `Cargo.toml`) | Na lista do AGENTS.md? | Commit usado nos testes |
|---|---|---|---|
| Kalango VirtualDesk | GPL-3.0-or-later | Não está na lista de dependências, mas é a licença do próprio KalangoOS e do niri (aceita) | `9423e19` (`origin/main`) |
| Kalango Fluxos (`kalango-fluxosd`) | Apache-2.0 (com `NOTICE`) | Sim | `7d57280` (`origin/main`) |

**A consequência para uma ISO pública.** A ISO passaria a redistribuir os *binários* desses dois repositórios.
- **Fluxos (Apache-2.0):** não há obstáculo de licença para redistribuir o binário, desde que a ISO leve o texto da
  licença e o `NOTICE` (o `construir.sh` instala os dois em `/usr/share/doc/kalango/fluxos/`, junto de
  `DEPENDENCIAS.txt`, a lista de todas as crates que entram no binário com a licença de cada uma). O código-fonte pode
  continuar privado.
- **VirtualDesk (GPL-3.0-or-later):** quem recebe o binário tem direito ao **código-fonte correspondente** (GPLv3,
  seção 6): junto da ISO, ou por oferta escrita válida por 3 anos, ou por um servidor de rede equivalente. **Um
  repositório privado não cumpre isso.** Para publicar a ISO com o VirtualDesk, o mantenedor precisa de uma de duas
  ações: (a) tornar `kalango-virtualdesk` público (o caminho natural: o repositório já diz GPL-3.0-or-later; o
  `README` do KalangoOS já o trata como parte do sistema), ou (b) publicar o fonte desse commit junto da ISO (um
  `.tar.gz` no mesmo release, o que na prática torna o código público para quem baixar a ISO). Sem uma das duas, **não
  publique a ISO com o VirtualDesk**. Isto é uma decisão do mantenedor, não minha; nada foi publicado.
- O VirtualDesk também usa o QEMU, o OVMF e o swtpm do Ubuntu (GPL/BSD, com os avisos que o dpkg já instala em
  `/usr/share/doc/*/copyright`), e a ISO precisa continuar oferecendo o fonte desses pacotes (o Ubuntu o faz).
- Para o Fluxos, a pergunta de licença não existe. A pergunta que resta é se o código **privado** pode ser
  distribuído em binário: pela Apache-2.0, sim, e a decisão de manter o fonte fechado é só do mantenedor.

### 2.2 Como entram na imagem (`imagem/construir.sh`)

Entram como o Remote e o Audio: compilados ao lado e copiados; mas **opcionais**, para a ISO que a CI publica hoje
não mudar enquanto a CI não os entregar.

- Pastas: `KALANGO_VIRTUALDESK_DIR` (padrão `../kalango-virtualdesk`) e `KALANGO_FLUXOS_DIR` (padrão `../kalango-fluxos`),
  com o binário em `target/release/` e `dist/`, `assets/` do repositório.
- `KALANGO_IMAGEM_VIRTUALDESK` e `KALANGO_IMAGEM_FLUXOS`: `auto` (padrão: entra se o binário estiver compilado; sem
  ele, diz "sem ... nesta ISO" e segue), `1` (exige; falha se faltar) ou `0` (nunca). `KALANGO_IMAGEM_SEM_APPS=1` tira
  os dois, como tira o Remote e o Audio.
- Instalados em: `/usr/bin/kalango-virtualdesk`, `/usr/share/applications/os.kalango.VirtualDesk.desktop` (o `Exec`
  vira `kalango-virtualdesk`), os ícones de 64, 128, 256 e 512 px, `/usr/lib/kalango/kalango-fluxosd` (o caminho em
  que o kalangod o procura, `crates/kalangod/src/tools/plataforma.rs`) e, em `/usr/share/doc/kalango/virtualdesk|fluxos/`,
  a licença e o inventário de dependências. A checagem de bibliotecas (`readelf`) da imagem passa a cobrir os dois.
- **Dependências de execução do VirtualDesk** (pacotes do Ubuntu, só quando ele entra; ficam em `imagem/pacotes-virtualdesk.txt` e vão para a raiz de pacotes, a etapa 1 do `construir.sh`, que a CI monta em paralelo: ao partir de uma raiz pronta, o `construir.sh` confere que o QEMU está nela): `qemu-system-x86`, `qemu-utils`,
  `ovmf`, `swtpm` (o QEMU roda as máquinas, o `qemu-img` cria os discos, o OVMF é o UEFI, o swtpm é o TPM do Windows
  11). A GTK 4 e o resto de que ele precisa já estão em `pacotes.txt`. **Custo**: ver a medida na seção 2.5.
- **KVM**: o instalador cria a conta só no grupo `sudo`, mas o `70-uaccess.rules` do próprio systemd já marca o `/dev/kvm`
  com `uaccess`: a pessoa da sessão ativa o abre sem entrar no grupo `kvm`, e o VirtualDesk não precisa de regra nossa
  (uma regra do udev que eu tinha posto era redundante e foi tirada). Consequência de segurança, registrada em
  `docs/SEGURANCA.md`: um agente que roda como o usuário da sessão também abre o `/dev/kvm`. Sem KVM (VM sem
  virtualização aninhada) as máquinas rodam emuladas, bem mais lentas: o próprio app avisa.
- **Procedência e licenças** (`inventario()` do `construir.sh`): para cada app que entra, `/usr/share/doc/kalango/<app>/`
  recebe a licença, o `NOTICE`, `DEPENDENCIAS.txt` (as crates do alvo `x86_64-unknown-linux-gnu`, com a licença de cada
  uma, de `cargo metadata --locked --offline --filter-platform …`) e `COMMIT` (o `git rev-parse HEAD` de onde o binário
  veio, impresso também na construção). Se a árvore tem mudanças não commitadas, ou o binário é mais antigo que o
  commit, ou não há git, o `construir.sh` avisa. Com `KALANGO_IMAGEM_PUBLICAVEL=1` (posto só pelo workflow que
  publica) cada um desses avisos vira **erro**, inclusive a lista de dependências que não saiu.
- **GPL do VirtualDesk**: com `KALANGO_IMAGEM_PUBLICAVEL=1` o VirtualDesk só entra se `KALANGO_VIRTUALDESK_FONTE` aponta
  o `.tar.gz` do fonte **do mesmo commit** (o nome carrega o commit); a ISO ganha `/usr/share/doc/kalango/virtualdesk/FONTE.txt`
  dizendo onde o fonte está. Em ISO local sem o arquivo, avisa que não é para publicar.
- **Fluxos, só quando há uso.** O serviço vem como **unidade de usuário do systemd com ativação por soquete**
  (`/usr/lib/systemd/user/kalango-fluxos.socket` e `.service`, do repositório do Fluxos; o soquete é ligado em
  `sockets.target.wants`): o systemd só abre o soquete `/run/user/<uid>/kalango/fluxos.sock`; o serviço sobe na primeira
  conexão (do shell ou do `kalangod`, que roda `kalango-fluxosd chamar`) e, sem automação e sem cliente por 10
  minutos, sai sozinho. Parado, ele custa zero de memória e de CPU. `Slice=kalango-agentes.slice` e
  `MemoryHigh=256M` vêm da unidade do repositório.

### 2.3 O que foi testado de verdade

Uma ISO local com **tudo junto** (VirtualDesk e `kalango-fluxosd` do `origin/main` acima, mais os modelos de texto, voz e
visão da seção 4) foi montada com `imagem/construir.sh` e testada com `MEM=4096 imagem/testar-iso.sh instalar` numa VM
UEFI de 4 GB (uma de cada vez): sessão ao vivo, instalação real no disco virtual, primeiro boot do sistema
instalado. **32 verificações passaram, 0 falharam** (com o código e a unidade de antes das mudanças da seção 3 e da seção 5: a VM final não rodou, ver abaixo) (a primeira tentativa, antes de eu mudar o teste, parou em "a VM
não desligou" depois de a instalação terminar bem: a máquina estava com carga 20; a repetição passou). As verificações
novas de `imagem/testar-iso.py` só valem quando o app está na ISO:

- VirtualDesk: nenhuma biblioteca faltando (`ldd`), atalho e ícone, `qemu-system-x86_64`, OVMF, `swtpm` e `qemu-img` no
  sistema; `kalango-virtualdesk ferramenta vm.listar` numa biblioteca vazia responde `"maquinas":[]`; o **`kalangod`
  chama `vm.listar`** e a resposta chega; a **janela abre** na sessão niri da conta instalada e continua de pé 12 s
  depois.
- Fluxos: o soquete `kalango-fluxos.socket` está ativo e o serviço ainda **inativo** antes de qualquer chamada; o
  **`kalangod` chama `agentes.listar`** e o serviço responde (o systemd o sobe pelo soquete); `modelos.listar` pelo
  mesmo caminho lista os modelos locais da ISO como instalados.
- Sem VirtualDesk/Fluxos na ISO (a ISO de CI de hoje) essas verificações só escrevem "não está nesta ISO": a lógica de
  "opcional" (`auto`, `1`, `0`, `KALANGO_IMAGEM_SEM_APPS`) foi exercitada à parte, com o `quer()` isolado.

### 2.4 O que a CI precisa (patch, não aplicado)

`docs/ISO-CI.patch` muda `.github/workflows/release.yml` (a regra 10 do AGENTS.md proíbe mudar workflow num PR de
funcionalidade: ele vai num PR só dele, com `git apply docs/ISO-CI.patch`). O que ele faz:

1. um passo `actions/create-github-app-token` (fixado pelo SHA do commit) que gera um token **somente leitura e de vida curta**
   do GitHub App "KalangoOS Release Reader" (variável `KALANGO_RELEASE_APP_ID`, segredo `KALANGO_RELEASE_APP_KEY`; dono
   `kalangoos`, repositórios `kalango-virtualdesk` e `kalango-fluxos`) e dois `actions/checkout` desses repositórios, por
   https com o token, em commits fixos; sem a variável do App os passos são pulados e a ISO sai como sempre. (As chaves de
   deploy foram descartadas: a organização as desativa.) O token é mascarado pela própria ação; nada o imprime;
2. compila o VirtualDesk (`libgtk-4-dev`, `cargo build --release --locked --workspace`) e o `kalango-fluxosd`
   (`cargo build --release --locked -p kalango-fluxosd`, com o toolchain que o repositório fixa);
3. gera o **código-fonte da GPL** do VirtualDesk no mesmo `if:` (`git archive` do commit fixado em
   `kalango-virtualdesk-<commit>-src.tar.gz`), manda-o ao `construir.sh` (`KALANGO_VIRTUALDESK_FONTE`), coloca-o em
   `dist-iso/` com a ISO, nas somas (`SHA256SUMS-iso.txt`) e, portanto, no **mesmo rascunho de versão**; as notas da versão
   dizem onde ele está. Só a chave do VirtualDesk sem esse passo não publicaria a ISO: o `construir.sh` recusa;
4. passa `KALANGO_VIRTUALDESK_DIR` e `KALANGO_FLUXOS_DIR` ao `construir.sh`, `KALANGO_IMAGEM_PUBLICAVEL=1` (erro em vez
   de aviso para tudo o que falta de atribuição, e **nenhum modelo de IA na ISO**), e o `testar-iso.sh instalar` já roda
   as verificações novas (só valem quando o app está na ISO).
   (A variante `-com-modelos` que a primeira versão deste patch trazia foi tirada: o LFM3 só é baixado.)

**O que o mantenedor precisa fazer (nada disso eu faço):**

- **Ler os repositórios privados**: já existe o GitHub App "KalangoOS Release Reader" (id 5929164, Contents e Metadata só de
  leitura, instalado só nesses dois repositórios), com a variável e o segredo acima em `kalangoos/kalangoos`. O patch usa
  esse App; não há chave de deploy a criar.
- Alternativa que dispensa o App: tornar os repositórios públicos (e então tirar o passo do token e o `token:` dos checkouts).
  Para o VirtualDesk, é também o jeito de cumprir a GPL (seção 2.1).
- Fixar os commits do patch na versão que quiser publicar (o patch usa `origin/main` de 2026-11-24). A unidade do Fluxos
  com sandbox está na branch `unidade-sandbox` do repositório do Fluxos (`fa091ac`, uma mudança só, sobre `7d57280`): depois
  de integrá-la, o commit do patch deve passar a ser o dela.
- Decidir se a ISO passa a levar os dois (um PR do patch, depois de tornar o VirtualDesk público ou de publicar o fonte).

### 2.5 O que isso custa (medido)

Medido comparando a lista de pacotes e o `Installed-Size` da ISO 0.1.0 (532 pacotes) com a desta construção (568):
**+36 pacotes, +133 MiB instalados** (`qemu-system-x86` 66 MiB, `qemu-system-data` 19, `ovmf-*` 21, `qemu-utils` 12,
`ipxe-qemu` 5, o resto bibliotecas pequenas), nenhum removido; mais os binários: `kalango-virtualdesk` 5,1 MiB e
`kalango-fluxosd` 16,4 MiB. Em resumo, uns **+155 MiB descomprimidos** na raiz; a ISO 0.1.0 tem 0,7 GiB. Licenças que
isso traz: QEMU (GPL-2.0 e outras, do Ubuntu), OVMF (BSD-2-Clause-Patent), swtpm (BSD-3-Clause), iPXE (GPL-2.0), com o
`copyright` de cada pacote em `/usr/share/doc/<pacote>/copyright` e o fonte pelo arquivo do Ubuntu. O serviço dos Fluxos
parado não gasta nada; com o VirtualDesk fechado, nenhum processo roda (as máquinas são processos próprios do QEMU).

## 3. O que não está feito, e o cgroup do Fluxos

- Nada foi publicado, nenhuma chave ou segredo foi criado, nenhum repositório mudou de visibilidade, e o workflow não foi
  alterado (só o patch).
- **O cgroup do serviço dos Fluxos (era um bloqueio; corrigido).** O `kalango-fluxosd` sobe sob o gerenciador de usuário:
  `user.slice/user-UID.slice/user@UID.service/kalango.slice/kalango-agentes.slice/kalango-fluxos.service` (medido na VM).
  O que o `kalangod` já reconhecia por `contains("/kalango-agentes.slice")` (a aprovação, o `allowlist`, as ferramentas de
  máquinas) já o pegava. Duas coisas não pegavam, e eram as que importam: a **regra do kernel** (a guarda eBPF só conhecia
  `/kalango.slice/kalango-agentes.slice`, no nível 2) e o `rule_for` (`starts_with` do prefixo, então o serviço caía na
  regra "usuario-local"). Agora: `policy::cgroup_matches` aceita também o caminho sob `user@UID.service`
  (teste de unidade, com casos que não devem casar: sessão da pessoa, `user@` de outro UID, nome parecido); a guarda tem
  um mapa de cgroups de agentes (`CG_AGENTES`, uma tabela hash de id do cgroup para 1, **até 4096 cgroups: o do sistema e um por
  gerenciador de usuário**, sem limite de usuários além disso) com o do sistema e o de cada gerenciador de usuário, que
  o `kalangod` registra assim que o slice aparece (varredura de 1 s; a janela sem proteção é de até 1 s depois de o slice
  nascer), e o programa eBPF olha os ancestrais do processo nos níveis 1 a 8 (um passo por nível, sem laço) e procura cada um no mapa. Isto também fecha a mesma lacuna do caminho `systemd-run --user` do
  próprio `kalangod` (`limits.rs`). **Verificado numa VM (2026-11-26, ISO local publicável, kernel 7.3.4-kalango)**, e o teste achou dois defeitos
  que os testes de unidade não viam: (1) o **verificador do kernel recusava o programa** ("infinite loop detected": o laço
  de 64 passos tinha o contador na pilha, por causa do ponteiro da chave do mapa) e a guarda inteira ficava desligada, sem
  erro no resto do teste; a busca virou oito passos sem laço, um por nível de ancestral (`NIVEL(1)` a `NIVEL(8)` em `guarda.bpf.c`;
  `the_ebpf_program_has_no_loop_and_no_per_user_limit`), e o teste da ISO passou a **falhar** se o LSM bpf está ativo e a
  guarda não carregou; (2) o cgroup dos agentes de uma pessoa nascia junto do primeiro processo do agente, e esse processo
  rodava sem a guarda por até 1 s (a varredura do `kalangod` é de 1 s): uma unidade de usuário vazia e ativa desde o
  início da sessão (`kalango-agentes.slice`, `crates/kalangod/dist/kalango-agentes-usuario.slice`) já o cria antes de
  qualquer agente. Resultado na VM: fora do slice dos agentes `~/.ssh` abre; dentro dele, pelo gerenciador de usuário, o
  kernel nega (`Operation not permitted`). A janela que resta: o primeiro segundo depois de a sessão começar, antes de
  qualquer agente existir.
  **A guarda e o banco dos Fluxos** (achado da segunda VM, 2026-11-27): com a guarda de fato ativa e o cgroup dos agentes
  existindo desde o início da sessão, o `kalango-fluxosd` (que roda na fatia dos agentes, porque é por ela que a política do
  `kalangod` o reconhece) **não abria o próprio banco** (`~/.local/share/kalango/fluxos` é pasta protegida dos agentes): o
  serviço falhava ao subir. Antes isso passava despercebido porque a guarda estava desligada (o verificador recusava o programa)
  e, depois, porque a primeira abertura caía na janela de 1 s.
  **Decisão** (a revisão de segurança derrubou cada isenção que tentei): uma exceção para o serviço, seja por cgroup (um cgroup
  irmão, o cgroup folha, o ancestral), por programa (o inode do `kalango-fluxosd`) ou por PID, pode ser contornada por um
  processo da mesma pessoa que entre no cgroup (`cgroup.procs`), copie o programa ou o execute com `LD_PRELOAD`; e a exceção
  por PID só existe depois de o serviço nascer, que é justamente quando ele abre o banco. Por isso **não há isenção**: a pasta
  `~/.local/share/kalango/fluxos` (e só ela: `FORA_DA_GUARDA_DO_KERNEL` em `guard.rs`) sai da guarda do kernel e continua
  protegida dos agentes pela política do `kalangod` e pelo Landlock (`policy::KALANGO_PROTECTED`, que o teste confere). O que
  se perde: um processo de agente que escapasse do Landlock (sem Landlock, na fatia dos agentes) abriria o banco dos Fluxos;
  ele já escapa da guarda do kernel saindo da fatia (a guarda é por cgroup), então a guarda nunca foi a fronteira. Os 7 outros
  protegidos, a pasta do Mind e `~/.ssh` incluídos, seguem na guarda do kernel. **Para fechar esse resto de verdade** é preciso
  outra identidade: o serviço dos Fluxos como outro usuário do sistema, dono da pasta (decisão dos mantenedores; não feita aqui).
  Provado na VM: com a guarda ativa o serviço sobe, abre o banco e responde `agentes.listar`, e um comando na fatia dos agentes
  continua sem abrir `~/.ssh` nem a pasta do Mind.
  **Limite e falha fechada**: a primeira versão guardava 64 usuários numa tabela e os excedentes ficavam sem proteção, em silêncio.
  Agora o limite é o do mapa (4096 cgroups de agentes) e, se um dia passar disso, o `kalangod` conta quantos não couberam
  (`plano_agentes`), `kernel.seguranca` mostra `guarda_ebpf_completa: false` e a linha do tempo recebe o alerta "a guarda cobre só
  N de M cgroups de agentes" (testes `a_hundred_users_all_get_the_guard_and_an_overflow_is_counted` e
  `the_plan_adds_the_new_ones_removes_the_gone_ones_and_ignores_zero_and_repeats`). **Ainda não provado numa VM**: o programa
  novo (hash + oito níveis) compila, mas o verificador do kernel só o vê numa VM; é o que o `agents_guard` confere.
- **Unidade do Fluxos com sandbox** (repositório do Fluxos, branch `unidade-sandbox`, `fa091ac`): `PrivateTmp`,
  `ProtectSystem=strict` com `ReadWritePaths` só do que o serviço guarda (`~/.local/share/kalango`, `~/.config/kalango`,
  `~/.local/state/kalango` e a pasta de execução), `RestrictAddressFamilies=AF_UNIX AF_INET AF_INET6`, `LockPersonality`,
  `SystemCallFilter=@system-service`. Verificado: um serviço transitório com essas mesmas propriedades sobe, guarda um
  fluxo, roda o fluxo (`done`, saída `ola`) e lista a execução; e a unidade com o sandbox subiu pela ativação do soquete na VM de 2026-11-26 (o serviço ficou no `kalango-agentes.slice` do gerenciador de usuário). Essa unidade ainda não está no `main` do repositório do Fluxos (só na branch `unidade-sandbox`): o commit que o patch fixa precisa conter a unidade antes de a ISO ser publicada.

## 4. Modelos dentro da ISO: só uma opção local de desenvolvimento

**Não serve para publicar.** A ISO publicada fica sem modelo (decisão acima); o `construir.sh` com
`KALANGO_IMAGEM_PUBLICAVEL=1` **recusa qualquer modelo** (`KALANGO_IMAGEM_TODOS_MODELOS`, `KALANGO_IMAGEM_MODELOS`, ou um
arquivo na pasta de modelos da imagem), e o workflow põe essa variável. O que existe, para quem monta uma ISO de teste:

- **Escolher o que entra** (`imagem/construir.sh`): `KALANGO_IMAGEM_TODOS_MODELOS=1` ou
  `KALANGO_IMAGEM_MODELOS="arquivo1.gguf arquivo2.gguf"` (exatamente esses, da pasta `KALANGO_MODELOS`; um arquivo que falta
  é erro). O `-iso-level 3` vem do tamanho do squashfs (acima de 4 GB).
- **Conferência e aviso** (`imagem/licencas-modelos.py` + `imagem/licencas-modelos.json`; os textos das licenças ficam em
  `sessao/dist/share/doc/kalango/modelos/`): cada arquivo da pasta (não só `.gguf`) é conferido contra o catálogo (nome,
  tamanho e SHA-256); a ISO leva `/usr/share/doc/kalango/modelos/LICENCAS.txt`. O JSON marca `"somente_download": true`
  para LFM3/d1, Llama e Gemma e `"aprovado": false`: com um deles dentro, a construção avisa "só para uso local".
- **Sistema instalado**: a fila de downloads do shell conta o que está em `/usr/share/kalango/modelos` como instalado
  (`Queue::set_system_dirs`) e o passo "Modelos de IA" do instalador mostra "já está no sistema" (`Chip::InSystem`).
- Um arquivo de uma versão do GitHub tem no máximo 2 GiB: uma ISO com modelos nem caberia no rascunho da versão.

## 5. A licença do modelo, antes de baixar (feito)

Os modelos cuja licença não está na lista do AGENTS.md (LFM Open License v1.0, para LFM3, LFM3 Audio, LFM3 VL, Omni e d1;
também Llama e Gemma, se entrarem no catálogo) exigem **aceite explícito** antes do download; os de Apache-2.0 (Qwen3) só
mostram o aviso.

- **O que a pessoa vê** (instalador, passo "Modelos de IA"; shell, ao baixar de Ajustes ou da Central): "Licença do
  modelo", um resumo em português simples (uso, cópia e compartilhamento permitidos; uso comercial licenciado só enquanto a
  receita anual for menor que US$ 10 milhões; "o texto completo prevalece sobre este resumo"), "Ler a licença completa" (o
  texto inteiro), uma caixa "Li e aceito a licença" **obrigatória**, "Baixar" desligado até marcá-la e "Pular: baixar
  depois". Textos em `kalango-modelos::licenca::textos`, no catálogo pt-BR.
- **O texto completo**: a LFM Open License v1.0 permite reproduzir e distribuir o texto (seção 4 da própria licença: quem
  distribui dá uma cópia dela), e o repositório já a trazia como `imagem/licencas-modelos/`; agora ela vai em toda ISO, em
  `/usr/share/doc/kalango/modelos/LFM-Open-1.0.txt` (versão "1.0"), junto do texto da Apache-2.0 do Qwen3. Llama e Gemma
  não têm texto no repositório: a tela mostra o endereço oficial.
- **O registro**: `~/.config/kalango/modelos-licencas.json`, uma entrada por modelo, licença, **versão da licença** e data.
  O instalador grava o mesmo arquivo para a conta nova (o plano leva `licencas`; o motor recusa instalar se um modelo
  escolhido não tem aceite válido, e descarta registros de versão ou licença que não são os vigentes). Em Ajustes, cada
  modelo aceito mostra "Licença aceita em AAAA-MM-DD · ver".
- **Sem aceite não baixa, nem por outro caminho**: a **fila de downloads** (`kalango-modelos::queue`, o único lugar por onde
  todo download passa) recusa o modelo (`Failure::LicenseNotAccepted`, "licença não aceita") quando falta o aceite ou ele é
  de uma versão antiga da licença; um modelo que já está no disco, ou que o sistema traz, não é bloqueado.
- **Testes que falham sem isso**: `a_model_whose_licence_is_not_accepted_is_refused_by_the_queue_and_goes_on_after_the_acceptance`
  e `a_new_licence_version_asks_again_and_a_model_already_on_disk_is_not_blocked` (fila),
  `an_acceptance_is_per_model_licence_and_version` (registro), `a_licence_that_asks_for_acceptance_blocks_continuing_until_accepted`
  (instalador), `the_engine_refuses_models_whose_licence_was_not_accepted_and_records_the_accepted_ones` (motor) e
  `a_licence_not_accepted_offers_the_download_which_asks_for_it` (shell).
- **O desenho** (kalangoos/design, `a32d1e0`, página "35 · Licença do modelo (LFM3)"). Seguido: o cartão de licença com borda
  âmbar (título "Licença do LFM3 · LFM Open License v1.0", "Resumo em linguagem simples", quatro linhas com ✓ ⚠ ⓘ, "Ler a licença
  completa" e "texto original (inglês) · v1.0"), a caixa "Li e aceito a licença do LFM3 / Obrigatório para baixar os modelos LFM3 ·
  fica registrado só neste computador", "Pular: baixar depois", a **folha com o texto completo** (o texto real da licença, com
  a fonte, "Copiar texto" e "Fechar"), o diálogo "Baixar LFM3 1.7B" de Ajustes/Central (modelo, cartão, caixa, nota "Sem modelo
  os agentes continuam desligados…", Cancelar e "Baixar 1,2 GB" desligado até aceitar), e "Licença aceita em … · ver" com
  **"Revogar o aceite"** ("Remover modelos LFM3 e revogar": remove os modelos da licença e apaga o registro). **Passo do instalador**: abre no cartão do LFM3 1.7B
  ("recomendado", 1,2 GB, "roda nesta máquina · LFM Open License v1.0"), a licença, "Li e aceito" e "Pular: baixar depois"; as quatro
  fontes e a lista dos cinco modelos continuam, mas dentro de "Outras fontes e modelos" (recolhido). Diálogos de Ajustes seguem a largura
  da janela (variantes estreitas) e o de um modelo instalado mostra o estado ("Instalado e verificado"), o aceite e "Revogar o aceite".
  **Não feito**: as telas de download dentro do instalador (progresso por arquivo com pausar/retomar, erros "sem rede / sem espaço / soma
  não confere") e a de Qwen3 só com aviso: o instalador não baixa nada (grava a escolha e o sistema instalado baixa depois), então
  não há o que mostrar ali; o Qwen3 não está entre os cinco modelos do instalador. O que foi feito nesta rodada **não foi compilado nem
  visto numa captura** (a máquina estava parada): `rustfmt` confirma só a sintaxe; o build, os testes e as capturas lado a lado ficam
  para depois do reinício. O token novo `cor/legenda` não foi necessário.

## 6. Kalango Mind dentro da ISO

O Kalango Mind (`kalangoos/kalango-mind`, GPL-3.0-or-later) entra como o Remote e o Audio: num commit fixo (`MIND_REF` no
`release.yml`), compilado num job próprio com cache e manifesto das peças, e copiado pelo `imagem/construir.sh`
(`KALANGO_MIND_DIR`; `KALANGO_IMAGEM_SEM_APPS=1` o tira junto com os outros). O que vai:

- `/usr/bin/kalango-knowd` (o serviço), `/usr/bin/kalango-mind` (a linha de comando da pessoa) e `/usr/bin/kalango-mind-app`
  (o app), 17,6 MB juntos antes da compressão;
- as unidades de usuário do próprio repositório do Mind, `kalango-knowd.socket` e `kalango-knowd.service`, em
  `/usr/lib/systemd/user/`, com o soquete ligado (`sockets.target.wants`) só nas contas de gente (`ConditionUser=!@system`:
  a tela de entrada não ganha um banco). O systemd só abre `$XDG_RUNTIME_DIR/kalango/know.sock` (0600); o serviço sobe na
  primeira conexão, fora da fatia dos agentes (`Slice=app.slice`), e sai sozinho depois de 10 min sem pedidos. Quem não
  quiser o Mind na própria conta: `systemctl --user mask --now kalango-knowd.socket`;
- os limites por cima da unidade (`imagem/mind/kalango-knowd-limites.conf`): `CPUWeight=20`, `OOMScoreAdjust=500`,
  `IOWeight=20` e `ManagedOOMMemoryPressure=kill`, além do `MemoryHigh=256M`, `MemoryMax=512M`, `Nice=10` e da classe de
  disco `idle` da unidade. O trabalho pesado (importar e sincronizar um cofre, importar a Memória, exportar, e a
  sincronização dos cofres vigiados) o serviço roda num processo próprio, um trabalho por vez, cada um num escopo
  `kalango-conhecimento-<pid>-<n>.scope` da `app.slice` preso ao serviço, com os limites do plano do Mind
  (`PLANO.md`, seção 15: `MemoryHigh=512M`, `MemoryMax=768M`, `CPUWeight=20`, `IOWeight=20`, `ManagedOOMMemoryPressure=kill`,
  `nice` 10, `oom_score_adj` 500). O peso de disco chega ao cgroup porque o gerenciador de cada pessoa recebe o
  controlador `io` (seção 6.4); o kernel o aplica com o escalonador BFQ ou com o iocost, e o disco da VM usa o `none`;
- a pasta do banco, `~/.local/share/kalango/mind` (0700), nasce com a conta (`/etc/skel`): a guarda do kernel do
  `kalangod` a conhece desde o começo da sessão, em vez de aprendê-la até 15 s depois de o serviço criá-la;
- o atalho `os.kalango.Mind.desktop` (nove idiomas) com o ícone do app (`hicolor/128x128`, também como `kalango-mind`, o
  nome que a janela pede) e a entrada na prateleira da Central de Apps: com o app instalado, o cartão dele com "Abrir"; sem ele (o Mind não está em
  nenhum catálogo do Flatpak), a busca ainda acha o cartão, sem botão, com "Não instalado · vem com o KalangoOS" — é o
  que o "Abrir a Central de Apps" do cartão da Memória busca;
- em `/usr/share/doc/kalango/mind/`, pelo mesmo `inventario` do VirtualDesk e dos Fluxos: a licença, o `NOTICE`, as crates
  com a licença de cada uma (`DEPENDENCIAS.txt`, de `imagem/lista-crates.sh`, que o job do Mind roda onde elas estão
  baixadas) e o commit, com os avisos de árvore suja ou de binário mais velho que o commit.

As pastas do Mind (`~/.local/share/kalango/mind` e `%t/kalango/mind-confirm`) já eram protegidas pelo `kalangod`
(`MIND_PROTECTED`, #70 e #71).

### 6.1 O portal e os apps que o Mind abre (consertado para toda a sessão)

O app do Mind abre diálogos e arquivos pelo portal (`docs/TELAS.md` do Mind, seção 5.4): "Escolher outra pasta…" pelo
`FileChooser`, "Ver o registro" e "Abrir a pasta" pelo `OpenURI`. Na imagem isso não funcionava, para nenhum app:

- a cópia de `sessao/dist/share` trocava o `gtk.portal` e o `gnome-keyring.portal` dos pacotes por links para si mesmos (os
  links servem à sessão de desenvolvimento): o portal não carregava o GTK, e sem ele não havia `OpenURI`;
- o `niri --session` põe `XDG_CURRENT_DESKTOP=niri` no ambiente do systemd da pessoa antes de avisar que subiu, e o bloco
  `environment` do `niri.kdl` vale só para o que o niri abre. O shell (`kalango-shell.service`), os apps que ele abre e o
  portal nasciam com `niri`, sem `GDK_DEBUG=portals` e sem `GTK_USE_PORTAL=1`: o portal não lia o
  `kalangoos-portals.conf` (sem o seletor do KalangoOS e sem `Settings`), nem a lista `kalangoos-mimeapps.list`, e o GTK
  dos apps nem passava pelo portal.

Agora os links da sessão de desenvolvimento ficam fora da imagem (os que apontam para o próprio sistema e os que ficariam
quebrados nela), e um drop-in do `niri.service` põe o bloco `environment` do `niri.kdl` no ambiente do systemd e do D-Bus
logo depois de o niri subir, antes de `graphical-session.target`: o mesmo ambiente da sessão de desenvolvimento e da de
teste (`sessao/isolada.sh`). A tela de aprovação, que ninguém pode inspecionar (`PR_SET_DUMPABLE=0`), também não é
identificada pelo portal, que recusava os pedidos que o GTK dela faz ao subir (os ajustes e um monitor de inibição) e
deixava dois avisos no diário a cada login. Ela não abre arquivos nem links e lê o tema do arquivo do KalangoOS: a
unidade dela desliga os portais do GTK (`GDK_DEBUG=no-portals`), e ela não pede mais nada ao portal. O Kalango Remote,
que também ninguém pode inspecionar, faz o mesmo por conta própria desde o `kalangoos/kalango-remote#18` (o `REMOTE_REF`
da release): o GTK dele não pede nada ao portal, o tema vem do arquivo do KalangoOS, e o "Importar chave existente" pede
o seletor por um processo auxiliar do mesmo programa (`kalango-remote --choose-file`), que o portal identifica como o
Remote (`os.kalango.Remote`) porque roda no escopo dele.

E a imagem não tinha o índice dos apps por tipo de arquivo (`/usr/share/applications/mimeinfo.cache`, do
`desktop-file-utils`): o GIO não achava app nenhum para um tipo, nem o Editor para um texto. O portal só abre um arquivo
sem perguntar quando há um único app candidato para o tipo, ou depois de a pessoa escolher o mesmo três vezes
(`open-uri.c` do xdg-desktop-portal 1.21); sem candidatos, ele perguntava sempre, com o diálogo do GTK, e o "Abrir com"
dos apps ficava sem lista. Agora o `desktop-file-utils` vai na imagem (o gatilho dele refaz o índice a cada app
instalado depois) e um passo da montagem o refaz depois da camada do KalangoOS. Uma pasta vai sempre para o app padrão
(`inode/directory`, o Arquivos). Um tipo com mais de um app candidato (um texto, com outro editor instalado) pergunta
com o "Abrir com" do KalangoOS (`AppChooser` no portal do shell, `app_chooser.rs`, desenho "Abrir com · portal do
sistema"): o último app usado já marcado, ↑ ↓ e Enter, e "Lembrar para arquivos .md" grava o padrão do tipo no
`mimeapps.list` e avisa o portal (tabela `desktop-used-apps`), que para de perguntar.

### 6.2 O que a VM provou (rodadas de 2026-12-11 a 2026-12-18)

`imagem/testar-iso.sh instalar`, nas partes `ao-vivo` e `instalado` (kernel 7.3.4-kalango, eBPF LSM ativo): com uma ISO
montada localmente e na esteira da release, que monta a ISO e roda a mesma lista numa VM com rede. As fotos da tela da
VM ficam na pasta da rodada (`target/iso/teste-*/`); a esteira as guarda quando a rodada falha.

A última rodada local (18/12) usou a ISO do commit 709da8b com o Mind de 073b1ce (o `MIND_REF`), o Remote de c48d025
(o `REMOTE_REF`, com o kalango-remote#18), o Audio de 3e68e34 (o `AUDIO_REF`) e o niri do fork no commit fixado em
`imagem/dependencias.sh` (cfc21a0), com os três modelos que o plano do teste escolhe dentro dela (texto, voz e visão,
por `KALANGO_IMAGEM_MODELOS`: uma ISO só local). A VM tinha rede, e o `imagem/testar-iso.sh instalar` rodou como está
no repositório: as 94 conferências passaram, as de DNS inclusive (ao vivo e no sistema instalado), que as rodadas de
11 a 15/12, numa VM sem rede, não tinham como passar. Doze programas do sistema instalado (o shell, o `kalangod`, o
motor, a tela de aprovação, o instalador, o niri, o Remote e o núcleo dele, o Audio e os três do Mind) foram conferidos
pelo SHA-256 contra os compilados desses commits; o núcleo do Remote veio de uma compilação de antes, do commit
2d962ab, e nada dele mudou até o c48d025.

Uma primeira rodada do mesmo dia parou em 93 de 94. A conferência do "Importar chave existente" do Remote, que nunca
tinha rodado, procurava a linha do auxiliar com um `$` que não casa antes do `\r` com que o console serial termina
cada linha: tudo o que ela olha estava certo. A expressão foi corrigida, e a rodada seguinte, com a mesma ISO, é a das
94. Dessa rodada em diante o tom que o Audio grava é conferido também pela frequência.

- **Os arquivos**: os três programas sem biblioteca faltando, as unidades e os drop-ins, o atalho, os ícones, a pasta de
  `/etc/skel`, a licença, o `NOTICE`, as crates e o `COMMIT` igual ao `MIND_REF` do `release.yml`; a condição que deixa as
  contas de sistema, como a da tela de entrada, sem o soquete é conferida no arquivo (a sessão da tela de entrada não).
- **O serviço sob demanda**: o soquete aberto (0600) e o serviço **parado** até o primeiro pedido; o primeiro pedido da
  linha de comando da pessoa o sobe, e é ele que responde, em `app.slice/kalango-knowd.service`, com `memory.high`,
  `memory.max`, `cpu.weight` e `oom_score_adj` valendo no kernel; **7,6 a 8,4 MB** de RAM depois de responder (8,4 MB em 18/12).
- **O portão, pelo caminho por onde os agentes desta imagem chegam ao sistema** (o `kalangod`, com a pessoa aprovando
  cada chamada). Primeiro os controles: um comando lê e escreve numa pasta de trabalho, a ferramenta de arquivos lê um
  arquivo da pessoa, as variáveis que o próprio comando põe (`env`) chegam a ele, e o mesmo `systemd-run --user` roda
  quando a pessoa o pede, de fora da caixa. Depois, `arquivos.ler` e `tarefas.executar` **não** leem o código de
  confirmação; a linha de comando do Mind **não** abre o banco sozinha (Landlock) e, com `XDG_RUNTIME_DIR`, **não**
  alcança o serviço pelo soquete (recusado ao conectar); um comando **não** grava, apaga, renomeia nem cria arquivo na
  pasta do banco ou na do código, nem elo para arquivos da pasta do banco (Landlock; um elo para o código, que fica em
  outro sistema de arquivos, nem chega ao Landlock); e **não** sai da caixa pelo systemd da pessoa, nem com o endereço do
  barramento (nenhum soquete local fora da caixa: o Landlock, nos kernels com a versão 9 dele, ou o seccomp).
- **Na fatia dos agentes do systemd da pessoa** (onde o serviço dos Fluxos roda o trabalho dos agentes quando está na
  imagem; aqui só valem a guarda eBPF e a recusa do próprio serviço a quem vem dessa fatia): um comando roda ali (o
  controle), e um processo **não** abre o código, o banco nem um arquivo das pastas deles, para ler ou escrever, pelo
  caminho deles, **não** é atendido pelo serviço (que o recusa pela fatia) e **não** confirma (o código não chega a ele). A guarda não é uma fronteira
  (seção 6.3): uma abertura recusada que criaria um arquivo novo deixa o arquivo vazio na pasta, porque ele é criado antes
  da abertura que ela confere.
- Depois de tudo isso o item segue pendente, e a pessoa o confirma com o código, que some.
- **O app** abre pelo atalho com o ambiente do shell (como o lançador o abre), com a janela `os.kalango.Mind` no niri e o
  ícone na dock (foto `mind-app.png`); o lançador o mostra e a Central de Apps o tem como instalado, pelo
  que os dois leem do GIO da sessão (`apps.rs` e `app_store_data.rs`), sem foto dessas telas.
- **A Central de Apps com e sem o app** (18/12, à mão, fora da lista do teste; duas fotos da tela da VM): a busca por
  "Mind" (`kalango-shell loja Mind`) mostra o cartão do Kalango Mind com "Abrir"; com o atalho tirado de
  `/usr/share/applications` (o que a Central lê como instalado) e posto de volta depois, o GIO da sessão deixa de ter o
  app e a mesma busca mostra o cartão sem botão, com "Não instalado · vem com o KalangoOS".
- **O portal**: o da sessão usa o `kalangoos-portals.conf` e carrega os backends sem link quebrado, e nem o diário da sessão
  nem o do app trazem uma recusa dele. Com o mesmo pedido que o app faz (um script
  na sessão, não um clique no app), um registro abre no Editor sem perguntar (`OpenURI.OpenFile`), "Abrir a pasta" (a
  pasta de dados do app, `~/.local/share/kalango`) abre o Arquivos (`OpenURI.OpenDirectory`)
  e "Escolher outra pasta…" abre o seletor do KalangoOS (`FileChooser`, janela `os.kalango.Seletor`, foto
  `mind-seletor.png`); a escolha de uma pasta nele não foi exercitada.
- **"Ver o registro" e "Salvar a exportação"**, pelas ações do app (`show-log` e `export-json`, as mesmas dos botões,
  chamadas pelo barramento da sessão): com o serviço subido pelo soquete, o registro que abre no Editor é a cópia do
  diário da pessoa (0600), com as linhas do serviço e as do trabalho de fundo; a exportação abre o diálogo de salvar do
  KalangoOS pelo portal (`FileChooser.SaveFile`, foto `mind-salvar.png`), e o Enter grava o JSON na pasta Documentos.
- **O trabalho pesado do Mind num escopo próprio**: a importação de 6000 notas inventadas roda no binário do serviço
  (`/proc/<pid>/exe --background-job`), num escopo `kalango-conhecimento-<pid>-<n>.scope` da `app.slice` preso ao
  serviço (`BindsTo=`), com `memory.high` 512 MB, `memory.max` 768 MB, `cpu.weight` 20, `io.weight` 20, `nice` 10,
  `oom_score_adj` 500 e `ManagedOOMMemoryPressure=kill`; pico de **53 a 67 MB** no escopo e **5,8 a 6,0 s** do pedido à
  resposta nas duas rodadas de 18/12 (63 MB e 7,0 s em 15/12).
- **O `systemd-oomd` e o trabalho do Mind** (`mind_oomd`, 18/12, a primeira vez): com uma importação de 20000 notas
  inventadas abrindo o escopo do trabalho, um processo que quer mais que o `MemoryHigh` do escopo (512 MB) e menos que o
  `MemoryMax` dele, e que lê um arquivo próprio sem parar, é posto nesse escopo de fora, como root. O `systemd-oomd`
  encerra só esse escopo (`kalango-conhecimento-<pid>-<n>.scope`, a única linha `Killed` do diário dele), 43 a 44 s
  depois do começo da conferência; o serviço do Mind segue o mesmo processo e responde, e o niri, o shell e a tela de
  aprovação seguem os mesmos processos. A pressão vem de fora, não de um cofre de verdade (seção 6.3).
- **A sessão**: o gerenciador da pessoa tem o controlador `io`; o `systemd-oomd` está ligado e vigia a `app.slice`, a
  unidade do Mind e as fatias dos agentes, nunca a `session.slice` nem o gerenciador inteiro (`oomctl dump`), e não
  vigia o swap; o niri, o shell e a tela de aprovação ficam na `session.slice`; o shell de uma aba do Terminal aberto
  pelo shell nasce num escopo `kalango-aba-<token>.scope` da `app.slice`, filho do processo do shell (o nome sem id de
  app, conferido em 18/12; o VTE não pede o escopo dele). Um app de teste na `app.slice` que força
  pressão de memória é encerrado pelo `systemd-oomd` em cerca de 40 s, sozinho: o niri, o shell e a tela de aprovação
  seguem os mesmos processos. O `systemd-oomd` ocupa **7,6 MB** de RAM (RSS).
- **O Remote e o Audio no ambiente novo da sessão**: os dois abrem pelo lançador do shell, cada um no seu escopo da
  `app.slice`, com `XDG_CURRENT_DESKTOP=KalangoOS`, `GDK_DEBUG=portals`, o soquete do niri e o `WAYLAND_DISPLAY`, sem
  variável de carregador, e as janelas ficam de pé; a captura de tela do niri segue atrás da lista do `kalangod`; o
  "Importar sessão" do Audio abre o seletor do KalangoOS pelo portal (foto `audio-seletor.png`) e o Esc o fecha com o
  app de pé. O Audio grava o som de um app: uma sessão dele que captura o `pw-play` (um tom inventado, numa saída nula
  do PipeWire, porque a VM não tem placa de som) grava o tom num arquivo, com o `pw-record` no escopo do Audio na
  `app.slice`. Em 18/12 o arquivo foi conferido: o tom tocado tem 440 Hz e 12000 de pico, e o gravado tem 33,8 s,
  pico 12000 e **437,1 Hz** contados pelas passagens por zero no trecho do tom (a conferência aceita 10 Hz de folga). A
  diferença são buracos de silêncio na gravação (seção 6.3). O "Importar chave existente" do Remote pede o seletor por
  um processo auxiliar do mesmo programa
  (`kalango-remote --choose-file`); o teste roda esse auxiliar à mão, como o botão o roda (não clica no botão), no
  escopo do Remote e com o ambiente que o app lhe dá: ele abre o seletor do KalangoOS (foto `remote-seletor.png`), o
  portal conhece quem pede como `os.kalango.Remote`, o arquivo escolhido com ↓ e Enter volta como o caminho dele, e o
  Esc volta como cancelado com o Remote de pé. Com o Remote de c48d025 (18/12) o GTK dele não pede nada ao portal: o
  diário dele não tem nenhuma linha do portal (as rodadas até 15/12, com o Remote de antes, tinham as leituras do
  próprio GTK ao subir, `Failed to read portal settings` e `Creating a portal monitor failed`).
- **O servidor do modelo local**, numa ISO montada com os modelos (a publicada não traz modelos): o `llama-server`
  que o motor sobe fica num escopo `kalango-modelo-<pid do motor>-<n>.scope` da `app.slice`, com o motor na unidade do
  shell (`session.slice/kalango-shell.service`) e cerca de **2,2 GB** de RAM (RSS) depois de carregar o LFM3-1.7B. A
  conferência, que falhou em 15/12 por não chegar a ler o cgroup do motor, passou nas duas rodadas de 18/12, com o
  motor anotando o cgroup dele.
- **O portal ao subir**: nem o diário da sessão ao vivo nem o do sistema instalado trazem um pedido ao portal sem o
  backend do KalangoOS, uma espera pelo shell, um aviso de nome do backend ou uma recusa do portal a um programa da
  sessão, o Remote inclusive desde 18/12 (a tela de aprovação, que o portal também não pode
  inspecionar, deixava duas a cada login antes do `GDK_DEBUG=no-portals`); a mesma busca, na VM, acha cada aviso desses
  que as imagens de antes deixavam no diário.

**Ainda não rodou na VM** (está no código, mas o `imagem/testar-iso.py` não tem conferência para isto):

- os escopos `kalango-email-<token>` e `kalango-terminal-<token>`, do `xdg-email` e do terminal de fora que a pessoa
  escolheu: a imagem não traz app de e-mail nem outro terminal, e nenhuma rodada os abriu;
- o botão "Importar chave existente" do Remote clicado de verdade (o teste roda o auxiliar à mão) e a captura de tela
  do Remote numa sessão aceita;
- a Central de Apps numa imagem montada sem o Mind: a conferência de 18/12 tirou só o atalho do app, à mão;
- a ISO de 18/12 é local e traz modelos: a publicável (sem modelos, montada pela esteira com esses mesmos commits)
  não rodou.

### 6.3 O que segue aberto

- **A guarda eBPF não é uma fronteira** (como já dito na seção 3 sobre os Fluxos): ela confere a abertura de um arquivo
  pelo caminho protegido, e vale por cgroup. Quem fecha a pasta do Mind para os agentes desta imagem é o Landlock e o
  seccomp do `kalangod`, provados acima. Falhas nessa camada se relatam pelo caminho do `SECURITY.md`. Dois commits
  antigos do pull request #77 (b26263e e da66706), que seguem acessíveis pelas referências do pull request no GitHub,
  descrevem como passar pela guarda; o mantenedor os aceitou como estão (decisão de 2026-12-16), justamente porque a
  guarda não é uma fronteira e o que fecha a pasta do Mind é o Landlock e o seccomp.
- O portal perguntava com o diálogo do GTK quando um tipo de arquivo tinha mais de um app (seção 6.1); desde então o
  shell tem o próprio `AppChooser` (o "Abrir com" do KalangoOS), declarado no `kalango.portal` e no `kalangoos-portals.conf`.
- O botão "Abrir o Kalango Mind" (seção 5.4 do `TELAS.md` do Mind) está no cartão do Mind na Central › Memória,
  desenhado na página 17 do Design System; sem o app instalado, o cartão diz isso e oferece a Central de Apps.
- O peso de disco vale no cgroup, mas o kernel só o aplica com o BFQ ou com o iocost; a imagem não troca o escalonador
  dos discos (o `none` dos NVMe e da VM, o `mq-deadline` dos SATA), uma decisão de desempenho para o sistema todo.
- O `systemd-oomd` encerrando o escopo do trabalho do Mind foi provado em 18/12 (`mind_oomd`, seção 6.2) com a
  pressão posta de fora: um processo do teste dentro do escopo. Um cofre de verdade grande o bastante para o próprio
  trabalho passar do `MemoryHigh` não foi provocado na VM (o Mind confere, nos testes dele, que um trabalho encerrado
  vira erro e não é refeito).
- **O Audio deixa buracos na gravação do som de um app.** Na VM de 18/12, a gravação de 9,5 s do tom de 440 Hz, lida
  amostra por amostra, tem 2 buracos de 10 ms de silêncio exato (480 amostras cada, o tamanho do bloco que o Audio
  mistura a cada 10 ms); sem eles o tom mede 440,02 Hz, com eles 439,09 Hz (437,1 Hz na rodada do teste, que não
  contou os buracos). O que o código mostra (`src/audio.rs` do Audio, `Stream::start_app`): o bloco é completado com
  zeros quando a fila do `pw-record` ainda não tem as amostras; que essa seja a causa não foi provado, nem medido
  fora da VM (sem placa de som, com uma saída nula do PipeWire). Segue aberto no kalango-audio.
- **A oferta de fonte do niri.** A conferência do `imagem/construir.sh` tentava aplicar os `sessao/niri/*.patch` sobre
  o commit do niri compilado; com o fork `kalangoos/niri` no commit fixado, que já traz as mudanças, os patches não
  aplicam, e a montagem local de 18/12 avisou que o niri não batia. Na esteira a montagem nem tem a pasta do fonte (só
  o binário, do cache): o `FONTE.txt` sairia com "commit desconhecido", e com `KALANGO_IMAGEM_PUBLICAVEL=1` (que o
  `release.yml` de hoje não põe; o `docs/ISO-CI.patch` põe) a montagem pararia. Isso foi lido no workflow e no script,
  não visto numa rodada da esteira. A conferência agora é o `imagem/niri-confere.sh`: aceita o binário que diz ter
  saído do commit fixado em `imagem/dependencias.sh` sem mudanças (`niri --version` traz o commit, e `-modified` quando
  a árvore tinha mudanças), com a pasta do fonte, se houver, nesse commit e limpa; ou o niri original com os patches
  aplicados à mão, e então o binário tem de dizer o commit (ou a tag) dessa pasta com `-modified`: a conferência de
  antes olhava só a pasta, e aceitava um binário compilado de outra coisa. O `-modified` não diz com quais patches o
  binário foi compilado (um binário feito com parte deles passa igual): por isso esse segundo modo vale só para a
  montagem local, com um aviso de que a oferta de fonte não está conferida, e com `KALANGO_IMAGEM_PUBLICAVEL=1` só o
  fork é aceito. `HEAD`, nome de ramo e commit de menos de 7 letras antes do `-modified` são recusados. Uma pasta que
  não é um checkout do git e tem mais que o binário e os três arquivos da sessão, um arquivo que o git foi mandado
  não olhar e um arquivo ignorado fora da `target` são recusados. O
  `FONTE.txt` passa a dizer o commit e o endereço do fork. Conferido com `imagem/testar-niri-confere.sh` (36 casos,
  com pastas e binários inventados, que a CI roda por um teste da crate do instalador) e com os dois niri desta
  máquina (o do fork, aceito; o original antigo com patches a menos, recusado); a ISO não foi montada de novo com ela.
  O que identifica o binário é só o que ele imprime: um niri compilado com `NIRI_BUILD_COMMIT` posto à mão diz o que
  mandaram.
- O `systemd-oomd` só encerra com pressão **e** com páginas sendo recuperadas na fatia (ele confere as duas coisas). Um
  app de teste que só segurava memória, parado no teto dele, deixou a `app.slice` com 98% de pressão por 3 minutos numa
  rodada da VM sem nada ser encerrado: sem swap, não havia o que recuperar. O app de teste agora tem um segundo processo
  que lê um arquivo dele, como um app de verdade tem páginas de arquivo; um app que só segure memória anônima, sem swap,
  fica com o OOM do kernel.
- O `systemd-oomd` avisa ao subir que a VM não tem swap ("memory pressure usage will be degraded"): ele age pela PSI
  de memória, que vale sem swap; a imagem não cria swap.
- Um programa à parte que o portal abre fica no cgroup do `xdg-desktop-portal`, na `session.slice`: fora da vigia do
  `systemd-oomd`, e encerrado junto se o portal reiniciar. Isso acontece quando outro app pede ao portal para abrir um
  arquivo ou um endereço com um app de terceiros (o Mind abrindo um link, por exemplo), e quando o shell abre um arquivo
  de um tipo com mais de um app, ou sem nenhum, enquanto o portal ainda pergunta (o "Abrir com" pergunta qual usar, e o
  portal abre o escolhido). Depois que a pessoa escolhe o mesmo app tantas vezes quanto o limite, ou usa "Lembrar", o
  shell abre ele mesmo, no escopo (seção 6.4). Os apps do sistema não passam por isso; os de terceiros precisariam de
  um escopo pedido pelo portal do shell, que hoje só responde.
- A regra de quando o portal pergunta (`opens_without_asking`, `apps.rs`) é uma cópia da do `open-uri.c` 1.21, lida no
  código dele: os testes a conferem contra essa leitura, não contra um portal rodando. Um portal novo com outra regra
  faria o shell abrir sozinho um arquivo sobre o qual o portal perguntaria, ou o contrário.
- Um link que nenhum app abre ir ao "Abrir com" do portal (seção 6.4) é conferido só nos testes de unidade (a regra e a
  ordem das chamadas em `apps.rs`); a VM não clica num link desses.
- O motor dos agentes que o shell roda (`kalango-agente`, um comando curto a cada pedido) fica na unidade do shell, na
  `session.slice`; só o servidor do modelo que ele sobe, que é o que pesa, vai para um escopo da `app.slice` (seção 6.4).
- Um app que o shell abre pelo nome e que entrega a janela a um processo que já roda (o `gnome-terminal` ao servidor
  dele, um app de e-mail já aberto) fica no escopo só com o processo que pediu: a janela é do processo que já existia.
- O escopo de um app que o shell abre é pedido logo depois de o app subir (como o GNOME faz): um processo que o app
  crie nesse instante fica no cgroup do shell. As abas do Terminal não têm essa janela (o escopo existe antes do shell
  da aba).
- A captura de tela do Remote (o `wlr-screencopy` do niri, liberado pelo `kalangod` depois de a pessoa aceitar uma
  sessão) não foi exercitada na VM: o teste confere o que ela pede do ambiente da sessão (seção 6.4), não uma sessão
  aceita.

### 6.4 A memória e o disco da sessão (para todos os apps)

- **O `systemd-oomd` vai na imagem** (pacote `systemd-oomd`, ligado por ele mesmo) e encerra, sob pressão de memória, o
  app ou o agente que a causa antes de a sessão travar. Ele vigia só a `app.slice` da pessoa e as fatias dos agentes (a
  da pessoa e a do `kalangod`), com 50% de pressão por 20 s (a duração é o padrão do pacote). O pacote vigiava o
  `user@.service` inteiro, a sessão toda junto com o shell e o niri; um drop-in do KalangoOS
  (`user@.service.d/90-kalangoos.conf`) desliga isso. Ele também não vigia o swap (`ManagedOOMSwap=auto` na raiz,
  `-.slice.d/90-kalangoos-oomd.conf`): com swap, o padrão de outras distribuições encerraria o maior usuário de swap do
  sistema, que pode ser o shell ou o niri.
- **O shell e a tela de aprovação ficam na `session.slice`**, como o niri (`Slice=session.slice` nas unidades deles), que
  o `systemd-oomd` não vigia: ele não os encerra.
- **Cada app que o shell abre vai para um escopo próprio na `app.slice`** (`app-kalango-<app>-<pid>.scope`, com o id do
  app escrito como o systemd escreve nomes de unidade, um `-` vira `\x2d`, que é como o portal o lê de volta; pedido ao
  systemd da pessoa logo depois de o app subir, `apps.rs`): pelo lançador, pela barra, pelos links da Ajuda, pelo
  botão do Mind na Memória, e pelo Arquivos e pela área de trabalho quando o portal abriria o arquivo sem perguntar
  (uma pasta, um tipo com um app só, ou um tipo cujo app a pessoa já escolheu tantas vezes quanto o limite do portal ou
  com "Lembrar", lido na tabela `desktop-used-apps` como o `open-uri.c` lê: o shell o abre ele mesmo). Antes os apps
  nasciam no cgroup do shell: sob pressão, quem fosse encerrado levava a interface junto. Cada aba do Terminal e cada
  divisão de aba, as de SSH e Mosh também, nasce num escopo `kalango-aba-<token>.scope`: o
  `systemd-run --user --scope` cria o escopo e vira o shell da aba, então o que ele inicia logo de cara já fica lá. O
  nome não começa com `app-`, e o portal não lê dele um id de app: o que roda numa aba é o que a pessoa roda, não o
  Terminal (com o id, todo programa de uma aba pediria em nome do Terminal, e as escolhas lembradas iriam para ele).
  Antes cada aba ficava num escopo que o VTE pede na fatia de quem a abre, a `session.slice` do shell, fora da vigia;
  agora o VTE não pede o dele (os dois pedidos para o mesmo processo disputariam qual vale). Se o systemd recusar o
  escopo, a aba mostra o erro do `systemd-run` em vez de rodar fora da vigia. Um link que nenhum app instalado abre (uma
  página da web num sistema ainda sem navegador) vai ao portal, cujo "Abrir com" diz isso e oferece a Central de Apps,
  em vez de o clique não fazer nada. Do
  mesmo jeito nascem os apps que o shell abre pelo nome: o Remote na página de SSH, o VirtualDesk e as ferramentas de
  outro sistema que existirem (impressoras, calendário, Central de Software), cada um com o id dele; e, sem id, porque o
  shell não sabe que app eles abrem, o de e-mail que o `xdg-email` chama ("Enviar por e-mail", `kalango-email-<token>`)
  e o terminal de fora que a pessoa escolheu (`kalango-terminal-<token>`). Isso só acontece com o systemd da pessoa atendendo onde
  o `systemd-run` o procura (`$XDG_RUNTIME_DIR/systemd/private`); sem ele o programa sobe como antes, já que um
  `systemd-run` sem escopo não o rodaria. Ficam com o shell, por serem partes da sessão, o papel de parede, a luz
  noturna, o leitor de tela e os comandos curtos que o próprio shell espera. Só o shell da sessão (o
  `kalango-shell.service`) faz isso; o das sessões de desenvolvimento (`sessao/rodar.sh`, `isolada.sh`, `testar.sh`)
  roda dentro da sessão de quem desenvolve e deixa os apps onde nascem. Os apps do sistema que o portal abre (o Editor, o Arquivos) são janelas do
  próprio shell (o `kalango-shell editor` que o portal roda passa o arquivo ao shell e sai): não sobra processo no
  cgroup do portal.
- **O servidor do modelo local vai para um escopo próprio na `app.slice`** (`kalango-modelo-<pid>-<n>.scope`, sem id de app): o motor
  que o shell roda o sobe com o `systemd-run --user --scope` (`modelo.rs`), com as mesmas condições das abas. É o
  processo mais pesado da máquina: sob pressão o `systemd-oomd` pode encerrá-lo (o próximo pedido o sobe de novo), e um
  reinício do shell não o leva junto com a unidade do shell. Onde o motor roda fora do shell (o serviço dos Fluxos, na
  fatia dos agentes, que o `systemd-oomd` também vigia) nada muda.
- **O controlador `io` é delegado ao gerenciador de cada pessoa** (o mesmo drop-in, `Delegate=`): o `IOWeight` da
  `app.slice` e do Mind chega ao cgroup (o kernel o aplica com o BFQ ou o iocost, seção 6.3).
- **O backend do portal do KalangoOS tem um arquivo de ativação** (`dbus-1/services/
  org.freedesktop.impl.portal.desktop.kalango.service`, `SystemdService=kalango-shell.service`): o primeiro pedido de
  `Settings`, que o portal faz enquanto o shell sobe, espera o shell em vez de falhar. Para isso o shell pega o nome
  **antes** de iniciar o GTK (`portal::start_early`, numa conexão própria e numa thread própria, respondendo `Settings`
  com o tema já lido): o GTK do próprio shell, ao iniciar, pede os ajustes ao portal, e o portal, por sua vez, esperava o
  shell; os dois esperavam 25 s e o diário ficava com os avisos. Quando a interface sobe, a conexão principal toma o nome
  (`REPLACE`) e os pedidos que chegaram no meio seguem para ela. A conexão de antes, que pediu o nome direto ao
  barramento, segue de pé por 5 s passando à principal o que ainda chega a ela (o portal manda ao dono antigo até ver a
  troca; com os descritores de arquivo do pedido, como o documento de uma impressão), e então fecha sem `ReleaseName` (um `ReleaseName` de um nome que já é do shell deixava um aviso no diário a
  cada login). Se a conexão principal não consegue servir o portal, os pedidos guardados, e os que vierem, recebem um
  erro na hora em vez de esperar para sempre; os `Settings` seguem respondidos.

## 7. Firmware e pacotes que só fazem falta num computador de verdade

A imagem nasce de um Ubuntu mínimo (`mmdebstrap --variant=minbase`), que não instala os pacotes recomendados. Numa
máquina virtual nada disso aparece: ela não tem Wi-Fi, Bluetooth, placa de vídeo nem som que peçam um arquivo. A ISO 0.1.2 foi
publicada sem `/usr/lib/firmware`, sem `wpasupplicant` (nenhum Wi-Fi com senha) e sem microcódigo.

**O que entra** (`imagem/pacotes.txt`): o firmware de vídeo (AMD, Intel e o da NVIDIA que o nouveau pede), Wi-Fi e
Bluetooth (Intel, Realtek, MediaTek, Qualcomm, Broadcom, Marvell), som (SOF), as peças diversas; a lista de canais de
rádio de cada país (`wireless-regdb`); os microcódigos Intel e AMD, que também vão para o initramfs; `wpasupplicant`,
`alsa-ucm-conf`, o Bluetooth do PipeWire, `power-profiles-daemon` e uma fonte de emoji.

**O que fica fora, de propósito**

| Pacote | Por quê |
|---|---|
| `linux-firmware-qlogic`, `-netronome`, `-mellanox-spectrum`, `-marvell-prestera` | Placas de servidor e de comutadores de rede |
| `linux-firmware-qualcomm-misc`, `-qualcomm-graphics` | Peças de aparelhos ARM: nenhum módulo do nosso kernel (x86-64) pede um arquivo delas |

**Como se confere.** `imagem/conferir-firmware.py` roda em toda imagem: pergunta a cada módulo do kernel que arquivos ele pede
(`modinfo -F firmware`) e procura cada um na imagem. Uma falta que não esteja em `imagem/firmware-ausente.txt`, com o
motivo, reprova a construção; uma linha dessa lista que já não falta, também. O `imagem/construir.sh` confere ainda que os
dois microcódigos estão no initramfs e reprova uma ISO publicável acima de 1,9 GiB (um arquivo de uma release do GitHub vai até
2 GiB). O `kernel/build.sh` para antes de compilar se uma opção de `kernel/kalango.config` não pegou.

**O que ainda falta, e se sabe**

- Impressão (CUPS), modem 4G/5G (ModemManager), atualização de firmware do fabricante (fwupd), controle térmico da Intel (thermald),
  decodificação de vídeo pela placa (drivers VA-API) e compartilhar a conexão por Wi-Fi (`dnsmasq-base`) não estão na imagem.
- Apps X11 não abrem: o Xwayland precisa do `xwayland-satellite`, que não está no arquivo do Ubuntu (`docs/PLANO.md`).
- O país do Wi-Fi fica no padrão mundial (`00`) até a rede dizer qual é, e não há um ajuste para ele: alguns canais de
  5 e 6 GHz podem não aparecer.
- As fontes de escritas além da latina, cirílica, grega e CJK (`fonts-noto-core`) não estão.
- Peças mais novas que o `linux-firmware` do Ubuntu 26.04, como os Wi-Fi MediaTek MT7927 e Realtek RTL8922DE e o amplificador de som AW88399 de alguns notebooks Lenovo, esperam o Ubuntu trazer o arquivo.
- Uma máquina virtual prova que o arquivo está lá e que o kernel o carrega. Que uma placa funcione, só num computador com ela.
