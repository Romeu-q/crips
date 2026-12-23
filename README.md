<div align="center">
  <img src="assets/icon.png" alt="Crips Logo" width="128" height="128" />

  <h1>Crips</h1>

  <p>
    <strong>Clipador e gravador de jogos ultraleve em Rust 100% nativo para Windows.</strong><br />
    Replay buffer em RAM, encode na GPU, captura somente do jogo sem injeção e biblioteca com player e corte sem perda.
  </p>

  <p>
    <a href="https://github.com/Romeu-q/crips/releases/latest">
      <img src="https://img.shields.io/badge/Download-Windows%20x64-7C5CFF?style=for-the-badge&logo=windows" alt="Download Windows x64" />
    </a>
    <img src="https://img.shields.io/badge/Rust-2024-orange?style=for-the-badge&logo=rust" alt="Rust" />
    <img src="https://img.shields.io/badge/Windows-10%20%2F%2011-0078D6?style=for-the-badge&logo=windows" alt="Windows" />
    <img src="https://img.shields.io/badge/GPU%20Encode-AMF%20%7C%20NVENC%20%7C%20QSV-7C5CFF?style=for-the-badge" alt="GPU Encode" />
    <img src="https://img.shields.io/badge/FFmpeg-Zero%20Dependências-2ECC71?style=for-the-badge" alt="Zero FFmpeg" />
    <img src="https://img.shields.io/badge/License-MIT-blue?style=for-the-badge" alt="MIT License" />
  </p>
</div>

---

## 📥 Download

Baixe a versão mais recente pronta para rodar (executável portátil, sem precisar instalar nem baixar FFmpeg):

👉 **[Baixar Crips para Windows (x64)](https://github.com/Romeu-q/crips/releases/latest)**

---

## ✨ Recursos

- **⚡ Replay Buffer em RAM (estilo Medal / ShadowPlay)** — Grava continuamente em segundo plano sem desgastar o SSD. Aperte **F8** e salve os últimos X segundos (5 s a 300 s) em MP4 instantaneamente, sem re-encode.
- **🎥 Gravação Completa Manual** — Aperte **F9** para iniciar/parar gravações contínuas, reaproveitando o mesmo encode de hardware do replay buffer (custo extra zero de GPU).
- **🎮 Captura Somente do Jogo (sem borda amarela e anti-cheat friendly)** — Recorta automaticamente a área interna da janela do jogo na GPU e **pausa vídeo e áudio no Alt+Tab** para nunca gravar seu desktop ou Discord. Não injeta DLLs no jogo (seguro para Vanguard, EAC e BattlEye).
- **🔊 Áudio do Jogo + Microfone** — Captura o áudio do sistema via WASAPI loopback e o microfone com resampler 48 kHz estéreo, preenchimento de silêncio, volumes ajustáveis ao vivo e opção de **faixa mixada** ou **faixas separadas** em AAC.
- **🔔 Overlay + Som ao Clipar** — Notificação *click-through* no canto superior esquerdo (sem roubar foco do jogo) e efeito sonoro sintetizado em memória ao salvar clipes ou gravar.
- **🎬 Biblioteca, Player e Corte sem Perda** — Grade com miniaturas, filtro por jogo, busca, renomear, lixeira, player nativo com áudio sincronizado (`IMFMediaEngine`) e corte (*trim*) instantâneo em passthrough.
- **🤖 Detecção Automática de Jogos** — Reconhece ~100 jogos populares (+ jogos customizados e heurística de pastas Steam/Epic/Riot/Xbox), organizando os clipes automaticamente em `<Pasta>\<Jogo>\`.
- **🪶 Ícone na Bandeja + Autostart** — Minimiza para a bandeja do sistema com ícone de status (cinza = parado, verde = buffer ativo, vermelho = gravando) e opção de iniciar com o Windows.

---

## ⌨️ Atalhos Padrão

| Atalho | Ação |
| :---: | :--- |
| **`F8`** | Salva os últimos X segundos do replay buffer em `.mp4` |
| **`F9`** | Inicia / para a gravação completa contínua |

*(Todos os atalhos, resolução, FPS, bitrate, codec, pasta e dispositivos são configuráveis na aba **Configurações**.)*

---

## 🛠️ Arquitetura 100% Nativa Windows

O Crips não depende de FFmpeg nem de binários externos — todo o pipeline de mídia usa APIs nativas do Windows diretamente em Rust (`windows` crate):

| Etapa | Tecnologia |
| :--- | :--- |
| **Captura de tela** | DXGI Desktop Duplication (`IDXGIOutputDuplication`) |
| **Recorte, escala e cor (BGRA → NV12)** | `ID3D11VideoProcessor` (100% na GPU, zero cópia para CPU) |
| **Encode de vídeo** | Media Foundation H.264 / HEVC MFT em hardware (AMD AMF, NVIDIA NVENC, Intel QSV, com fallback software) |
| **Captura de áudio** | WASAPI Loopback (jogo/sistema) + WASAPI Capture (microfone) |
| **Encode de áudio** | Media Foundation AAC-LC MFT (48 kHz estéreo) |
| **Mux MP4 e corte sem perda** | `IMFSinkWriter` / `IMFSourceReader` em modo passthrough |
| **Player interno** | `IMFMediaEngine` em modo frame-server |
| **Interface e bandeja** | `eframe` / `egui` + `tray-icon` + `global-hotkey` + overlay Win32 GDI |

```text
crates/
├── core/   # crips-core: captura, D3D11, encode HW, WASAPI, ring buffer, mux MP4, player, trim, detecção
└── app/    # crips: GUI egui, bandeja, atalhos globais, som sintetizado e overlay Win32
```

---

## 🚀 Como Compilar e Rodar

### Pré-requisitos
- **Windows 10 ou Windows 11** (x64)
- **Rust** (toolchain `stable-x86_64-pc-windows-msvc`)
- **Visual Studio Build Tools** (C++ / MSVC)

### Build de Produção
```powershell
git clone https://github.com/Romeu-q/crips.git
cd crips
cargo build --release
```

O executável será gerado em `target\release\crips.exe`.

### Testes
```powershell
# Testes unitários (sem depender de GPU)
cargo test --workspace

# Teste de integração completo (usa GPU, monitor e áudio reais)
cargo test -p crips-core --test integration -- --ignored --nocapture
```

---

## 📝 Notas

- **Codec recomendado:** use **H.264** para compatibilidade máxima com o player interno, Discord, WhatsApp e navegadores. **HEVC (H.265)** requer a *Extensão de Vídeo HEVC* instalada no Windows 10 para reprodução no player interno.
- **Corte sem perda:** o ponto inicial do corte alinha no keyframe mais próximo (~1 s de precisão, GOP de 1 s) para salvar instantaneamente sem perder qualidade.

---

<div align="center">
  Feito com 🦀 Rust & Win32 APIs • Licença <a href="LICENSE">MIT</a>
</div>
