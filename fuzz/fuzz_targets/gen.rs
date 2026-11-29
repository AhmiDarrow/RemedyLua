//! Structured: `arbitrary` builds a program (Lua 5.4 or the `.rlua` dialect: annotations,
//! `type`, `+=`, `continue`, interpolation) that is valid syntax by construction. It is
//! type-checked, then run with the fast loop on and off under tight limits: the run
//! invariants of `run`, and both runs must agree exactly (results, output, fuel, memory).
#![no_main]
use libfuzzer_sys::fuzz_target;
use remedy_lua_fuzz::program::Program;

fuzz_target!(|p: Program| {
    remedy_lua_fuzz::gen_case(&p);
});
