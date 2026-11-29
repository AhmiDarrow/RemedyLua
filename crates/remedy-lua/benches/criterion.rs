//! Criterion benchmarks: `cargo bench -p remedy-lua --bench criterion`.
//!
//! Three groups, each answering a question a host asks before embedding:
//! - `sandbox`: what does a fresh, limited state cost (cold start), with and without a
//!   precompiled prelude?
//! - `call`: what does one Rust -> Lua -> Rust round trip cost (per-frame overhead)?
//! - `workload`: how does the interpreter compare with C Lua 5.4.7 on the same script
//!   (both in a long-lived state, C Lua with no hooks)?
//!
//! Wall-clock numbers depend on the machine; the repository's performance budget is kept
//! in instruction counts (see CONTRIBUTING.md). These are for readers, not for CI.
#![allow(clippy::unwrap_used, clippy::expect_used, missing_docs)]

use criterion::{BenchmarkId, Criterion, black_box, criterion_group, criterion_main};
use remedy_lua::{Libs, Limits, Lua, Value};

/// A host helper library of ~2,000 lines: many small functions.
fn prelude() -> String {
    let mut s = String::from("local M = {}\n");
    for i in 0..400 {
        s.push_str(&format!(
            "function M.f{i}(x, y)\n  local t = {{ name = \"helper {i}\", x = x, y = y or {i} }}\n  if t.x > t.y then return t.x - t.y end\n  return t.name .. \":\" .. tostring(t.x + t.y)\nend\n"
        ));
    }
    s.push_str("return M\n");
    s
}

fn sandbox(c: &mut Criterion) {
    let mut g = c.benchmark_group("sandbox");
    g.bench_function("new_safe", |b| {
        b.iter(|| black_box(Lua::new(Limits::default().fuel(1_000_000).memory(4 << 20), Libs::SAFE)));
    });
    g.bench_function("new_safe_and_run_hello", |b| {
        b.iter(|| {
            let mut lua = Lua::new(Limits::default().fuel(1_000_000).memory(4 << 20), Libs::SAFE);
            black_box(lua.exec("return 'hello ' .. 1 + 2", "=hello").unwrap());
        });
    });
    let src = prelude();
    g.bench_function("new_plus_prelude_from_source", |b| {
        b.iter(|| {
            let mut lua = Lua::new(Limits::default(), Libs::SAFE);
            let f = lua.load(&src, "=prelude").unwrap();
            black_box(lua.call(f.value(), &[]).unwrap());
        });
    });
    let compiled = Lua::new(Limits::default(), Libs::SAFE).compile(&src, "=prelude").unwrap();
    g.bench_function("new_plus_prelude_precompiled", |b| {
        b.iter(|| {
            let mut lua = Lua::new(Limits::default(), Libs::SAFE);
            let f = lua.load_compiled(&compiled).unwrap();
            black_box(lua.call(f.value(), &[]).unwrap());
        });
    });
    g.finish();
}

fn call(c: &mut Criterion) {
    let mut g = c.benchmark_group("call");
    let mut lua = Lua::new(Limits::unmetered(), Libs::SAFE);
    let add = lua.exec("return function(a, b) return a + b end", "=add").unwrap();
    let add = add.first().copied().unwrap();
    g.bench_function("rust_to_lua_add", |b| {
        b.iter(|| black_box(lua.call(add, &[Value::Int(1), Value::Int(2)]).unwrap()));
    });

    let mut lua = Lua::new(Limits::unmetered(), Libs::SAFE);
    lua.register_typed("host.add", |_, (a, b): (i64, i64)| Ok(a + b)).unwrap();
    let f = lua
        .exec("local add = host.add return function() local s = 0 for i = 1, 100 do s = add(s, i) end return s end", "=hostcall")
        .unwrap();
    let f = f.first().copied().unwrap();
    g.bench_function("lua_to_rust_typed_x100", |b| {
        b.iter(|| black_box(lua.call(f, &[]).unwrap()));
    });
    g.finish();
}

const WORKLOADS: &[(&str, &str)] = &[
    (
        "fib20",
        "local function fib(n) if n < 2 then return n end return fib(n-1) + fib(n-2) end return fib(20)",
    ),
    (
        "table_fill_sort_10k",
        "local t = {} for i = 1, 10000 do t[i] = (i * 7919) % 10007 end table.sort(t) return t[1]",
    ),
    (
        "string_build_concat",
        "local p = {} for i = 1, 5000 do p[#p+1] = tostring(i) .. ',' end return #table.concat(p)",
    ),
    (
        "closures_and_gc",
        "local s = 0 for i = 1, 20000 do local f = function() return i end s = s + f() end return s",
    ),
];

fn workload(c: &mut Criterion) {
    let mut g = c.benchmark_group("workload");
    for (name, src) in WORKLOADS {
        let mut lua = Lua::new(Limits::unmetered().hash_seed(0x5eed), Libs::STANDARD);
        g.bench_with_input(BenchmarkId::new("remedy-lua", name), src, |b, src| {
            b.iter(|| black_box(lua.exec(src, "=w").unwrap()));
        });
        let mut st = remedy_lua_oracle::State::new();
        g.bench_with_input(BenchmarkId::new("c-lua-5.4.7", name), src, |b, src| {
            b.iter(|| black_box(st.exec(src).unwrap()));
        });
    }
    g.finish();
}

criterion_group!(benches, sandbox, call, workload);
criterion_main!(benches);
