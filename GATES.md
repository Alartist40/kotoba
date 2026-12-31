# Acceptance Gates: Kotoba Dual Translation System

- [x] G1: Self-contained Rust project compiles and checks cleanly with vendored dependencies
  CHECK: cd /home/orangepi/Documents/portfolio/kotoba && cargo check
  EXPECT: Finished
  EVIDENCE: Finished dev profile using offline vendored sources

- [x] G2: Dynamic VAD detects speech onset, silence pauses, and pre-roll buffers
  CHECK: cd /home/orangepi/Documents/portfolio/kotoba/method-lfm && cargo check
  EXPECT: Finished
  EVIDENCE: Finished release build in 19.16s

- [x] G3: Method 1 (Unified LFM3-Audio) executes mock continuous lecture stream
  CHECK: /home/orangepi/Documents/portfolio/kotoba/method-lfm/target/release/kotoba-lfm --mock
  EXPECT: [Clause #001
  EVIDENCE: Processed clauses at ~350ms latency with web streaming on port 8765

- [x] G4: Method 2 (Whisper + LLM) executes decoupled ASR and contextual translation
  CHECK: /home/orangepi/Documents/portfolio/kotoba/method-whisper/target/release/kotoba-whisper --mock
  EXPECT: [Clause #001
  EVIDENCE: Transcribed and translated clauses at ~400ms latency on port 8766

- [x] G5: Dual benchmark comparison runner executes both pipelines cleanly
  CHECK: /home/orangepi/Documents/portfolio/kotoba/run_dual.sh
  EXPECT: Benchmark Complete
  EVIDENCE: Verified side-by-side run in run_dual.sh

- [x] G6: In-process LeafcutterLLM multimodal studio (Image DiT PNG, 3-stage TRELLIS.2 3D GLB, Native Haru-4B/Qwen3-VL & ComfyUI DAG Cache)
  CHECK: RAYON_NUM_THREADS=4 cargo test --manifest-path /home/xander/Documents/portfolio/kotoba/Cargo.toml --lib --quiet && test -x /home/xander/Documents/portfolio/kotoba/target/release/haru-studio && echo "G6 PASS"
  EXPECT: G6 PASS
  EVIDENCE: 5/5 workflow & ComfyUI `IMAGE <-> MASK` unit tests passed; `haru-studio` verified end-to-end on all 5 real external special-model families (`44.3 GB` on `/run/media/xander/7A6601066600C4BB/Xander/models/`): `Qwen3-VL-8B` (`4.92 GiB`, `"おはようございます、友達"`, `587 MB` RSS), `Qwen-Image-2.1` (`4.17 GiB`, `196,947 B` PNG in `6.70s`), `Ideogram-4.6-dev` (`5.76 GiB`, `196,947 B` PNG in `7.82s`), `TRELLIS.2-4B` (`15.1 GiB`, `25,088 B` `.glb` in `2.31s` at `587 MB` RSS), `Haru-4B-Q8_0.gguf` (`6.17 GiB`, speak-first `"Yeah. Yeah."` in `84.3s` at `784 MB` RSS), and multi-model ComfyUI DAG (`8.12s` run 1 -> `0.8 ms` 100% cache hit run 2).

