//! Regressions from the official PUC-Rio Lua 5.4.7 test suite (`docs/compat/puc-test-suite.md`,
//! run by `tools/puc-suite.sh`): each program here failed there, and each is checked
//! against C Lua 5.4.7 (results and error messages).
use crate::common::{oracle, remedy};

fn same(program: &str) {
    let ours = remedy(program, 10_000_000);
    let theirs = oracle(program, 10_000_000);
    assert_eq!(ours, theirs, "differs from C Lua 5.4.7 for:\n{program}");
}

/// attrib.lua:443. A compile-time constant `_ENV` is loaded and indexed when the code runs
/// (an error there unless it is a string), not refused when it compiles.
#[test]
fn const_env_is_indexed_at_run_time() {
    for p in [
        r#"local function foo () local _ENV <const> = 11; X = "hi" end
           local st, msg = pcall(foo); return st, msg"#,
        "local _ENV <const> = 11; return X",
        "local _ENV <const> = nil; local a; a, Y = 1, 2",
        "local _ENV <const> = 1.5; function F() end",
        "local _ENV <const> = 3; X.y = 1",
        "local _ENV <const> = 2; local f = function() return Z end; return f()",
        r#"local _ENV <const> = "abc"; return type(len), len"#,
        r#"local _ENV <const> = "abc"; return pcall(function() local a, b = 1; b, Q = 2, 3 end)"#,
    ] {
        same(p);
    }
}

/// pm.lua:413. `gsub` gives back the subject itself (the same object, as `%p` shows) when it
/// replaced nothing: no match, or every function or table result nil or false.
#[test]
fn gsub_without_change_returns_the_subject() {
    same(
        r#"local s = string.rep("a", 100)
           local function same(r) return string.format("%p", s) == string.format("%p", r) end
           local r1, n1 = string.gsub(s, "b", "c")
           local r2, n2 = string.gsub(s, ".", {x = "y"})
           local r3, n3 = string.gsub(s, ".", function () return nil end)
           local r4, n4 = string.gsub(s, ".", {a = false})
           local r5, n5 = string.gsub(s, "a", "a")
           local r6, n6 = string.gsub(s, ".", function () return "a" end)
           local r7, n7 = string.gsub(s, ".", {a = 1})
           return same(r1), n1, same(r2), n2, same(r3), n3, same(r4), n4,
                  same(r5), n5, same(r6), n6, same(r7), n7, r7 == string.rep("1", 100)"#,
    );
}

/// errors.lua:59. Only a local, upvalue or constant named `_ENV` makes a name "global" (C Lua
/// 5.4.7's `isEnv` over `basicgetobjname`): a field `_ENV` (`a._ENV.x`) is "field".
#[test]
fn env_field_is_not_global() {
    for p in [
        "a = {_ENV = {}}; print(a._ENV.x + 1)",
        "local a = {_ENV = {}}; return a._ENV.x.y",
        "local a = {_ENV = {}}; local b = a._ENV; return b.x + 1",
        "return _G._ENV.q.w",
        r#"return ("_ENV").x.y"#,
        "return _ENV.x + 1",
        "local _ENV = {}; return x + 1",
        "local e = _ENV; return e.zz + 1",
        "return _ENV._ENV.q + 1",
    ] {
        same(p);
    }
}

/// gc.lua:194 (VER-G1). `collectgarbage("count")` counts the live objects, as C's
/// `totalbytes`: a cycle that freed garbage lowers it. It reported `memory_used`, which
/// counts the slabs' free slots too, so a cycle of steps that freed 200 tables left it where
/// it was (only a full collection, which also cuts the free slots, lowered it).
#[test]
fn count_drops_when_steps_collect_garbage() {
    same(
        r#"collectgarbage()
           local a = {}
           for i = 1, 100 do a[i] = {{}}; local b = {} end
           local x = collectgarbage("count")
           collectgarbage("stop")
           repeat until collectgarbage("step", 10)
           collectgarbage("restart")
           return collectgarbage("count") < x"#,
    );
}

/// gc.lua:194 (VER-G2). A basic step (`collectgarbage("step", 0)`) returns true only when
/// it ends a cycle (the collector left paused, C's `gcstate == GCSpause`). It returned true
/// when a cycle only began, before anything was freed: the weak table below kept all its
/// entries after `repeat until collectgarbage("step", 0)`.
#[test]
fn basic_step_is_true_only_when_a_cycle_ends() {
    same(
        r#"collectgarbage()
           collectgarbage("stop")
           local w = setmetatable({}, {__mode = "k"})
           for i = 1, 100 do w[{}] = true end
           repeat until collectgarbage("step", 0)
           local n = 0
           for _ in pairs(w) do n = n + 1 end
           collectgarbage("restart")
           return n"#,
    );
}
