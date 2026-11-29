//! The parser and compiler, both dialects: never panic, and the iterative front end agrees
//! with the recursive reference one (the syntax tree, the error, and the prototypes).
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&sel, src)) = data.split_first() else { return };
    remedy_lua_fuzz::parse_differential(src, sel & 1 == 1);
});
