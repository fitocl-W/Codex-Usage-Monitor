# Notices

Codex Usage Monitor builds on runtime-injection ideas from:

- Fei-Away/Codex-Dream-Skin — https://github.com/Fei-Away/Codex-Dream-Skin
- tree0519/Codex-Dream-Skin-Forge — https://github.com/tree0519/Codex-Dream-Skin-Forge
- JiaYang-BUAA/Codex-Desktop-Usage-Monitor-Windows — https://github.com/JiaYang-BUAA/Codex-Desktop-Usage-Monitor-Windows

The distributed package contains no Codex binaries, character artwork, credentials, or user configuration, and no longer bundles a Node.js runtime.

**Fonts.** The embedded font subsets are derived from Barlow Semi Condensed, Lora, Caveat, Noto Sans SC and LXGW WenKai under the SIL Open Font License 1.1 (modified names: `Monitor-*`). Copyrights and full licenses are in `fonts/*-OFL.txt`.

**Rust crates.** The executable statically links open-source crates under MIT, Apache-2.0, Zlib, 0BSD, Unlicense or Unicode-3.0 terms, chiefly `windows`, `serde_json`, `tungstenite` and `png`. The exact versions are listed in `Cargo.lock`.

Codex and OpenAI are trademarks of their respective owners. This project is unofficial and is not affiliated with, sponsored by, or endorsed by OpenAI.
