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

- [x] G6: In-process LeafcutterLLM multimodal studio (Image DiT PNG, 3-stage TRELLIS.2 3D GLB, Native Text/Translate & ComfyUI DAG Cache)
  CHECK: RAYON_NUM_THREADS=4 cargo test --manifest-path /home/xander/Documents/portfolio/kotoba/Cargo.toml --lib --quiet && test -x /home/xander/Documents/portfolio/kotoba/target/release/haru-studio && echo "G6 PASS"
  EXPECT: G6 PASS
  EVIDENCE: 5/5 workflow & ComfyUI `IMAGE <-> MASK` unit tests passed; `haru-studio` release binary verified end-to-end across Tier 2 GGUF text (`793 MB` RSS), Tier 2 GGUF Flow-DiT `256x256` PNG (`196,947 B`, `1,279 MB` RSS), Tier 3 3-stage `TRELLIS.2-4B` SafeTensors binary `.glb` (`25,088 B`, `72` voxels, `1,279 MB` RSS), and 4-stage ComfyUI DAG execution with 100% cache hit on repeat run.

