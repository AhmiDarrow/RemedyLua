# Changelog

## [Unreleased]

### Added

- The official PUC-Rio Lua 5.4.7 test suite, run through the public API
  (`tools/puc-suite.sh`, `examples/puc_suite.rs`, a non-blocking CI workflow): 15 of 27
  runnable files pass, and every failure is explained in `docs/compat/puc-test-suite.md`.
- cargo-fuzz targets in `fuzz/` (their own workspace): the lexer, the parser and compiler
  against the reference front end, the type checker and formatter, compile-and-run under
  tight limits, and an `arbitrary` generator of valid Lua and `.rlua` programs run with the
  fast loop on and off. `tools/fuzz.sh`, a weekly workflow, `docs/fuzzing.md`.
- `docs/determinism.md`: every source of nondeterminism a script can see and how the host
  fixes it, with a replay test (`tests/determinism.rs`).

### Fixed

- No more whole-heap copies when the heap grows (SEC8-S2). A slab of objects was one
  `Vec` natively, and its doubling copied the whole slab wherever `realloc` cannot grow a
  block in place: every doubling on Windows (30 to 50 ms in one call at a million tables)
  and once across glibc's mmap threshold (10 to 14 ms at about 131,000 tables). Slabs now
  grow by chunks of about 4 MiB that never move, on every target (as they already did on
  wasm). A heap of at most one chunk per object kind is read exactly as before.
- Fuel now covers freeing garbage (GC-P1). The sweep charged a dead object the same as a
  live one, though freeing it costs about 90 ns against a few for a live one: a full
  collection of 400,000 dead tables took 36 ms for 0.1M fuel, 38 times the CPU per
  fuel of plain code, so a script's garbage made the host work for free. A dead object
  now costs 38 units of collector work (12 for a closure or upvalue), measured to bring
  every kind to the CPU per fuel of plain code. The collector's pacing is unchanged; only
  the fuel is. Programs that make a lot of garbage use more fuel than in 0.3.0.
- The collector's atomic step is bounded again when tables grew during the cycle (GC-P2).
  Slots a table grew into while marking was under way were paid for as it grew, so the
  atomic step charged nothing for them, and it did not count them toward its allowance
  either: a weak array grown to a million entries during a cycle was scanned in one step,
  14 to 16 ms inside a 5 ms call. Those slots now bound the step (still without being
  charged again), as they already did for incremental marking: the same workload's atomic
  phase runs in 9 steps of at most about 400,000 slots.

### Performance

- Over the whole of this release, against 0.3.0 by instruction count: +0.05% on average
  across the 21 benchmarks. `binary_trees` (+3.6%) and `string_build` (+2.6%) go past
  the 2% per-benchmark budget, by choice: they keep heaps bigger than one slab chunk, and
  reading past it is the price of never copying the heap. That trade removes stalls of
  30 to 50 ms on Windows; on the GC latency workload the slowest call went from about
  37 ms to 15 ms.
- A compile-time constant `_ENV` (`local _ENV <const> = 11`) is indexed when the code runs,
  as in C Lua, instead of being refused when it compiles ("_ENV is a constant").
- `string.gsub` returns the subject itself (the same string object) when it replaced
  nothing, as C Lua does.
- A field named `_ENV` no longer makes a name "global" in error messages (`a._ENV.x` is
  "field 'x'", as in C Lua 5.4.7).
- Under a small memory cap, a loop that only makes garbage runs until its fuel ends instead
  of stopping with a memory error, and `memory_used` stays within the cap (VER-M1). Every
  object kind is now charged at least its slab slot, and a new function counts the free slot
  it reuses.

## [0.3.0] - 2026-11-28

### Added

- Typed host functions: `Lua::create_typed`, `create_typed_mut`, `register_typed` and
  `register_typed_mut` take `Fn(&mut Lua, A) -> Result<R, Error>`, with arguments read
  through the new `FromLua` / `FromLuaMulti` traits (tuples up to twelve, `Variadic<T>`
  for the rest) and results made through `IntoLua` / `IntoLuaMulti`. Mismatches give C
  Lua's `bad argument #n to 'f' (...)` messages. Copying strings and `Data` out of the
  script is charged fuel. See "Typed host functions" in `docs/reference.md`.
- `Error::BadArgument { position, message }`, which any host function can return to raise
  a named argument error.
- `serde` feature: `Serialize` / `Deserialize` for `Data` (sequences for tables keyed
  `1..=n`, maps otherwise; nesting capped at `MAX_SERDE_DEPTH`, 64). The default build
  still has no dependencies.
- Host-compiled chunks: `Lua::compile` / `compile_with` give a `CompiledChunk` (`Arc`,
  `Send + Sync`) that `Lua::load_compiled` instantiates in any state without compiling
  again: the same results, fuel, errors and debug info as `load` of the source, with
  its memory charged (and, inside a call, the fuel of copying it). A fresh state with a
  2,000-line prelude starts ~19x faster (`examples/precompiled.rs`). There is no way to
  make a chunk from bytes, and `load` still refuses binary chunks.
- Async host functions: `Lua::create_async_function` / `register_async` return a future
  and suspend the script's call until it is ready; `Lua::call_async` runs a script as a
  runtime-agnostic `CallFuture`. Suspending costs no fuel and is invisible to the script
  (same results and fuel as a plain host function). Thousands of states can share one
  executor thread. Inside coroutines, metamethods and library callbacks a call cannot
  suspend: "attempt to yield across a C-call boundary" (see `docs/known-issues.md`).
- `Lua::cancel_call` and `Lua::call_pending` are stable (they were behind
  `unstable-resumable`) and cover suspended calls too.

### Fixed

- Deeply nested host calls (Lua calling Rust calling Lua...) use about 30% less native
  stack per level on Windows: 126 levels fit the default 512 KiB `stack_bytes` in release
  builds (was 89), so the documented depth of 90 holds on every platform.
- `Lua::memory_used` and the internal pool accounts saturate instead of wrapping around
  in release builds.
- `io.open` collects and retries once at the memory cap before failing, like every other
  allocation.

### Performance

- Against 0.1.2 on the 21 benchmarks (instruction counts, `codegen-units=1`): mean +0.27%;
  `coroutines` +2.2%, mostly from the native-stack fix above; every other benchmark under
  +0.8%.

## [0.1.2] - 2026-11-25

### Fixed

- Incremental marking visits children of hash tables in a deterministic order (SEC7-G2).
  Overwrites during marking now give the same progress across hash seeds on the
  multi-cycle collector regression.
- Table constructors can reuse a free slab slot at the memory cap when the net
  allocation fits. This avoids an unnecessary emergency collection.
- Under memory pressure, fuel-limited calls collect more frequently and can reclaim
  newly constructed Lua tables within the current marking cycle (SEC8-G3).

## [0.1.1] - 2026-11-23

### Fixed

- README and API-doc links point at the GitHub repository, so they work on crates.io and docs.rs.

## [0.1.0] - 2026-11-22

### Added

- RemedyLua 0.1: the language (lexer, parser, compiler, VM, incremental GC, standard library, limits, host API).
- `Lua::collector_status`: the collector's phase, the fuel already owed to it, and a floor on what the cycle under way still needs (`CollectorStatus`, `CollectorPhase`).

### Known limitations

See [`docs/known-issues.md`](docs/known-issues.md) for every open issue.

- A collection cycle's fuel charge can differ with the hash seed (SEC7-G2): the same program run under two seeds can stop at slightly different points under a fixed per-call fuel.
- At the memory limit, a program that allocates fast can stall for many calls while the allocation's full collection runs under a small per-call fuel (see Budgets in `docs/reference.md`).
- A table rehash made across calls starts again when the host changes that table's layout between the calls, so a host that does so often enough keeps the script's write from going in (see Budgets in `docs/reference.md`).
