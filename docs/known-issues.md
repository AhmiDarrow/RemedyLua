# Known issues

The open issues in RemedyLua 0.3.0. Each has an ID that tests and code comments refer to.
`docs/reference.md` (Budgets) explains the limits these touch.

`tests/test_lists.rs` reads the status column below: a test marked `[known]` in
`tests/timing.list` must name an issue whose status says open.

| ID | Severity | Summary | Status |
|---|---|---|---|
| SEC8-G3 | medium | At the memory limit, an allocation's full collection under a small per-call fuel stalls the program for many calls in a row when incremental collection cannot free enough memory first. The work is charged, never skipped, and the program resumes once memory fits. | mitigated on the 800,000-key workload; worst-case progress remains open |
| SEC8-F4-L | low | A table rehash bigger than one call's fuel is done across calls. A host write that changes the table's layout between those calls discards the kept work, so a host that does so often enough keeps the script's write from going in. | open, documented limitation: leave such a table alone between calls, or give the calls more fuel |
| SEC8-F2 | low | Clearing the dead part of a thread's stack at the collector's atomic step charges the whole stack even when all of it is live: about a quarter of a fuel per slot on a big live stack. | open |
| SEG-W2 | info | The worst pause on wasm while a segmented array part grows has not been measured end to end. | open |
| API-R1 | info | The resumable host call (`Lua::start_call`, feature `unstable-resumable`) has no settled signature. | open: unstable, may change |
| VER-M1 | medium | Under a small memory cap (seen at 64 to 256 KiB), a loop that only makes garbage (closures, tables) ends with a memory error instead of running out of fuel, and `memory_used` reads past the cap (316,035 of 262,144 bytes for closures). The first collection is the emergency one at the cap; it frees the dead objects into their slab's free slots, which count at the slot size (`Slab::slot_bytes`), more than each object was charged, so freeing garbage raises the account; an allocation is then charged before it takes a free slot's slack, and is refused. Found by the fuzzer (`fuzz_regress::garbage_loops_stay_within_a_small_cap`). | open |

## SEC8-G3 retention at the memory cap

Before the pacing change, on the 800,000-key workload, the state first came within 32 MiB of the cap on call
1,891 and within 1 KiB on call 2,187. During those 296 calls the script appended
165,711 distinct new tables to its weak-value table. At the second snapshot, 560
still had a strong owner. A full collection cleared the other 165,151 and kept all
560 survivors. Seeds 1 and 7 gave the same counts. The probe stores unrooted
handles on the host and runs the full collection only after the second snapshot.

To repeat the measurement:

```sh
cargo test --release -p remedy-lua --test all -- --exact --ignored --nocapture sweep6::sec8_g3_newborn_retention
```

Compare collector changes over at least 8,000 calls as well as the initial
3,300. Record both the longest run without script progress and the number of
inserts completed. Earlier reclamation alone shortened the first stall in a
prototype but increased the longest stall over the longer run.

## Async host functions inside coroutines

A call from `Lua::call_async` cannot suspend inside a coroutine: coroutines are resumed
through Rust, so an async host function called there raises "attempt to yield across a
C-call boundary" (caught by `coroutine.resume` as its error), as one called from a
metamethod or a library callback does. Nothing is left pending and the state goes on.
Calling the async function outside the coroutine and passing the value in works (yielding
the coroutine around it is fine). Lifting this needs coroutines resumed without Rust
recursion.

## Workarounds for hosts

- Give a state memory headroom above its scripts' working set, or larger calls, to avoid
  the stall at the memory limit (SEC8-G3). `Lua::collector_status` shows the collector's
  phase, the fuel it is already owed, and a floor on what the cycle under way still needs.
