# Implementation Log: Kotoba (Append-Only)

## [2026-11-05 - Initialization & Single-Method Pipeline]
- Action: Initialized project scaffolding, PLAN.md, and GATES.md inside `portfolio/kotoba/`.
- Decision & Rationale: Chosen pure Rust stack for speed, zero Python dependency hell, and embedded memory safety.
- Deviations: None.
- Next: Build out initial pipeline.

## [2026-11-06 - Handy Deconstruction & Dual Architecture Build]
- Action:
  1. Cloned and reverse-engineered `cjpais/Handy` to extract its audio chunking and VAD logic.
  2. Stripped all bloat (Tauri GUI, system tray, clipboard hooks, platform window APIs).
  3. Extracted and built a zero-dependency pure-Rust `DynamicVad` (RMS energy + pre-roll buffer + natural pause detection).
  4. Scaffolded and compiled `method-lfm/` (Method 1: Unified LFM3-Audio + VAD + rolling sentence memory).
  5. Scaffolded and compiled `method-whisper/` (Method 2: Decoupled Whisper ASR + local LLM contextual translation).
  6. Fixed port collision on port 8080 (qbittorrent) by assigning dedicated ports 8765 and 8766.
  7. Built release binaries for both methods and created `run_dual.sh` for side-by-side benchmarking.
- Verification: Both release binaries run and stream subtitles via SSE to mobile/laptop browsers.
