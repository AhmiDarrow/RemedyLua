#!/usr/bin/env bash
# Runs the official PUC-Rio Lua 5.4.7 test suite through RemedyLua: docs/compat/puc-test-suite.md.
#
#   tools/puc-suite.sh [out-dir]       (default target/puc)
#
# Downloads lua-5.4.7-tests.tar.gz from lua.org (checked against its SHA-256; never vendored)
# into $PUC_CACHE (default ~/.cache/lua), builds the `puc_suite` example in release mode and
# writes <out-dir>/puc-suite.md (the table) and <out-dir>/puc-suite.txt (the log). Building
# the examples needs LUA_SRC (the C oracle is a dev-dependency), as for the tests.
# Exit status: 0 when the run completed, whatever the pass rate (the job is informational).
set -euo pipefail
cd "$(dirname "$0")/.."
OUT=${1:-target/puc}
CACHE=${PUC_CACHE:-$HOME/.cache/lua}
SHA=8a4898ffe4c7613c8009327a0722db7a41ef861d526c77c5b46114e59ebf811e
DIR=$CACHE/lua-5.4.7-tests
if [ ! -f "$DIR/all.lua" ]; then
  mkdir -p "$CACHE"
  curl -fsSLo "$CACHE/lua-5.4.7-tests.tar.gz" https://www.lua.org/tests/lua-5.4.7-tests.tar.gz
  echo "$SHA  $CACHE/lua-5.4.7-tests.tar.gz" | sha256sum -c -
  # Extract from inside the directory: GNU tar on Windows reads "C:\..." as host:path.
  (cd "$CACHE" && tar xzf lua-5.4.7-tests.tar.gz)
fi
mkdir -p "$OUT"
cargo build --release -p remedy-lua --example puc_suite
ext=""
case "$(uname -s)" in MINGW* | MSYS* | CYGWIN*) ext=.exe ;; esac
"target/release/examples/puc_suite$ext" "$DIR" --md "$OUT/puc-suite.md" | tee "$OUT/puc-suite.txt"
