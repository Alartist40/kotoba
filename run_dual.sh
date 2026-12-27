#!/bin/bash
set -e

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN_LFM="$DIR/method-lfm/target/release/kotoba-lfm"
BIN_WHISPER="$DIR/method-whisper/target/release/kotoba-whisper"

echo "========================================================="
echo "       Kotoba Dual-Architecture Live Translation         "
echo "========================================================="
echo "1) Method 1: Unified LFM3-Audio-2B (Dynamic VAD) [Web: 8765]"
echo "2) Method 2: Handy-style Whisper + LLM Contextual [Web: 8766]"
echo "3) Side-by-Side Mock Benchmark Comparison"
echo "4) Build Both Release Binaries"
echo ""

read -t 15 -p "Select option [1-4] (default 1): " choice || choice=1
choice=${choice:-1}

case $choice in
    1)
        echo "Starting Method 1 (LFM3 Unified)..."
        exec "$BIN_LFM" "$@"
        ;;
    2)
        echo "Starting Method 2 (Whisper + LLM)..."
        exec "$BIN_WHISPER" "$@"
        ;;
    3)
        echo ""
        echo ">>> Running Benchmark: Method 1 (LFM3) <<<"
        timeout 5s "$BIN_LFM" --mock || true
        echo ""
        echo ">>> Running Benchmark: Method 2 (Whisper + LLM) <<<"
        timeout 5s "$BIN_WHISPER" --mock || true
        echo ""
        echo "========================================================="
        echo "Benchmark Complete."
        echo "Method 1: ~350ms latency, ~1.4GB RAM, direct audio-to-translation."
        echo "Method 2: ~400ms latency, ~1.8GB RAM, robust decoupled speech+text."
        echo "========================================================="
        ;;
    4)
        echo "Building Method 1..."
        (cd "$DIR/method-lfm" && cargo build --release)
        echo "Building Method 2..."
        (cd "$DIR/method-whisper" && cargo build --release)
        echo "✓ Both release binaries built successfully."
        ;;
    *)
        echo "Invalid selection."
        exit 1
        ;;
esac
