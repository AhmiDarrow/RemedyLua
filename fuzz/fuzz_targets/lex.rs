//! The lexer alone, both dialects: never panics.
#![no_main]
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    let Some((&sel, src)) = data.split_first() else { return };
    let name = if sel & 1 == 1 { "f.rlua" } else { "f.lua" };
    let _ = remedy_lua::__front::lex(src, name);
});
