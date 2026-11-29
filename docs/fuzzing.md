# Fuzzing

`fuzz/` holds cargo-fuzz (libFuzzer) targets. It is its own workspace, excluded from the
main one, so the main build, CI and `--locked` never see it. It needs a nightly toolchain
and `cargo install cargo-fuzz`, on Linux or macOS (on Windows, use WSL).

    tools/fuzz.sh corpus                  # fuzz/corpus/<target> from fuzz/seeds and tests/lua
    tools/fuzz.sh run <target|all> [secs] # default 60 s; FUZZ_JOBS=n for parallel jobs
    tools/fuzz.sh replay <target> <file>  # run one input, a crash file for instance
    tools/fuzz.sh tmin <target> <file>    # minimize a crash
    tools/fuzz.sh test                    # the fuzz crate's own tests

The crate is safe Rust, so the targets run without a sanitizer (`-s none`). Debug assertions
and overflow checks are on (`-a`). `.github/workflows/fuzz.yml` runs each target for 5
minutes every week and on demand, and uploads what it finds.

## Targets

| Target | Input | Checks |
|---|---|---|
| `lex` | bytes; the first byte picks `.lua` or `.rlua` | the lexer (`__front::lex`) never panics |
| `parse` | the same | the parser and compiler never panic, and the iterative front end agrees with the recursive reference one (`__front::parse_old`, `compile_old`): the same tree or error, the same prototypes. Where the reference stops at C Lua's ~200 syntax levels and the real one has no fixed level, the input is skipped, as in `tests/front_equiv.rs` |
| `check` | bytes, or a generated program | `remedy_lua::check` (the type checker) and `remedy_lua::format` never panic, and formatted source still parses |
| `run` | bytes | compile and run with every library under `Limits` fuel 10,000 and memory 64 KiB: the run invariants below |
| `gen` | a program `arbitrary` builds (`fuzz/src/program.rs`) | valid by construction, in Lua 5.4 or the `.rlua` dialect (annotations, `type` aliases, `+=` and the other compound forms, `continue`, backtick interpolation, `<const>`/`<close>`, `goto`, metamethod names, library calls). It is type-checked, then run twice, with the fast loop on and off: the run invariants, and both runs agree exactly (results, output, fuel left, memory held) |

The run invariants (`fuzz/src/lib.rs`):

- Nothing panics, and the state works for another call after any error.
- The state holds no more than its memory limit. By default the live bytes are checked, not
  the free slab slots counted with them (VER-M1, `docs/known-issues.md`).
  `FUZZ_STRICT_MEMORY=1` checks the whole account.
- Wall time is bounded by the fuel: a run may take `FUZZ_SLOW_MS` (default 250 ms) plus
  20 µs per source byte, about a hundred times what 10,000 instructions and a 4 KiB compile
  take. Past that, work went uncharged (an O(n²) the fuel does not see).

## Seeds and regressions

`fuzz/seeds/` holds small programs for each dialect feature. `tools/fuzz.sh corpus` adds the
Lua programs under `crates/remedy-lua/tests/lua`. The corpus and artifacts are not committed.

A crash, once understood, becomes a test in `crates/remedy-lua/tests/fuzz_regress.rs` (or
in the suite it belongs to). Inputs that showed a harness mistake stay in
`fuzz/regressions/<target>/` so `tools/fuzz.sh replay` keeps them passing.

## Findings so far

- **VER-M1** (`gen`, fixed, `fuzz_regress::garbage_loops_stay_within_a_small_cap`): under a
  small memory cap, a loop that only makes garbage ended with a memory error, and
  `memory_used` read past the cap. Two causes. Functions, tables, threads and prototypes
  were charged less than the slab slot their sweep moves into the slack (48 against 62
  bytes for a function), so freeing garbage raised the account. And a closure or host
  function was checked against the cap before it took a free slot whose bytes were counted
  already. Each kind's least charge now covers its slot (compile-time asserts in
  `heap.rs`), and function allocations charge their net growth (`Mem::charge_net`), as
  tables did.
- `parse`: inputs nested deeper than 200 levels, then a lexical error. The reference parser
  reports the level limit and the real one the lexical error. This is the documented
  difference (no fixed syntax level), not a bug; the harness now skips such inputs as
  `tests/front_equiv.rs` does (`fuzz/regressions/parse/level-limit-vs-lex-error`).
