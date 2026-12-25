#!/usr/bin/env bash
# Install the headless EmbeddedBench binaries, libduckdb.so and systemd user unit.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
LIB_DIR="$PREFIX/lib/embeddedbench"
UNIT_DIR="${XDG_CONFIG_HOME:-$HOME/.config}/systemd/user"
SKILL_SRC="$ROOT/skills/probebench/SKILL.md"
SKILL_DIR="$PREFIX/share/embeddedbench/skills/probebench"

cd "$ROOT"
# `probe-rs-backend` is required for real SWD flash/reset and RTT (`rtt_swd`)
# ports; keep it on by default. Override FEATURES="" only for a lean build.
FEATURES="${FEATURES-probe-rs-backend}"
if [ -n "$FEATURES" ]; then
  cargo build --release -p daemon --features "$FEATURES"
else
  cargo build --release -p daemon
fi

DLL_DIR=""
for d in "$ROOT"/target/release/build/libduckdb-sys/*/out \
         "$ROOT"/target/release/build/libduckdb-sys-*/out; do
  if [ -f "$d/libduckdb.so" ]; then
    DLL_DIR="$d"
    break
  fi
done
if [ -z "$DLL_DIR" ]; then
  echo "error: libduckdb.so not found under target/release/build/libduckdb-sys*/out" >&2
  echo "hint: build with the default duckdb download-lib feature (no --no-default-features)." >&2
  exit 1
fi

install -d "$BIN_DIR" "$LIB_DIR" "$UNIT_DIR" "$SKILL_DIR"
install -m 0755 "$ROOT/target/release/embd" "$BIN_DIR/embd"
install -m 0755 "$ROOT/target/release/emb" "$BIN_DIR/emb"
install -m 0644 "$DLL_DIR/libduckdb.so" "$LIB_DIR/libduckdb.so"
install -m 0644 "$ROOT/packaging/embd.service" "$UNIT_DIR/embd.service"
install -m 0644 "$SKILL_SRC" "$SKILL_DIR/SKILL.md"

# Expose the bundled skill to local agent skill directories when present.
for AGENT_SKILLS in "$HOME/.agents/skills" "$HOME/.claude/skills"; do
  if [ -d "$AGENT_SKILLS" ]; then
    ln -sfn "$PREFIX/share/embeddedbench/skills/probebench" "$AGENT_SKILLS/probebench"
  fi
done

cat <<EOF
Installed:
  $BIN_DIR/embd
  $BIN_DIR/emb
  $LIB_DIR/libduckdb.so
  $UNIT_DIR/embd.service
  $SKILL_DIR/SKILL.md

The installed binaries carry rpath \$ORIGIN/../lib/embeddedbench, so direct use works
without LD_LIBRARY_PATH. Add to your shell profile:
  export PATH="$BIN_DIR:\$PATH"
For source-tree binaries, use 'cargo run' (it sets the loader path automatically), or
when running target/debug directly export:
  export LD_LIBRARY_PATH="$LIB_DIR\${LD_LIBRARY_PATH:+:\$LD_LIBRARY_PATH}"

Enable and start the daemon:
  systemctl --user daemon-reload
  systemctl --user enable --now embd

The daemon listens on \$XDG_RUNTIME_DIR/embeddedbench/embd.sock by default
(override with --socket or EMB_SOCKET). Headless human controls:
  emb ctl lock | unlock
  emb ctl pause --device-id D [--port-id P] | resume --device-id D [--port-id P]
Pin a workspace with:
  systemctl --user edit embd
EOF
