# Determinism and replay

A host can make every run of a script repeat exactly: the same output bytes, results, fuel
and memory, on any thread or machine, with the fast loop on or off. This is for replays,
tests and lockstep simulations. Two things make it so:

```rust
let limits = Limits::default().hash_seed(seed);          // hashing, pairs order, math.random
let mut lua = Lua::new(limits, libs);
lua.set_os_clocks(Some(wall), Some(cpu));                // os.time, os.date, os.clock
```

`tests/determinism.rs` runs a script that touches each source below. It runs in fresh states
on this thread and another, with the fast loop on and off, and asserts identical output,
results, fuel and memory. A different seed must change the output, which keeps the check
from being vacuous.

## Every source a script can observe

| Source | Default | Deterministic with |
|---|---|---|
| `pairs` and `next` order, string hashing | a fresh random seed per state (against hash flooding) | `Limits::hash_seed` |
| `math.random`'s first state | from the same seed | `Limits::hash_seed` |
| `math.randomseed()` without arguments | fresh entropy | under a fixed `hash_seed`, the next value of the generator |
| `math.randomseed(n)` | deterministic | (always) |
| `os.time()`, `os.date()` without a time | the system clock | `Lua::set_os_clocks(Some(wall), _)`; `None` reads as 0 |
| `os.clock()` | the process time since the state was made | `Lua::set_os_clocks(_, Some(cpu))`; `None` reads as 0 |
| `os.date`'s local time zone | UTC (offset 0), never the machine's | `Lua::set_utc_offset` |
| `os.getenv` | the host's map, empty by default; the process environment is never read | `Lua::set_env` |
| `os.tmpname`, `io.popen`, `io.tmpfile`, `os.execute` | absent | |
| `io` streams and `io.open` | the host's (`set_stdin`, `set_stdout`, `set_file_opener`) | the host's streams |
| `require` | the host's modules | `Lua::add_module`, `set_module_loader` |
| Addresses in `tostring` (tables, functions, threads, userdata), `%p`, error messages | the object's slab slot (`0x55…`), never a pointer | the allocation sequence, so a seed and the same program |
| `collectgarbage("count")`, `"step"` results, when objects are collected | computed from object sizes and fuel, never the allocator or a clock | (always) |
| Weak tables and ephemerons clearing | the collector's schedule, which follows the allocation count | (always) |
| Fuel used | counted, never timed | (always) |
| Time limit, interrupt | the host's clock and handle | a host that wants replay leaves them out, or uses a clock it controls |

Internal hash maps with per-process seeds (`RandomState`) exist only where nothing iterates
them (the compiler's constant tables, the interner's collision groups), so they change
neither code nor fuel.

## Production seeds that replay

A fixed seed a script can learn weakens the hash-flooding defense, so the default seed is
fresh per state. A host that wants to replay a production run picks a secret seed from its
own random source, passes it with `hash_seed`, and stores it with the run. The seed is a
plain `u64`, so the host's entropy is the hook; nothing else in the state draws entropy,
except `math.randomseed()` without arguments when no seed was given.
