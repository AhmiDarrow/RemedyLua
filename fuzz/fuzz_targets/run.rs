//! Compile and run raw bytes under tight limits (fuel 10,000, memory 64 KiB, every library):
//! never panics, never holds more than the memory limit, wall time bounded by the fuel.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&sel, src)) = data.split_first() else { return };
    let name = if sel & 1 == 1 { "=f.rlua" } else { "=f.lua" };
    remedy_lua_fuzz::run_limited(src, name);
});
