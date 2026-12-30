# Kotoba (言葉) — Special-Skill Multimodal GUI Harness

A lightweight, offline-first **Rust GUI harness** for special-skill, non-text AI models — built to run alongside **Cynapse Harness** and share the **LeafcutterLLM** 4-tier engine.

| Project | UI | Models |
|---|---|---|
| **Cynapse Harness** | TUI (Ratatui) | Text & coding models |
| **Kotoba** (this repo) | **GUI** (Rust + single offline HTML/CSS/JS) | **Full-duplex speech (`Haru-4B`), STT/TTS, image, video, 3D, and future multimodal models** |
| **LeafcutterLLM** | Shared Engine | 4-tier RAM/SSD/GPU execution for both text and special-skill GGUFs |

---

## Quick Start — Haru Studio (Full-Duplex Speech GUI)

```bash
./run_haru.sh studio
# Open http://127.0.0.1:8780
```

Other launcher modes:
```bash
./run_haru.sh serve   # Raw speech.cpp Talk tab + /v1/dialogue on :8080
./run_haru.sh talk    # Live CLI mic + headphones conversation
./run_haru.sh test    # 2s offline WAV --speak-first smoke test
./run_haru.sh info    # Model metadata & compute devices
```

### Haru & Multimodal Studio Features
- **ComfyUI-Style Workflow Graph (`🔗 Workflow` tab + `src/workflow.rs`)**:
  - Typed port DAG (`TEXT`, `SVG`, `AUDIO`, `IMAGE`, `LATENT`, `MESH_3D`, `VOICE`), Kahn cycle detection, and ComfyUI deterministic upstream node cache (`[CACHE HIT · 0 ms]`).
  - **ComfyUI JSON Importer** (`POST /api/workflow/import-comfy`): imports standard ComfyUI `{ "nodes": [...], "links": [...] }` workflows (e.g. `Abiray/Ideogram-4.6-dev-GGUF/workflows/Ideogram_4.6_dev_GGUF_T2I_Workflow.json`).
  - **Verified 5-Model HuggingFace Blueprints & Leafcutter Low-RAM Stage Planner**:
    - `baidu/Unlimited-SVG` (`DeepSeek-V2 MoE` 64 routed / top-6 + `SAM-ViT-B` + `CLIP-L` → ~1.15 GiB streamed peak via Leafcutter `ExpertStreamer`)
    - `AtomicChat/Qwen-Image-2.1-Turbo-Uncensored-GGUF` (`Qwen3-VL-8B` abliterated `--llm` + `mmproj` + DiT Turbo)
    - `Abiray/Ideogram-4.6-dev-GGUF` (K-quant Flow DiT, 512-dim AdaLN)
    - `higurashi-ai/Haru-4B` (`qwen3_5_text` 32L 3:1 Gated DeltaNet + 24 kHz `[8,5,5,4,2,2]` codec + 1-step Flow Head)
    - `microsoft/TRELLIS.2-4B` (`FlowEulerGuidanceIntervalSampler` `[0.6, 1.0]`, `rescale=0.7` + 32-ch SLAT `SparseConvNeXt3D`)
- **Engine control**: dynamic `.gguf` selector, `Vulkan0`/`CPU`/`auto`, RAM safety guard, KV cache warning (`> 600 s`), real HTTP `GET /v1/models` readiness probe, clean Start / Restart / Stop.
- **Languages & voices**: all 9 Haru languages (`en, ja, zh, ko, es, fr, de, pt, ru`) + `auto`, built-in **Record 5s**, WAV preview player, CPU-only `.wav` → `.voice.gguf` compile (tiny RAM).
- **Presets & UX**: 4 built-in presets (`EN Tutor`, `JA Partner`, `ZH Practice`, `Concise`) + save/delete custom presets, collapsible settings drawer, `localStorage` persistence, `Space`/`M`/`Esc` shortcuts, sticky bottom action bar.
- **Immersion & export**: connect/hang-up chimes, dual reactive wave ring with idle breathing glow (pauses when hidden/idle), turn-duration timer, stereo session recorder (`L=You`, `R=Haru` 24 kHz `.wav`) + timestamped `.md` export.

---

## Speech Translation Baselines (Existing)

### Method 1: Unified LFM3-Audio (`method-lfm/`, port `8765`)
Pure-Rust Dynamic VAD + rolling sentence context.
```bash
./method-lfm/target/release/kotoba-lfm --mock
```

### Method 2: Handy-Style Whisper + LLM (`method-whisper/`, port `8766`)
Decoupled Whisper ASR + local LLM translation.
```bash
./method-whisper/target/release/kotoba-whisper --mock
```

### Dual Launcher
```bash
./run_dual.sh
```

See [PLAN.md](PLAN.md) and [AGENTS.md](AGENTS.md) for architecture boundaries and the LeafcutterLLM expansion roadmap.
