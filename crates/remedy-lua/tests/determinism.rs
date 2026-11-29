//! Replay: with the host's seed (`Limits::hash_seed`) and clocks (`Lua::set_os_clocks`),
//! a script's every observable is the same in fresh states, on any thread, with the fast
//! loop on or off: output bytes, results, fuel and memory. The audit of what a script can
//! see that could vary is in `docs/determinism.md`.
use remedy_lua::{Clock, Libs, Limits, Lua};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;

/// Everything a script can observe that a host could leave nondeterministic: `pairs` order
/// over string, float and table keys; `math.random` and `math.randomseed()` without
/// arguments; `os.time`, `os.clock`, `os.date`; addresses in `tostring`, `%p` and error
/// messages; `collectgarbage` counts and steps; coroutines; `os.getenv`.
const SCRIPT: &str = r#"
local out = {}
local function put(...) local t = table.pack(...) for i = 1, t.n do out[#out + 1] = tostring(t[i]) end end
local t = {}
for i = 1, 300 do t["k" .. i * 7919 % 1000] = i; t[i + 0.5] = i; t[{}] = i end
local order = {}
for k, v in pairs(t) do if type(k) ~= "table" then order[#order + 1] = tostring(k) .. "=" .. v end end
put(#order, table.concat(order, ",", 1, 60))
local n = 0
for k in pairs(t) do n = n + 1; if n == 450 then put(tostring(k)) end end
put(math.random(), math.random(1, 1000000), math.random(0))
math.randomseed()
put(math.random(1, 1 << 40), math.random())
math.randomseed(42)
put(math.random(1, 100))
put(os.time(), os.clock(), os.date("%Y-%m-%d %H:%M:%S"), os.date("!%c", 86400 * 400), os.time{year = 2030, month = 5, day = 6})
local f = function() end
local co = coroutine.create(function(a) local b = coroutine.yield(a * 2) return b + 1 end)
put(tostring({}), tostring(f), tostring(co), string.format("%p %p", t, "long string, interned or not"))
put(coroutine.resume(co, 21)); put(coroutine.resume(co, 1)); put(coroutine.status(co))
put(pcall(function() return {} + 1 end))
put(select(2, pcall(error, setmetatable({}, {__tostring = function() return "custom" end}))))
for i = 1, 2000 do local g = {i, tostring(i)} end
put(collectgarbage("count"), collectgarbage("step", 10), collectgarbage("count"))
collectgarbage()
put(collectgarbage("count"), os.getenv("HOME"), os.getenv("PATH"))
local s = string.rep("abc", 50):gsub("b", function(c) return c:upper() end)
put(#s, s:sub(1, 12), utf8.char(0x48, 0x20AC))
print(table.concat(out, "|"))
return #out, os.clock()
"#;

/// A clock that moves a fixed step each time it is read: a deterministic stand-in for the
/// system's.
fn stepping(start: Duration, step: Duration) -> Clock {
    let reads = AtomicU64::new(0);
    Arc::new(move || start + step * reads.fetch_add(1, Ordering::Relaxed) as u32)
}

#[derive(Debug, PartialEq, Eq)]
struct Run {
    output: String,
    results: Vec<String>,
    fuel_left: u64,
    memory: usize,
}

fn run(seed: u64, fast: bool) -> Run {
    let libs = Libs::ALL | Libs::ENV;
    let mut lua = Lua::new(Limits::default().fuel(50_000_000).hash_seed(seed), libs);
    lua.set_fast_loop(fast);
    lua.set_os_clocks(
        Some(stepping(Duration::from_secs(1_700_000_000), Duration::from_millis(1500))),
        Some(stepping(Duration::ZERO, Duration::from_micros(250))),
    );
    lua.set_utc_offset(3600);
    lua.set_env("HOME", Some(b"/home/replay"));
    let vals = lua.exec(SCRIPT, "=replay").expect("the script runs");
    let results = vals.iter().map(|v| lua.to_string_lossy(*v).unwrap_or_else(|| format!("{v:?}"))).collect();
    Run { output: lua.take_output(), results, fuel_left: lua.fuel_left(), memory: lua.memory_used() }
}

#[test]
fn same_seed_and_clocks_replay_exactly() {
    let first = run(0xDE7E_2A11, true);
    assert!(first.output.len() > 400, "the script printed too little: {}", first.output);
    // Fresh states, on this thread and another (whose `RandomState` keys differ), with the
    // fast loop on and off.
    let again = run(0xDE7E_2A11, true);
    let other = std::thread::spawn(|| run(0xDE7E_2A11, true)).join().expect("thread");
    let slow = run(0xDE7E_2A11, false);
    assert_eq!(first, again, "a fresh state differs");
    assert_eq!(first, other, "a state on another thread differs");
    assert_eq!(first, slow, "the full path differs from the fast loop");
    // The seed is what the replay follows: another seed changes `pairs` order and
    // `math.random`, so the comparison above is not vacuous.
    let reseeded = run(0x0123_4567, true);
    assert_ne!(first.output, reseeded.output, "the output does not depend on the seed");
}
