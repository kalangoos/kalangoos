# KalangoOS 0.1.3 — conhecimento, máquinas virtuais e fluxos na ISO

**Português** · [English](#english)

Continua sendo uma prévia técnica para desenvolvedores e testadores, **testada só em máquina virtual**: não instale num
computador com dados que você não pode perder.

**Desligue o Secure Boot** nas configurações do computador (UEFI) antes de iniciar pelo pendrive, e deixe-o desligado
depois de instalar: o carregador desta versão não é assinado, e com ele ligado nada inicia.

## O que há de novo

- **Três apps passam a ir na ISO:** o Kalango Mind (o que o sistema sabe e os agentes podem consultar e propor), o Kalango
  VirtualDesk (máquinas virtuais) e o serviço do Kalango Fluxos. Os fluxos e o gatilho pela internet agora rodam na
  imagem publicada.
- **Kalango Cast na barra:** com o app instalado, a gravação aparece na barra, no dock e na barra lateral.
- **Suporte remoto:** um agente pode consultar outra máquina pelo Kalango Remote, só para leitura e com aprovação.
- **Computadores de verdade:** a imagem leva firmware de vídeo, Wi-Fi, Bluetooth e som, e as correções dos processadores
  Intel e AMD.
- **Programas que faltavam:** arquivos .zip, leitor de tela, saúde do disco, som e gravação de tela. A imagem é conferida
  contra a lista de tudo o que o nosso código inicia.
- **Aprovações mais honestas:** instalar um pacote mostra tudo o que vai mudar, e só isso é feito. O pedido some quando
  quem pediu sai, e um programa que insiste não prende você no cartão.
- **Voltar a um ponto de restauração** diz antes o que volta e o que não volta. Se o resultado deixaria o sistema
  quebrado, nada muda.
- **Convidado:** quando ele sai, saem os arquivos, as redes, as chaves e as permissões dele.
- **Ditado:** devolve o que estava na área de transferência, fica fora do histórico e não aperta Enter no terminal.
- **Segurança do serviço do sistema:** o `kalangod` não grava nem executa como root por caminhos que outra pessoa controla.

A lista completa está no [CHANGELOG.md](https://github.com/kalangoos/kalangoos/blob/main/CHANGELOG.md).

## Como instalar e verificar

Baixe da [página de versões](https://github.com/kalangoos/kalangoos/releases) a ISO `kalangoos-0.1.3-amd64.iso`, a soma
`SHA256SUMS-iso.txt` e, se quiser, `kalangoos-0.1.3-linux-x86_64.tar.gz` com `SHA256SUMS.txt`.

1. **Confira a soma:** `sha256sum -c SHA256SUMS-iso.txt`
2. **Confira a origem do build** (precisa da CLI do GitHub):
   `gh attestation verify kalangoos-0.1.3-amd64.iso --repo kalangoos/kalangoos`
3. **Teste numa VM:** `KALANGO_ISO=/caminho/kalangoos-0.1.3-amd64.iso imagem/rodar-iso.sh novo`
4. **Modelos de IA:** a ISO não leva modelo local; escolha a fonte na etapa "Modelos de IA" do instalador ou depois em
   Ajustes e na Central de Apps.

## Problemas conhecidos

- **Não inicia com o Secure Boot ligado.**
- **O driver da NVIDIA não é instalado.** A placa usa o driver aberto (nouveau).
- **Ainda não imprime.** As telas oferecem salvar como PDF.
- **Não traz app de e-mail**; "Enviar por e-mail" só aparece quando há um.
- O firmware e as teclas de brilho não foram testados em computadores de verdade.
- Um convidado que tranque de propósito o próprio anel de chaves do kernel faz a conta de convidado não abrir até o
  computador reiniciar. As outras contas não são afetadas.
- Voltar a um ponto com mais de mil arquivos sensíveis mudados é recusado, porque o pedido fica grande demais para revisar.
- **Wi-Fi que aceita WPA2 e WPA3 ao mesmo tempo:** depois de uma senha errada, use "Esquecer rede" antes de tentar de novo.
  Redes só WPA3 e de empresa (802.1X) não foram testadas.
- O gatilho pela internet não foi exercitado com um túnel real da Cloudflare.
- As traduções são de IA, sem revisão por pessoas nativas. Criar fluxos pelo chat com o modelo pequeno acerta cerca de 2
  em 3 pedidos novos.
- Continua valendo o que as notas da [0.1.2](NOTAS-0.1.2.md), da [0.1.1](NOTAS-0.1.1.md) e da [0.1.0](NOTAS-0.1.0.md)
  dizem, menos a falta do VirtualDesk e dos Fluxos.

## Segurança e licença

Falhas de segurança: **Security › Report a vulnerability** neste repositório
([SECURITY.md](https://github.com/kalangoos/kalangoos/blob/main/SECURITY.md)). Licenças:
[LICENCAS.md](https://github.com/kalangoos/kalangoos/blob/main/docs/LICENCAS.md) e o ATTRIBUTION.md.

---

## English

**KalangoOS 0.1.3** is still a technical preview, tested in VMs only. **Turn Secure Boot off** before starting from the USB
stick and leave it off after installing: the boot loader is not signed.

New: Kalango Mind, Kalango VirtualDesk and the Kalango Fluxos service are in the ISO, so flows and the internet trigger run
on the published image; firmware for real computers and CPU microcode; the programs our code starts are checked against the
image; package approvals show everything that will change, and only that is done; going back to a restore point says first
what comes back and what does not; nothing of a guest passes to the next one; read-only remote support by agents with
approval; safer dictation; `kalangod` no longer writes or runs as root through paths someone else controls.

Known issues: does not start with Secure Boot on; no NVIDIA driver (nouveau is used); no printing yet; no mail app; firmware
and brightness keys untested on real hardware; the internet trigger was never run through a real Cloudflare tunnel; AI
translations not reviewed by native speakers; the earlier limitations still apply, except the missing VirtualDesk and Fluxos.

Verify: `sha256sum -c SHA256SUMS-iso.txt`, `gh attestation verify kalangoos-0.1.3-amd64.iso --repo kalangoos/kalangoos`.
