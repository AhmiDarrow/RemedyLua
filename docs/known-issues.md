# Known issues

The open issues in RemedyLua 0.4.0. Each has an ID that tests and code comments refer to.
`docs/reference.md` (Budgets) explains the limits these touch.

`tests/test_lists.rs` reads the status column below: a test marked `[known]` in
`tests/timing.list` must name an issue whose status says open.

| ID | Severity | Summary | Status |
|---|---|---|---|
| SEC8-G3 | medium | At the memory limit, an allocation's full collection under a small per-call fuel stalls the program for many calls in a row when incremental collection cannot free enough memory first. The work is charged, never skipped, and the program resumes once memory fits. | mitigated on the 800,000-key workload; worst-case progress remains open |
| SEC8-F4-L | low | A table rehash bigger than one call's fuel is done across calls. A host write that changes the table's layout between those calls discards the kept work, so a host that does so often enough keeps the script's write from going in. | open, documented limitation: leave such a table alone between calls, or give the calls more fuel |
| SEC8-F2 | low | Clearing the dead part of a thread's stack at the collector's atomic step charges the whole stack even when all of it is live: about a quarter of a fuel per slot on a big live stack. | open |
| SEG-W2 | info | The worst pause on wasm while a segmented array part grows has not been measured end to end. | open |
| VER-G2 | low | `collectgarbage("step")` (a basic step) returns true when a cycle began or ended in it; C returns true only when one ended, so `repeat until collectgarbage("step")` can stop before a small heap's garbage is freed (the PUC-Rio `gc.lua` check at line 194). | open, divergence kept for determinism: see below |
| API-R1 | info | The resumable host call (`Lua::start_call`, feature `unstable-resumable`) has no settled signature. | open: unstable, may change |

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

## VER-G2 `collectgarbage("step")`'s answer

Answering true only when the step ended a cycle, as C does, made fuel follow the hash
seed: the step a cycle ends at follows how its work splits into steps (a step stops after
the object that passes its budget, and the object order follows the seed), and a script
that branches on the answer then runs different code. `s6gc_2e_rebuilds_of_a_table_traversed_in_chunks`
caught it (89,745,858 fuel under seeds 1 and 7, 89,745,849 under `0xdeadbeef`).

Running C's whole basic step instead (`incstep` with no debt, about 50 of our steps) so
the answer comes at a fixed point did not settle it, and opened a second problem: near the
end of a call's fuel each step's budget is 1 unit but it still traverses a 4,096-slot
chunk, owed rather than charged, so one call of `s6gc_2e_a_big_table_is_marked_a_chunk_a_step`
ran about 2,500 such chunks (20 ms) past its fuel. That attempt is kept on the branch
`wip/ver-g2-incstep`. A fix needs the answer, and the steps a basic step runs, to follow the
work done rather than where steps fall: for example, count a basic step's work in units and
end the cycle's last step on a unit boundary the seed cannot move.
