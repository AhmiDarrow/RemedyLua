//! The `.rlua` type checker (`remedy_lua::check`) and the formatter: never panic. Half the
//! inputs are raw bytes, half are generated programs (which reach the checker past the parser).
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&sel, rest)) = data.split_first() else { return };
    if sel & 1 == 1 {
        remedy_lua_fuzz::check_source(rest, true);
    } else if let Ok(p) = remedy_lua_fuzz::program::Program::from_bytes(rest) {
        remedy_lua_fuzz::check_source(p.render(true).as_bytes(), true);
    }
});
