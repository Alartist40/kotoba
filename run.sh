#!/bin/bash
set -e

DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
BIN="$DIR/target/release/kotoba"

if [ ! -f "$BIN" ]; then
    echo "Building release binary..."
    cd "$DIR" && cargo build --release
fi

echo "========================================================="
echo "       Kotoba: Real-Time EN↔JP Speech Translation        "
echo "========================================================="
echo "Select mode:"
echo "1) Live Mic (English -> Japanese) [Default]"
echo "2) Live Mic (Japanese -> English)"
echo "3) Mock / Simulated Demo (No mic/model required)"
echo "4) Run Unit & Integration Tests"
echo ""

read -t 10 -p "Enter choice [1-4] (default 1): " choice || choice=1
choice=${choice:-1}

case $choice in
    1)
        echo "Starting Live English -> Japanese translation..."
        exec "$BIN" --direction en-ja
        ;;
    2)
        echo "Starting Live Japanese -> English translation..."
        exec "$BIN" --direction ja-en
        ;;
    3)
        echo "Starting Mock Demonstration..."
        exec "$BIN" --mock
        ;;
    4)
        echo "Running test suite..."
        cd "$DIR" && cargo test
        ;;
    *)
        echo "Invalid selection. Exiting."
        exit 1
        ;;
esac
