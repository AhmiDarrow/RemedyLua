#!/usr/bin/env bash
# Fuzzing RemedyLua with cargo-fuzz (libFuzzer): docs/fuzzing.md.
#
#   tools/fuzz.sh corpus                 build fuzz/corpus/<target> from fuzz/seeds and tests/lua
#   tools/fuzz.sh run <target|all> [secs] fuzz one target (or each in turn) for secs (default 60)
#   tools/fuzz.sh test                   the fuzz crate's own tests (generator, invariants)
#   tools/fuzz.sh tmin <target> <file>   minimize a crash file
#   tools/fuzz.sh replay <target> <file> run one input (a crash file) once
#
# Needs a nightly toolchain and cargo-fuzz (`cargo install cargo-fuzz`), on Linux or macOS
# (libFuzzer on Windows MSVC is not supported here: use WSL). The crate is safe Rust, so no
# sanitizer is used (`-s none`); debug assertions and overflow checks are on (`-a`).
# Environment: FUZZ_JOBS (parallel jobs for `run`, default 1), FUZZ_SLOW_MS (the time
# invariant's base, default 250), FUZZ_STRICT_MEMORY=1 (hold free slab slots to the cap too),
# FUZZ_ARGS (more libFuzzer flags, e.g. -len_control=0 for `gen`'s longer programs).
set -euo pipefail
cd "$(dirname "$0")/.."
TARGETS=(lex parse check run gen)
TC=${FUZZ_TOOLCHAIN:-nightly}
FLAGS=(-s none -a)

corpus() {
  local t f sel
  for t in lex parse check run; do
    mkdir -p "fuzz/corpus/$t"
    # A leading byte picks the dialect: odd is .rlua (check's odd is raw source).
    while IFS= read -r -d '' f; do
      case "$f" in *.rlua) sel='\x01' ;; *) sel='\x00' ;; esac
      [ "$t" = check ] && sel='\x01'
      { printf "$sel"; cat "$f"; } > "fuzz/corpus/$t/seed-$(printf '%s' "$f" | sha1sum | cut -c1-16)"
    done < <(find fuzz/seeds crates/remedy-lua/tests/lua -type f \( -name '*.lua' -o -name '*.rlua' \) -size -16k -print0)
  done
  mkdir -p fuzz/corpus/gen
  echo "corpus: $(find fuzz/corpus -type f | wc -l) files"
}

run_one() {
  local t=$1 secs=$2
  mkdir -p "fuzz/corpus/$t" "fuzz/artifacts/$t"
  echo "== fuzz $t for ${secs}s"
  local par=()
  # (-jobs writes fuzz-<n>.log files: only for more than one.)
  if [ "${FUZZ_JOBS:-1}" -gt 1 ]; then par=(-jobs="$FUZZ_JOBS" -workers="$FUZZ_JOBS"); fi
  (cd fuzz && cargo "+$TC" fuzz run "${FLAGS[@]}" "$t" "corpus/$t" -- \
    -max_total_time="$secs" -max_len=4096 -timeout=10 -rss_limit_mb=2048 \
    -print_final_stats=1 ${par[@]+"${par[@]}"} ${FUZZ_ARGS:-})
}

case "${1:-}" in
  corpus) corpus ;;
  run)
    t=${2:?target or all}; secs=${3:-60}
    [ -d fuzz/corpus/lex ] || corpus
    if [ "$t" = all ]; then
      rc=0
      for t in "${TARGETS[@]}"; do run_one "$t" "$secs" || rc=1; done
      exit $rc
    fi
    run_one "$t" "$secs"
    ;;
  test) (cd fuzz && cargo "+$TC" test --lib) ;;
  tmin) f=$(realpath "${3:?file}"); (cd fuzz && cargo "+$TC" fuzz tmin "${FLAGS[@]}" "${2:?target}" "$f") ;;
  replay) f=$(realpath "${3:?file}"); (cd fuzz && cargo "+$TC" fuzz run "${FLAGS[@]}" "${2:?target}" "$f") ;;
  *) sed -n '2,15p' "$0"; exit 2 ;;
esac
