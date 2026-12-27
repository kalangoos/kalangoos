# KalangoOS 0.1.4 — driver da NVIDIA, Kalango Train e instalação no espaço livre

**Português** · [English](#english)

Continua sendo uma prévia técnica para desenvolvedores e testadores, **testada só em máquina virtual**: não instale num
computador com dados que você não pode perder.

**Desligue o Secure Boot** nas configurações do computador (UEFI) antes de iniciar pelo pendrive, e deixe-o desligado
depois de instalar: o carregador desta versão não é assinado, e com ele ligado nada inicia.

## O que há de novo

- **Driver da NVIDIA:** depois de instalar o sistema, o agente vê a placa, baixa o driver que serve nela e o compila, com a
  sua aprovação. Também há um botão em Configurações › Sistema › Sobre. Se não der certo, tudo volta ao driver aberto.
- **Kalango Train na ISO:** o app que treina o modelo local com as conversas que você aprovar. O modelo do agente só muda se
  o novo for melhor e seguro nos testes, e o de fábrica volta com um botão. Pede uma placa NVIDIA.
- **Instalar no espaço livre:** o instalador usa só o trecho do disco sem partição e não mexe nas que já existem.
- **Organizar esta pasta:** o agente propõe a lista inteira, você aprova uma vez, e um desfazer devolve tudo.
- **Quando o agente só promete:** se a resposta diz que vai fazer e nada foi feito, a conversa avisa e oferece "Fazer agora".
- **Wi-Fi que aceita WPA2 e WPA3:** com a senha errada, o sistema pergunta de novo.
- **Instalação "ao lado de outro sistema":** não erra mais a partição nova num disco com a numeração incompleta.
- **Instalação com criptografia:** não termina mais em erro quando a sessão ao vivo ainda segura o disco.

A lista completa está no [CHANGELOG.md](https://github.com/kalangoos/kalangoos/blob/main/CHANGELOG.md).

## Como instalar e verificar

Baixe da [página de versões](https://github.com/kalangoos/kalangoos/releases) a ISO `kalangoos-0.1.4-amd64.iso`, a soma
`SHA256SUMS-iso.txt` e, se quiser, `kalangoos-0.1.4-linux-x86_64.tar.gz` com `SHA256SUMS.txt`.

1. **Confira a soma:** `sha256sum -c SHA256SUMS-iso.txt`
2. **Confira a origem do build** (precisa da CLI do GitHub):
   `gh attestation verify kalangoos-0.1.4-amd64.iso --repo kalangoos/kalangoos`
3. **Teste numa VM:** `KALANGO_ISO=/caminho/kalangoos-0.1.4-amd64.iso imagem/rodar-iso.sh novo`
4. **Modelos de IA:** a ISO não leva modelo local; escolha a fonte na etapa "Modelos de IA" do instalador ou depois em
   Ajustes e na Central de Apps.

## Problemas conhecidos

- **Não inicia com o Secure Boot ligado.**
- **O driver da NVIDIA não vem na ISO** e ainda não foi testado numa placa de verdade; até instalá-lo, a placa usa o nouveau.
- **Kalango Train:** antes do primeiro treino ele baixa cerca de 3,1 GB de programas, com partes proprietárias da NVIDIA que
  você precisa aceitar, e 3,5 GB do modelo. O treino não para sozinho para um jogo nem na bateria, e não há como refazer só a
  exportação.
- **Ainda não imprime.** As telas oferecem salvar como PDF.
- **Não traz app de e-mail**; "Enviar por e-mail" só aparece quando há um.
- O firmware e as teclas de brilho não foram testados em computadores de verdade.
- Redes Wi-Fi só WPA3 e de empresa (802.1X) não foram testadas.
- O gatilho pela internet não foi exercitado com um túnel real da Cloudflare.
- As traduções são de IA, sem revisão por pessoas nativas.
- Continua valendo o que as notas da [0.1.3](NOTAS-0.1.3.md) dizem, menos a falta do driver da NVIDIA e o "Esquecer rede".

## Segurança e licença

Falhas de segurança: **Security › Report a vulnerability** neste repositório
([SECURITY.md](https://github.com/kalangoos/kalangoos/blob/main/SECURITY.md)). Licenças:
[LICENCAS.md](https://github.com/kalangoos/kalangoos/blob/main/docs/LICENCAS.md) e o ATTRIBUTION.md.

---

## English

**KalangoOS 0.1.4** is still a technical preview, tested in VMs only. **Turn Secure Boot off** before starting from the USB
stick and leave it off after installing: the boot loader is not signed.

New: the NVIDIA driver can be installed after the system, by the agent or from Settings, with your approval; Kalango Train
is in the ISO and trains the local model with the conversations you approve; the installer can use only the free space of a
disk; the agent can tidy a folder with one approval and one undo; a reply that only promises to act says so; WPA2/WPA3
networks ask again after a wrong password; fixes for installing next to another system and with encryption.

Known issues: does not start with Secure Boot on; the NVIDIA driver is not in the ISO and was not tested on a real card yet;
Kalango Train downloads about 3.1 GB of programs (some proprietary to NVIDIA, which you must accept) and a 3.5 GB model before
the first run; no printing yet; no mail app; firmware and brightness keys untested on real hardware; AI translations not
reviewed by native speakers; the other limitations of 0.1.3 still apply.

Verify: `sha256sum -c SHA256SUMS-iso.txt`, `gh attestation verify kalangoos-0.1.4-amd64.iso --repo kalangoos/kalangoos`.
