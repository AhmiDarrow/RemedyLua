//! Frame-time predictability: runs a garbage-heavy per-frame script 10,000 times in one
//! state and prints the distribution of frame times. The incremental collector pays for
//! its work in small steps, so the tail (p99, max) should stay close to the median:
//! `cargo run --release --example frametimes`.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::print_stdout,
    clippy::indexing_slicing,
    missing_docs
)]

use std::time::Instant;

use remedy_lua::{Libs, Limits, Lua};

fn main() {
    let mut lua = Lua::new(Limits::default().fuel(10_000_000).memory(64 << 20).hash_seed(1), Libs::STANDARD);
    // Each frame allocates ~200 short-lived tables and strings, and keeps a rolling window
    // of 1,000 live objects, so the collector always has work to do.
    let frame = lua
        .exec(
            "local live, n = {}, 0
             return function()
               for i = 1, 200 do
                 n = n + 1
                 live[n % 1000] = { id = n, name = 'obj' .. n, pos = { x = i, y = -i } }
               end
               local s = 0
               for _, o in pairs(live) do s = s + o.pos.x end
               return s
             end",
            "=frame",
        )
        .unwrap()[0];

    for _ in 0..500 {
        lua.call(frame, &[]).unwrap(); // warm up
    }
    let mut times: Vec<f64> = (0..10_000)
        .map(|_| {
            let t = Instant::now();
            lua.call(frame, &[]).unwrap();
            t.elapsed().as_secs_f64() * 1e6
        })
        .collect();
    times.sort_by(f64::total_cmp);
    let pct = |p: f64| times[((times.len() as f64 - 1.0) * p) as usize];
    println!(
        "frames: {}  p50 {:.1} us  p90 {:.1} us  p99 {:.1} us  p99.9 {:.1} us  max {:.1} us",
        times.len(),
        pct(0.50),
        pct(0.90),
        pct(0.99),
        pct(0.999),
        times[times.len() - 1]
    );
}
