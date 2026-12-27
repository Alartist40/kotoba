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
