# HDR Pilot

Dê play em um jogo da Steam: o app liga o HDR do Windows se valer a pena para aquele jogo e volta ao SDR quando você fecha.

Não confunda com o HDR Automático (Auto HDR) do Windows, que simula HDR em jogos SDR. O HDR Pilot só liga e desliga o HDR do Windows.

Quando você instala um jogo, ele avisa e mostra a situação: se tem HDR nativo, se esse HDR é bom, se existe RenoDX e se é seguro usar mods. Se der para melhorar, um botão faz toda a configuração. **Nada é instalado nem atualizado sem você clicar.**

## Como ele decide

A primeira regra que servir vale:

1. **Sua escolha** para o jogo, se você fixou uma.
2. **HDR nativo bem avaliado** (⭐ no [HDR Gaming Database](https://github.com/KoKlusz/HDR-Gaming-Database)): liga o HDR.
3. **RenoDX** na pasta do jogo: liga o HDR.
4. **HDR nativo sem avaliação positiva**: liga o HDR e pergunta o que fazer nas próximas vezes.
5. **Nada disso**: fica em SDR.

Quando um jogo cai nas regras 4 ou 5 e existe [RenoDX](https://github.com/clshortfuse/renodx) para ele, a tela do jogo oferece **Configurar HDR**.

## Travas para instalar mods

O app pede uma confirmação extra, com o motivo, quando o jogo tem modo online, o nome não bate exatamente com o da wiki do RenoDX, o mod está em desenvolvimento ou tem instruções próprias, ou o arquivo não tem SHA-256 no release oficial.

Jogos com VAC, Easy Anti-Cheat ou BattlEye são sempre recusados. A detecção se baseia nos arquivos do jogo e nas informações da loja, então pode falhar: **não use mods em jogos online**.

O app nunca sobrescreve arquivos existentes na pasta do jogo e nunca executa o instalador do ReShade; só extrai a DLL de dentro dele.

## Uso

Precisa do Windows 11 e do [Windows App Runtime 2.x](https://learn.microsoft.com/windows/apps/windows-app-sdk/downloads) (x64), que muitos PCs já têm. Se faltar, o app avisa ao abrir.

Baixe o [`hdr-pilot.exe`](https://github.com/Leonardov31/hdr-pilot/releases/latest/download/hdr-pilot.exe) da versão mais recente, abra, clique em **Ativar** e, em Configurações, ligue **Iniciar com o Windows**. O aviso de jogo novo só chega com o app na bandeja.

Alguns jogos só mostram a opção de HDR se ele já estiver ligado ao abrir. Para esses, cole nas opções de inicialização da Steam:

```
"C:\caminho\hdr-pilot.exe" --launch %command%
```

Pelo terminal: `hdr-pilot list`, `game <appid>`, `status`, `install <appid>`, `uninstall <appid>` e `help`.

## Limites

- Alguns jogos também precisam que você ative o HDR no menu deles.
- O executável não é assinado, então o Windows pode exibir um alerta.
- Só jogos da Steam.
- A janela usa o [windows-reactor](https://github.com/microsoft/windows-rs), da Microsoft, ainda em prévia.

## Compilar

Com [Rust](https://rustup.rs) e as ferramentas de C++ do Visual Studio Build Tools:

```
cargo build --release
```

## Privacidade

Sem telemetria. O app acessa apenas a loja da Steam, o GitHub (incluindo GitHub Pages) e reshade.me. Configurações, cache e registro ficam em `%LOCALAPPDATA%\HdrPilot`.

## Créditos

Baseado em partes de:

- [RHI](https://github.com/RankFTW/RHI), de RankFTW (GPL-3.0): leitura da wiki do RenoDX e do banco de HDR, detecção de anti-cheat, obtenção do ReShade.
- [Smart HDR Manager](https://github.com/VantaCode420/SmartHdrManager), de VantaCode420 (MIT, texto em [NOTICE](NOTICE)): troca de HDR, leitura do `appinfo.vdf`, reconhecimento de add-ons.

[RenoDX](https://github.com/clshortfuse/renodx) e [ReShade](https://reshade.me) são projetos independentes, baixados das fontes deles e não distribuídos aqui.

## Licença

[GPL-3.0](LICENSE)
