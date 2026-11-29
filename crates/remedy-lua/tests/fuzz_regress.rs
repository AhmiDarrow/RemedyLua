//! Regressions from the cargo-fuzz targets (`fuzz/`, `docs/fuzzing.md`), minimized.
use remedy_lua::{Error, Libs, LimitKind, Limits, Lua};

/// VER-M1 (open, `[known]` in timing.list): a loop that only makes garbage must run until
/// its fuel ends, and the state must never report more than its memory limit. Under a
/// small cap the first collection is the emergency one at the cap; it frees every dead
/// closure into its slab's free slots, which count as resident at the slab's slot size,
/// more than each object was charged, so the account grows past the cap as garbage is
/// freed and the next allocation is refused although a free slot could take it.
/// Found by the `gen` target (`while ... do pcall(function(...) end) end`).
#[test]
fn garbage_loops_stay_within_a_small_cap() {
    let mut problems = Vec::new();
    for cap in [64usize << 10, 128 << 10, 256 << 10] {
        for src in [
            "while 1 do local f = function() end end",
            "while true do pcall(function(...) end) end",
            "while 1 do local t = {} end",
        ] {
            let mut lua = Lua::new(Limits::default().fuel(3_000_000).memory(cap).hash_seed(1), Libs::ALL);
            let r = lua.exec(src, "=t");
            let used = lua.memory_used();
            if !matches!(r, Err(Error::Limit(LimitKind::Fuel))) {
                problems.push(format!("cap {cap}: {src}: {r:?} (expected the fuel limit)"));
            }
            if used > cap {
                problems.push(format!("cap {cap}: {src}: memory_used {used} > cap"));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
