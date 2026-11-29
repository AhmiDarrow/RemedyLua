//! What the fuzz targets check, shared so a crash file can be replayed from a test
//! (`cargo test` here, or `cargo fuzz run <target> <file>`).
//!
//! Invariants, for every input:
//! - nothing panics (a panic is how libFuzzer sees a failure);
//! - a state never holds more than its memory limit, after an error too, and stays usable
//!   (live bytes; free slab slots too with `FUZZ_STRICT_MEMORY=1`, see VER-M1);
//! - wall time is bounded by the fuel: with fuel 10,000 a run that takes far longer than
//!   10,000 instructions could (`slow_limit`) is work that went uncharged;
//! - the iterative front end agrees with the recursive reference (`parse`);
//! - the fast loop and the full path agree exactly: results, output, fuel and memory (`gen`).
#![allow(clippy::panic, clippy::unwrap_used, clippy::expect_used, missing_docs)]

pub mod program;

use remedy_lua::{Libs, Limits, Lua, Value};
use std::time::{Duration, Instant};

/// Fuel per run: about 10,000 VM instructions.
pub const FUEL: u64 = 10_000;
/// Memory per state.
pub const MEMORY: usize = 64 << 10;

/// Every library, the opt-in ones included: the widest surface.
pub fn all_libs() -> Libs {
    Libs::ALL | Libs::DEBUG_INFO | Libs::REQUIRE | Libs::ENV | Libs::IO
}

/// The longest a run of `len` source bytes may take: compiling is linear in the source and
/// the run is bounded by `FUEL`. Generous (a loaded machine, debug assertions), so a hit is a
/// real outlier: `FUZZ_SLOW_MS` (default 250) plus 20 µs per source byte.
pub fn slow_limit(len: usize) -> Duration {
    let base = std::env::var("FUZZ_SLOW_MS").ok().and_then(|s| s.parse().ok()).unwrap_or(250u64);
    Duration::from_millis(base) + Duration::from_micros(20 * len as u64)
}

/// A fresh, deterministic state under the tight limits.
pub fn state(fast: bool) -> Lua {
    let limits = Limits::default().fuel(FUEL).memory(MEMORY).hash_seed(0x00f0_22ed);
    let mut lua = Lua::new(limits, all_libs());
    lua.set_os_clocks(None, None);
    lua.set_fast_loop(fast);
    lua.add_module("m", "return {x = 1, f = function(a) return a end}");
    lua.set_env("HOME", Some(b"/fuzz"));
    lua
}

fn show(lua: &Lua, v: Value) -> String {
    match v {
        Value::Nil => "nil".to_owned(),
        Value::Bool(b) => b.to_string(),
        Value::Int(i) => i.to_string(),
        Value::Str(_) => lua.to_string_lossy(v).unwrap_or_default(),
        // Floats as bits: NaN compares equal to itself here.
        Value::Num(f) => format!("float:{:x}", f.to_bits()),
        other => other.type_name().to_owned(),
    }
}

/// One run's observable outcome.
#[derive(Debug, PartialEq, Eq)]
pub struct Outcome {
    pub result: Result<Vec<String>, String>,
    pub output: String,
    pub fuel_left: u64,
    pub memory: usize,
}

/// Runs `src` once in `lua`, checking the run invariants.
pub fn run_in(lua: &mut Lua, src: &[u8], name: &str) -> Outcome {
    let start = Instant::now();
    let r = lua.exec(src, name);
    let took = start.elapsed();
    let fuel_left = lua.fuel_left();
    let memory = lua.memory_used();
    let result = match r {
        Ok(vals) => Ok(vals.iter().map(|v| show(lua, *v)).collect()),
        Err(e) => Err(e.to_string()),
    };
    let shown = String::from_utf8_lossy(src.get(..src.len().min(4000)).unwrap_or_default()).into_owned();
    // VER-M1 (docs/known-issues.md): free slab slots can count past the cap. By default
    // the live bytes are held to it; FUZZ_STRICT_MEMORY=1 holds the whole account to it.
    let slack = lua.internal_sizes().iter().find(|(n, _)| *n == "slack_bytes").map_or(0, |&(_, b)| b);
    let checked =
        if std::env::var_os("FUZZ_STRICT_MEMORY").is_some() { memory } else { memory.saturating_sub(slack) };
    assert!(
        checked <= MEMORY,
        "memory held {memory} (slack {slack}) > limit {MEMORY} after {result:?} for:
{shown}"
    );
    let limit = slow_limit(src.len());
    assert!(
        took <= limit,
        "slow: {took:?} (limit {limit:?}) for {} source bytes and {} fuel: uncharged work? {result:?} for:
{shown}",
        src.len(),
        FUEL.saturating_sub(fuel_left)
    );
    let output = lua.take_output();
    Outcome { result, output, fuel_left, memory }
}

/// The `run` target: raw bytes under tight limits, then the state must still work.
pub fn run_limited(src: &[u8], name: &str) {
    let mut lua = state(true);
    run_in(&mut lua, src, name);
    let after = run_in(&mut lua, b"local t = {} for i = 1, 10 do t[i] = i end return #t", "=after");
    assert_eq!(after.result, Ok(vec!["10".to_owned()]), "state unusable after the input");
    assert!(lua.memory_used() <= MEMORY);
}

/// The `parse` target: the iterative front end against the recursive one.
pub fn parse_differential(src: &[u8], rlua: bool) {
    use remedy_lua::__front as f;
    let name = if rlua { "f.rlua" } else { "f.lua" };
    let new = f::parse_new(src, name);
    // The reference parser recurses: keep inputs where it cannot exhaust the native stack.
    if src.len() > 4096 {
        return;
    }
    let old = f::parse_old(src, name);
    // The reference front end stops at C Lua's ~200 syntax levels; the real one has no fixed
    // level (docs/reference.md, Budgets): as in tests/front_equiv.rs, not a disagreement.
    let level_limit =
        |e: &String| e.contains("too many syntax levels") || e.contains("expression too complex");
    if old.as_ref().err().is_some_and(level_limit) {
        return;
    }
    assert_eq!(new, old, "parsers disagree");
    if new.is_ok() {
        let old = f::compile_old(src, name);
        if old.as_ref().err().is_some_and(level_limit) {
            return;
        }
        assert_eq!(f::compile_new(src, name), old, "compilers disagree");
    }
}

/// The `check` target: the type checker and the formatter never panic, and what the
/// formatter gives back still parses.
pub fn check_source(src: &[u8], rlua: bool) {
    let name = if rlua { "f.rlua" } else { "f.lua" };
    let diags = remedy_lua::check(src, name);
    let _ = diags.len();
    if let Ok(text) = std::str::from_utf8(src)
        && let Ok(out) = remedy_lua::format(text, name)
    {
        let again = remedy_lua::__front::parse_new(out.as_bytes(), name);
        assert!(again.is_ok(), "formatted source no longer parses: {again:?}\n--- formatted:\n{out}");
    }
}

/// The `gen` target: a generated program, checked and run twice.
pub fn gen_case(p: &program::Program) {
    let src = p.render(p.rlua);
    let name = if p.rlua { "=g.rlua" } else { "=g.lua" };
    if p.rlua {
        let _ = remedy_lua::check(src.as_bytes(), "g.rlua");
    }
    let fast = run_in(&mut state(true), src.as_bytes(), name);
    let slow = run_in(&mut state(false), src.as_bytes(), name);
    assert_eq!(fast, slow, "fast loop and full path disagree for:\n{src}");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base_state_fits() {
        let o = run_in(&mut state(true), b"return 1 + 1", "=t");
        assert_eq!(o.result, Ok(vec!["2".to_owned()]));
    }

    #[test]
    fn generated_programs_parse() {
        // A few fixed byte strings through the generator: the output must be valid syntax.
        for seed in 0..200u32 {
            let bytes: Vec<u8> = (0..512u32)
                .map(|i| (i.wrapping_mul(2654435761).wrapping_add(seed * 7919) >> 13) as u8)
                .collect();
            if let Ok(p) = program::Program::from_bytes(&bytes) {
                let src = p.render(p.rlua);
                let name = if p.rlua { "g.rlua" } else { "g.lua" };
                let r = remedy_lua::__front::parse_new(src.as_bytes(), name);
                assert!(r.is_ok(), "{r:?}\n{src}");
                gen_case(&p);
            }
        }
    }
}
