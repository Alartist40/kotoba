# AGENTS.md — Kotoba Engineering Charter

## Ecosystem Role (Read First)

This repository is part of a **three-project ecosystem**:

| Project | Interface | Model Scope | Role |
|---|---|---|---|
| **Cynapse Harness** (`cynapse-harness`) | **TUI** (Ratatui) | Text & coding models | Advanced terminal harness, Dendrite memory, Soup training, forensics |
| **Kotoba** (this repo) | **GUI** (Rust backend + lightweight offline web UI) | **Special-skill / multimodal models** | Full-duplex speech (`Haru-4B`), integrated STT/TTS, image gen, video gen, 3D gen, and future non-text modalities |
| **LeafcutterLLM** (`LeafcutterLLM`) | Engine library / server | **Both** text & special-skill GGUF models | Shared 4-tier adaptive memory runtime (`T1` fast CPU, `T2` `O_DIRECT` GGUF streaming, `T3` Safetensors, `T4` GPU) |

## Non-Negotiable Rules

1. **Strict Separation of Harnesses**
   - Do **not** merge Kotoba's GUI into `cynapse-harness` or put text/coding agent TUI features here.
   - Do **not** couple Kotoba's UI code directly to Leafcutter internals — keep a clean backend/runtime boundary (`speech.cpp` today for Haru-4B; Leafcutter adapter once Leafcutter supports special-skill GGUFs).
2. **Shared Engine Direction**
   - As Kotoba adds new modalities (dialogue audio, STT/TTS, image, video, 3D), expand **LeafcutterLLM** in its own repo to execute those GGUF architectures efficiently on low RAM (streaming, pinning, KV compression).
3. **Stack & Efficiency**
   - Prefer pure **Rust** for backend/native logic and minimal embedded HTML/CSS/JS for the GUI (no heavy JS frameworks, zero CDN/telemetry).
   - Optimize for low-spec / SBC hardware: bounded RAM/buffers, idle canvas pausing, clean process shutdown (`kill_on_drop` + SIGINT/SIGTERM).
4. **Security & Verification Gates**
   - Validate all filenames, paths, and uploads against traversal and command injection; never invoke shells with user input.
   - Never claim something works without running real build, API, and shutdown verification after the final edit.
   - Do not push to git unless explicitly requested.
5. **Model-Family Plug-in Pattern**
   - Each special-skill model family gets its own clean backend adapter (e.g., `haru-studio` via `speech.cpp` `/v1/dialogue` today) behind the Kotoba GUI so switching runtimes later (e.g. `speech.cpp` → `LeafcutterLLM`) requires minimal UI changes.
