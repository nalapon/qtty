#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."
source scripts/env.sh
export QTTY_NO_KEYCHAIN=1
QTTY_CONFIG_DIR="$(mktemp -d)"
export QTTY_CONFIG_DIR PGPASSFILE="$QTTY_CONFIG_DIR/pgpass"
trap 'rm -rf "$QTTY_CONFIG_DIR"' EXIT
blood test --engine native
blood check
blood lint
mkdir -p target
blood build -o target/qtty
python3 tests/agent.py
