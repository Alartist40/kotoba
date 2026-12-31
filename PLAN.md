# PLAN.md — Kotoba: Special-Skill Multimodal GUI Harness

## Vision & Boundaries

- **Cynapse Harness** = advanced **TUI** harness for text & coding models (uses LeafcutterLLM).
- **Kotoba** = advanced **GUI** harness for **special-skill / multimodal models** (uses LeafcutterLLM as its target engine).
  - Full-duplex spoken dialogue (`Haru-4B-GGUF` — Qwen3.5 hybrid DeltaNet + audio codec/head)
  - Integrated STT / TTS & real-time speech translation (`method-lfm`, `method-whisper`)
  - Future: image generation, video generation, 3D generation, and other non-text GGUF models
- **LeafcutterLLM** = shared 4-tier memory engine expanded incrementally to run both text/coding models (for Cynapse) and special-skill GGUF models (for Kotoba) efficiently on low RAM.

## Current Milestones

- [x] **M1: Haru-4B Runtime Breakthrough (`speech.cpp` + Vulkan)**
  - Built `speech.cpp` 0.20.1 with Vulkan (`Mali-G720-Immortalis`) on aarch64 (patched Vulkan 1.3.239 header guards).
  - Verified `Haru-4B-Q8_0.gguf` (`haru`, layout 1, 24 kHz, 133.3 ms frame step).
- [x] **M2: Standalone Haru Studio GUI (`src/bin/haru_studio.rs` + `src/web/haru_studio.html`)**
  - Engine lifecycle (`Start`, `Restart`, `Stop`, clean shutdown) + dynamic model selector + RAM safety guard.
  - Real HTTP `GET /v1/models` readiness probe + KV duration warning (`> 600 s`).
  - 9 languages + `auto`, 5 s voice recorder, `.wav` preview player, CPU-only `.wav` → `.voice.gguf` compiler.
  - Built-in + custom `localStorage` presets, character card, settings drawer, speaker pills, keyboard shortcuts, sticky bottom action bar.
  - Connect/hang-up chimes, dual reactive wave ring with idle breathing glow, turn-duration timer.
  - Stereo session recorder (`L=You`, `R=Haru`, 24 kHz WAV, 10 min cap) + timestamped `.md` export.
- [x] **M3: Legacy Speech Translation Baselines**
  - `method-lfm/` (LFM3-Audio + pure-Rust Dynamic VAD, port 8765)
  - `method-whisper/` (Whisper + LLM decoupled pipeline, port 8766)
- [x] **M4: Live External-Drive Special-Model Benchmark & Real-Time Tuning (`44.3 GB` Verified)**
  - Verified all 5 external special-model families directly from `/run/media/xander/7A6601066600C4BB/Xander/models/` with zero NVMe copy (`LEAFCUTTER_CACHE_MB=768`, `RAYON_NUM_THREADS=4`): `Qwen3-VL-8B` (`4.92 GiB`, `"おはようございます、友達"`, `587 MB` RSS), `Qwen-Image-2.1` (`4.17 GiB`, `256×256` PNG in `6.70s`), `Ideogram-4.6-dev` (`5.76 GiB`, `256×256` PNG in `7.82s`), `TRELLIS.2-4B` (`15.1 GiB`, `.glb` mesh in `2.31s` at `587 MB` RSS), and `Haru-4B-Q8_0.gguf` (`6.17 GiB`, coherent speak-first dialogue `"Yeah. Yeah."` at `784 MB` RSS).
- [x] **M5: LeafcutterLLM Special-Skill Expansion (in `LeafcutterLLM` repo)**
  - Added `ModelArchitecture::Haru` (32L 3:1 Gated DeltaNet `ssm_a_log` + grouped V-head pairing + separate `attn_gate` + `codec.enc` steady-state silence `audio_in` projector + `haru.tokenizer.*` + Rayon/AVX2 `Q8_0` GEMM/GEMV) and `ModelArchitecture::Qwen3Vl`, plus `Q2_K`/`Q3_K`/`Q5_0`/`Q5_1` kernels.
  - Added `execute_gguf_dit_preview` (`qwen_image21` / `ideogram` -> PNG) and `execute_trellis2_staged_glb` (`TRELLIS.2-4B` -> glTF 2.0 `.glb`) with per-block/per-stage page eviction (`587–784 MB` active RSS).
- [x] **M6: Multi-Modality Kotoba GUI Shell & Live In-Process Execution**
  - [x] **Model Catalog API (`GET /api/catalog`), Auto External-Drive Discovery & 5-Tab Modality Rail** — auto-discovers `/run/media/$USER/*/Xander/models`, `KOTOBA_MODELS_ROOT`, and `../cynapse-mini/models`.
  - [x] Wired Translate tab (`POST /api/translate`) and Haru native text (`POST /api/haru/text`) directly to in-process `leafcutter::inference::engine::Engine`.
  - [x] Wired Image Gen tab (`POST /api/image/generate`) with optional Qwen3-VL prompt conditioning + auto-unload + GGUF Flow-DiT streaming -> live PNG preview & download.
  - [x] Wired 3D Gen tab (`POST /api/3d/generate`) with 3-stage `TRELLIS.2-4B` SafeTensors execution -> binary `.glb` download & interactive 3D canvas preview.
  - [x] Wired ComfyUI Workflow DAG (`POST /api/workflow/run`) with `IMAGE <-> MASK` polymorphism, sequential stage eviction, inline PNG/GLB/SVG output rendering, and verified 100% cache hit on repeat runs.
