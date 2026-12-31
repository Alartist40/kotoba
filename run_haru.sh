#!/usr/bin/env bash
set -euo pipefail

# Haru-4B full-duplex speech launcher for Kotoba (powered by speech.cpp + Vulkan)
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
SPEECH_BIN="${SPEECH_BIN:-$ROOT/speech.cpp/build/speech}"
MODEL="${HARU_MODEL:-}"
if [[ -z "$MODEL" ]]; then
    for cand in \
        "/run/media/$USER"/*/Xander/models/sakasegawa/Haru-4B-GGUF/Haru-4B-Q8_0.gguf \
        "/run/media/$USER"/*/models/sakasegawa/Haru-4B-GGUF/Haru-4B-Q8_0.gguf \
        "/home/orangepi/Downloads/models/sakasegawa/Haru-4B-GGUF/Haru-4B-Q8_0.gguf"; do
        if [[ -f "$cand" ]]; then
            MODEL="$cand"
            break
        fi
    done
    MODEL="${MODEL:-/home/orangepi/Downloads/models/sakasegawa/Haru-4B-GGUF/Haru-4B-Q8_0.gguf}"
fi
DEVICE="${HARU_DEVICE:-Vulkan0}"
LANG_CODE="${HARU_LANG:-en}"
MAX_SECONDS="${HARU_MAX_SECONDS:-300}"
NAME="${HARU_NAME:-Haru}"
PERSONA="${HARU_PERSONA:-Natural, concise conversational partner.}"
PORT="${HARU_PORT:-8080}"
MIN_AVAIL_MB="${HARU_MIN_AVAIL_MB:-7600}"

MODE="${1:-serve}"

usage() {
    cat <<EOF
Usage: $0 [serve|talk|test|info]

Modes:
  studio  Launch standalone Haru Studio GUI on http://127.0.0.1:${HARU_STUDIO_PORT:-8780}
  serve   Start local web UI (Talk tab) + /v1/dialogue API on http://127.0.0.1:$PORT
  talk    Live full-duplex mic + headphones conversation (Ctrl-C to stop)
  test    Run offline 2s silence WAV test with --speak-first -> ./haru_reply.wav
  info    Print model metadata and available compute devices

Env overrides:
  HARU_MODEL        Path to .gguf (default: $MODEL)
  HARU_DEVICE       Vulkan0 | CPU | auto (default: $DEVICE)
  HARU_LANG         en | ja | zh | ko | es | fr | de | pt | ru (default: $LANG_CODE)
  HARU_MAX_SECONDS  Max session seconds / KV allocation (default: $MAX_SECONDS)
  HARU_NAME         Character name (default: $NAME)
  HARU_PERSONA      Character persona text
  HARU_PORT         HTTP port for serve mode (default: $PORT)
EOF
}

if [[ "$MODE" == "-h" || "$MODE" == "--help" ]]; then
    usage
    exit 0
fi

if [[ "$MODE" == "studio" ]]; then
    if [[ ! -x "$ROOT/target/release/haru-studio" ]]; then
        echo "Building Kotoba Studio release binary..."
        (cd "$ROOT" && cargo build --release --bin haru-studio)
    fi
    exec "$ROOT/target/release/haru-studio"
fi

if [[ ! -x "$SPEECH_BIN" ]]; then
    echo "Error: speech binary not found at $SPEECH_BIN" >&2
    exit 1
fi
if [[ ! -f "$MODEL" ]]; then
    echo "Error: Haru model not found at $MODEL" >&2
    exit 1
fi

check_ram() {
    local avail_kb avail_mb
    avail_kb="$(awk '/^MemAvailable:/ {print $2}' /proc/meminfo)"
    avail_mb=$((avail_kb / 1024))
    echo "Available RAM: ${avail_mb} MB (recommended >= ${MIN_AVAIL_MB} MB for Q8_0)"
    if (( avail_mb < MIN_AVAIL_MB )) && [[ "${HARU_FORCE:-0}" != "1" ]]; then
        echo "Refusing to start to avoid OOM killing your desktop." >&2
        echo "Close heavy apps (browser/IDE) and run again from a plain terminal, or set HARU_FORCE=1 to override." >&2
        exit 1
    fi
}

case "$MODE" in
    info)
        "$SPEECH_BIN" --version
        "$SPEECH_BIN" devices
        "$SPEECH_BIN" info "$MODEL"
        ;;
    studio)
        exec "$ROOT/target/release/haru-studio"
        ;;
    serve)
        check_ram
        echo "Starting Haru-4B web UI at http://127.0.0.1:${PORT} (Ctrl-C to stop)..."
        exec "$SPEECH_BIN" serve "$MODEL" --device "$DEVICE" --host 127.0.0.1 --port "$PORT"
        ;;
    talk)
        check_ram
        echo "Starting live full-duplex conversation with Haru-4B (use headphones; Ctrl-C to stop)..."
        exec "$SPEECH_BIN" talk "$MODEL" \
            --live \
            --device "$DEVICE" \
            --max-seconds "$MAX_SECONDS" \
            --language "$LANG_CODE" \
            --name "$NAME" \
            --persona "$PERSONA"
        ;;
    test)
        check_ram
        local_in="/tmp/haru_in_$$.wav"
        trap 'rm -f "$local_in"' EXIT
        python3 -c "import wave; w=wave.open('$local_in','w'); w.setnchannels(1); w.setsampwidth(2); w.setframerate(24000); w.writeframes(b'\x00\x00'*48000); w.close()"
        "$SPEECH_BIN" talk "$MODEL" \
            --device "$DEVICE" \
            --max-seconds 20 \
            --language "$LANG_CODE" \
            --speak-first \
            --name "$NAME" \
            --persona "$PERSONA" \
            -o "$ROOT/haru_reply.wav" \
            "$local_in"
        ls -lh "$ROOT/haru_reply.wav"
        ;;
    *)
        usage >&2
        exit 2
        ;;
esac
