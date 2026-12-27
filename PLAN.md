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
- [ ] **M4: Live Hardware Benchmark & Real-Time Tuning**
  - Measure real `Haru-4B-Q8_0.gguf` step time (`ms / 133 ms`) on `Vulkan0` (and compare `Q6_K` / swapfile options if needed).
- [ ] **M5: LeafcutterLLM Special-Skill Expansion (in `LeafcutterLLM` repo)**
  - Add `ModelArchitecture::Haru` (reuses Leafcutter's Qwen3.5 DeltaNet kernels in `rust/src/inference/deltanet.rs`).
  - Stream 32 backbone layers via `direct_io.rs` / `streaming_ornith.rs`; keep codec + audio head resident.
  - Pin `(card_tokens, voice_latent_prefix, recurrent_state)` per `(language, voice)` in `PinPool` (`cache/pin_pool.rs`) for instant switching.
- [ ] **M6: Multi-Modality Kotoba GUI Shell & Model Adapters**
  - [x] **Model Catalog API (`GET /api/catalog`), Companion Checker & 5-Tab Modality Rail** — live scan of all 5 special-skill model families on disk:
    - `Haru-4B` (`haru`, GGUF, 6.2 GiB) — **Live** via `speech.cpp` (`Vulkan0`)
    - `Hy-MT2-1.8B` (`hunyuan-dense`, GGUF, 1.05 / 1.78 GiB) — **Live across ALL 3 LeafcutterLLM tiers** (`T1` CPU, `T2` Native Pure-Rust Layer Stream, `T4` Vulkan GPU at 21.9 tok/s)
    - `Qwen-Image-2.1 Omni` (`qwen_image21`, GGUF, 4.17 / 7.16 GiB) — DiT backbone inspected (`BF16`/`Q4_K`/`Q6_K`); companion 2D VAE + Qwen2.5-VL text encoder flagged in UI
    - `Ideogram-4.6-dev` (`ideogram`, GGUF, 5.76 GiB) — DiT backbone inspected (`BF16`/`Q4_K`/`Q6_K`, 512-dim AdaLN); companion VAE + text encoder flagged in UI
    - `TRELLIS.2-4B` (`FlowEuler DiT + Shape/Tex VAE`, SafeTensors, 15.2 GiB total, ~2.5–3 GiB/stage) — companion `ss_dec_conv3d_16l8_fp16` + DINOv2 encoder flagged in UI
  - [x] Wire `Hy-MT2-1.8B` Translate tab via **LeafcutterLLM** (`T1` / `T2` / `T4`) + single-active-model auto-unload + `Haru → Hy-MT2` transcript handoff + drag-and-drop modality routing
  - [ ] Add Image Gen execution (`Qwen-Image-2.1` / `Ideogram-4.6-dev`) once companion VAE/text encoders are downloaded and DiT sampler is wired in LeafcutterLLM
  - [ ] Add 3D Gen execution (`TRELLIS.2-4B`) with stage-by-stage SafeTensors execution + `.glb` viewer once `ss_dec_conv3d_16l8_fp16` & DINOv2 are downloaded
