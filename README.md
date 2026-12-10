> ## 🀄 关于这个中文改造版（zkeyoned/my-translator-cn）
>
> 本仓库基于 [phuc-nt/my-translator](https://github.com/phuc-nt/my-translator)（MIT License）改造，感谢原作者。在原版实时语音翻译之上，为**课堂场景**追加了：
> - 字幕区整句对照视图 + 点词释义（防闪重绘）
> - 课堂归档体系：按「课程·日期」自动命名、列表内重命名、回收站、上课备份
> - 界面原生化：SF Symbols 线条图标、macOS 原生确认框
> - 会话状态条与「新开一场」
>
> ⚠️ `src-tauri/src/commands/classroom.rs` 的「课堂助教」模块依赖作者本人的私有环境（飞书知识库等），在你的机器上会自动不可用——**不影响翻译主功能**。API Key 配置方法见 [中文使用说明](中文使用说明.md)。
>
> ### ⬇️ 下载安装包（中文改造版）
>
> **[👉 到发布页下载](https://github.com/zkeyoned/my-translator-cn/releases/latest)**，按你的电脑选一个：
>
> | 你的电脑 | 下载哪个 | 大小 |
> |---|---|---|
> | **Mac**（M1/M2/M3/M4 芯片） | `MyTranslator_0.9.2_aarch64.dmg` | 17 MB |
> | **Windows 10/11** | `MyTranslator_0.9.2_x64-setup.exe` | 8 MB |
> | Windows（企业批量部署用） | `MyTranslator_0.9.2_x64_en-US.msi` | 12 MB |
>
> **首次打开会被系统拦住，这是正常的**（没买开发者签名证书）：
> - **Mac**：右键点图标 → 打开 → 再点一次「打开」，只需一次
> - **Windows**：蓝色窗口「Windows 已保护你的电脑」→ 点「更多信息」→「仍要运行」
>
> 装完需要自备 API Key（Soniox 语音识别 + OpenAI/Qwen 翻译），配置方法见 [中文使用说明](中文使用说明.md)。
> Intel 芯片的老款 Mac 暂时没出包，需要的话开 issue。
>
> ⚠️ 下面英文原文里的下载表格是**原作者仓库**的，别照那个点。

<p align="center">
  <img src="banner.png?v=2" alt="My Translator — Real-time Speech Translation">
</p>

<p align="center">
  <img src="https://img.shields.io/github/v/release/phuc-nt/my-translator?color=green&label=release" alt="Latest Release">
  <img src="https://img.shields.io/badge/built_with-Tauri-orange?logo=tauri" alt="Built with Tauri">
  <img src="https://img.shields.io/badge/macOS-Apple%20Silicon%20%7C%20Intel-black?logo=apple" alt="macOS">
  <img src="https://img.shields.io/badge/Windows-10%2F11-blue?logo=windows" alt="Windows">
  <img src="https://img.shields.io/badge/license-MIT-blue" alt="License">
  <img src="https://img.shields.io/github/stars/phuc-nt/my-translator?style=flat&color=yellow" alt="Stars">
</p>

**My Translator** is a real-time speech translation desktop app built with Tauri. It captures audio directly from your system or microphone, transcribes it, and displays translations in a minimal overlay — with no intermediary server involved.

> 📖 Installation guides: [macOS (EN)](docs/installation_guide.md) · [macOS (VI)](docs/installation_guide_vi.md) · [Windows (EN)](docs/installation_guide_win.md) · [Windows (VI)](docs/installation_guide_win_vi.md)

### ⬇️ Which build do I download?

Grab the matching file from the [latest release](https://github.com/phuc-nt/my-translator/releases/latest):

| Your machine | File |
|---|---|
| **Mac Apple Silicon** (M1/M2/M3/M4) | `MyTranslator_<ver>_aarch64.dmg` |
| **Mac Intel** (pre-2020) | `MyTranslator_<ver>_x64.dmg` |
| **Windows** | `MyTranslator_<ver>_x64-setup.exe` |

> On a Mac, check  → **About This Mac** → *Chip*: **Apple M-series** → `aarch64`, **Intel** → `x64`. Macs from late 2020 on are almost all Apple Silicon.
> The `.app.tar.gz`, `.sig`, and `latest.json` files are for the built-in auto-updater — you don't download those.

---

## How It Works

```
                                    ┌── ☁️  Soniox  (text)              ──┐
System Audio / Mic → 16kHz PCM ─────┼── ⚡ OpenAI Realtime (text+🔊)      ─┼─→ Overlay UI
                                    ├── 🌏 Qwen LiveTranslate Flash (text only) │
                                    └── 🖥️  Local MLX  (text, offline)   ─┘
                                                                            ↓ (optional, text engines)
                                                  TTS (Edge / Google / ElevenLabs) → 🔊
```

Four translation engines, pick what fits your call:

| Feature | Detail |
|---------|--------|
| **Engines** | ☁️ Soniox · ⚡ OpenAI Realtime · 🌏 Qwen LiveTranslate Flash · 🖥️ Local MLX |
| **Latency** | ~2 s (Soniox / OpenAI) · ~4 s (Qwen) · ~10 s (Local) |
| **Languages** | 70+ source → any target (Soniox), 13 targets (OpenAI), 60+ source+target (Qwen), JA/EN/ZH/KO → VI/EN (Local) |
| **Cost** | ~$0.12/hr (Soniox) · ~$4/hr (OpenAI, includes voice) · ~¥2/hr (Qwen, text + source transcript) · Free (Local) |
| **TTS** | Several providers in Settings → TTS (Edge, Microsoft, Google free, TikTok, local offline, Google Chirp 3 HD, ElevenLabs) — OpenAI streams its own voice (off by default), Qwen has no TTS |
| **Platform** | macOS (ARM + Intel) · Windows · Local mode = Apple Silicon only |
| **Signed** | ✅ macOS signed & notarized |
| **Auto-Update** | ✅ Built-in, check & install from Settings |

> 📊 Detailed head-to-head: [**3-engine latency benchmark + Soniox endpoint tuning**](benchmarks/benchmark-260602-1725-latency-3engine-and-soniox-endpoint-tuning-report.md) — speed, quality, cost, and translation-mechanism comparison from a real-world test.

---

## Features

### 📖 Dual Panel View

Two display modes:
- **Single** (default) — Translation text only, clean and focused
- **Dual** — Source | Translation side-by-side, each panel scrolls independently

Toggle with the panel button (bottom-right on hover).

### 🔄 Smart Scroll

Auto-scroll only when you're at the bottom. Scroll up to read old content without being yanked back down.

### 🔤 Quick Font Size

A- / A+ floating controls (bottom-right on hover). Font size adjustable up to 140px — great for presentations.

### 🔄 Two-Way Translation

Translate conversations between two languages simultaneously — ideal for bilingual meetings.

- **One-way**: Source language → Target language (e.g., Japanese → Vietnamese)
- **Two-way**: Language A ↔ Language B (e.g., Vietnamese ↔ Japanese) — the app detects who is speaking and translates to the other language automatically

**Setup for video calls** (Zoom, Google Meet, MS Teams):
1. Audio Source: **Both** (System + Mic)
2. Translation Type: **Two-way**
3. Set Language A and Language B

> **Note**: TTS narration is automatically disabled in two-way mode to prevent audio feedback loops (TTS output → mic recapture → re-translation).

### 🎙️ TTS Narration

Read translations aloud in one-way mode — several providers (Settings → TTS; the three most used are compared below):

| | Edge TTS ⭐ | Google Chirp 3 HD | ElevenLabs |
|-|-------------|-------------------|------------|
| **Cost** | Free | Free 1M chars/mo | ~$5/mo+ |
| **Quality** | ★★★★☆ Neural | ★★★★★ Near-human | ★★★★★ Premium |
| **Vietnamese** | ✅ 2 voices | ✅ 6 voices | ✅ Yes |
| **Setup** | None | Google Cloud API key | API key |
| **Speed control** | ✅ | ✅ 0.5x–2.0x | ❌ |

TTS is **OFF by default** — toggle with the TTS button or `⌘ T`.

> 📖 TTS guide: [English](docs/tts_guide.md) · [Tiếng Việt](docs/tts_guide_vi.md)

### 📖 Custom Translation Terms

Define how domain-specific words should be translated:

```
Original sin = Tội nguyên tổ
Christ = Kitô
Pneumonia = Viêm phổi
```

Add terms in Settings → Translation → Translation terms. Great for religious, medical, or technical content.

### ⚡ OpenAI Realtime Mode

Single-call streaming translation via OpenAI's `gpt-realtime-translate` (May 2026 GA). Returns **translated text *and* translated speech audio** over one WebSocket — no separate TTS step, lower end-to-end latency, more idiomatic output. Trade-off: **~$4/hr**, charged to your own OpenAI account. 13 target languages: en, es, pt, fr, de, it, ru, hi, id, vi, ja, ko, zh.

Two-way mode and the custom TTS toggle are unavailable while OpenAI Realtime is selected (audio is native).

### 🌏 Qwen LiveTranslate Flash Mode

Alibaba DashScope `qwen3.8-livetranslate-flash-realtime` — streams **source transcript and translated text** (no native voice) on Qwen's paid tier (~¥2/hr), with a **60-language picker** matching the mobile app. Server-side VAD handles turn detection, so it works with mic / system audio / both. Get a key from [Alibaba Cloud Bailian](https://bailian.console.alibabacloud.com) (Beijing region — a Beijing key is rejected by the Singapore `dashscope-intl` endpoint).

Source language must be picked explicitly (auto-detect is disabled on this engine — Live Flash stalls on real mic input when source is "auto"). Two-way mode and the custom TTS toggle are also disabled while Qwen is selected.

### 🖥️ Local Mode (Apple Silicon only)

Experimental offline mode using MLX + Whisper + Gemma — runs 100% on-device. JA/EN/ZH/KO → VI/EN.

---

## Privacy

**Your audio never touches our servers — because there are none.**

- App connects **directly** to APIs you configure — no relay, no middleman
- **You own your API keys** — stored locally, never transmitted elsewhere
- **No account, no telemetry, no analytics** — zero tracking
- Transcripts saved as `.md` files locally, per session

---

## Tech Stack

- **[Tauri 2](https://tauri.app/)** — Rust backend + WebView frontend
- **[ScreenCaptureKit](https://developer.apple.com/documentation/screencapturekit)** — macOS system audio
- **[WASAPI](https://learn.microsoft.com/en-us/windows/win32/coreaudio/wasapi)** — Windows system audio
- **[cpal](https://github.com/RustAudio/cpal)** — Cross-platform microphone
- **[Soniox](https://soniox.com)** — Real-time STT + translation
- **[OpenAI Realtime Translate](https://platform.openai.com/docs/guides/realtime)** — `gpt-realtime-translate` (text + native voice)
- **[MLX](https://github.com/ml-explore/mlx)** — On-device Whisper + Gemma for offline mode
- **[Piper](https://github.com/rhasspy/piper) via [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx)** — Local offline neural TTS (on-device, no network)
- **[Edge TTS](https://learn.microsoft.com/en-us/azure/ai-services/speech-service/index-text-to-speech)** — Free neural TTS (default)
- **[Google Cloud TTS](https://cloud.google.com/text-to-speech)** — Chirp 3 HD (near-human quality)
- **[ElevenLabs](https://elevenlabs.io)** — Premium TTS

---

## Build from Source

```bash
git clone https://github.com/zkeyoned/my-translator-cn.git
cd my-translator-cn
npm install
npm run tauri build
```

Requires: Rust (stable), Node.js 18+, macOS 13+ or Windows 10+.

---

## Star History

<a href="https://www.star-history.com/?repos=phuc-nt%2Fmy-translator&type=date&legend=top-left">
 <picture>
  <source media="(prefers-color-scheme: dark)" srcset="https://api.star-history.com/image?repos=phuc-nt/my-translator&type=date&theme=dark&legend=top-left" />
  <source media="(prefers-color-scheme: light)" srcset="https://api.star-history.com/image?repos=phuc-nt/my-translator&type=date&legend=top-left" />
  <img alt="Star History Chart" src="https://api.star-history.com/image?repos=phuc-nt/my-translator&type=date&legend=top-left" />
 </picture>
</a>

---

## License

MIT
