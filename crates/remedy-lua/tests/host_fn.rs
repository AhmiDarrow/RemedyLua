//! Host functions from bare closures (`Lua::create_fn`, `Lua::register_fn`): no `&mut Lua`,
//! no tuple, the same conversions and errors as `create_typed`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use remedy_lua::{Error, Libs, LimitKind, Limits, Lua, TableRef, Value, Variadic};

fn run(lua: &mut Lua, src: &str) -> Result<Vec<Value>, Error> {
    lua.exec(src, "=t")
}

#[test]
fn arities_and_returns() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    lua.register_fn("zero", || 7_i64).unwrap();
    lua.register_fn("unit", |_a: i64| ()).unwrap();
    lua.register_fn("pair", |a: i64, b: String| -> Result<bool, Error> { Ok(a as usize == b.len()) })
        .unwrap();
    lua.register_fn("multi", |a: i64| (a, a * 2, a * 3)).unwrap();
    lua.register_fn("opt", |a: Option<i64>| a.map_or(-1, |v| v)).unwrap();
    lua.register_fn("rest", |head: String, tail: Variadic<i64>| {
        format!("{head}{}", tail.iter().sum::<i64>())
    })
    .unwrap();
    lua.register_fn("only_rest", |all: Variadic<Value>| all.len()).unwrap();
    lua.register_fn(
        "twelve",
        |a: i64, b: i64, c: i64, d: i64, e: i64, f: i64, g: i64, h: i64, i: i64, j: i64, k: i64, l: i64| {
            a + b + c + d + e + f + g + h + i + j + k + l
        },
    )
    .unwrap();
    lua.register_fn("lib.nested", |t: TableRef| t).unwrap();
    let r = run(
        &mut lua,
        "return zero(), select('#', unit(1)), pair(3, 'abc'), pair(1, 'abc'), opt(), opt(4), \
         rest('s', 1, 2, 3), only_rest(1, nil, 3), twelve(1,2,3,4,5,6,7,8,9,10,11,12), \
         lib.nested({}) ~= nil, multi(2)",
    )
    .unwrap();
    let ints: Vec<String> = r.iter().map(|v| super::common::show(&lua, *v)).collect();
    assert_eq!(ints, ["7", "0", "true", "false", "-1", "4", "s6", "3", "78", "true", "2", "4", "6"]);
}

#[test]
fn errors_are_c_lua_style() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    lua.register_fn("pair", |a: i64, b: String| -> Result<bool, Error> { Ok(a as usize == b.len()) })
        .unwrap();
    lua.register_fn("fail", |_a: i64| -> Result<(), Error> { Err(Error::runtime("nope")) }).unwrap();
    lua.register_fn("small", |_a: u8| ()).unwrap();
    let e = run(&mut lua, "pair('x', 'y')").unwrap_err().to_string();
    assert!(e.contains("bad argument #1 to 'pair' (number expected, got string)"), "{e}");
    let e = run(&mut lua, "pair(1)").unwrap_err().to_string();
    assert!(e.contains("bad argument #2 to 'pair' (string expected, got no value)"), "{e}");
    let e = run(&mut lua, "pair(1.5, 'a')").unwrap_err().to_string();
    assert!(e.contains("number has no integer representation"), "{e}");
    let e = run(&mut lua, "small(300)").unwrap_err().to_string();
    assert!(e.contains("bad argument #1 to 'small' (value out of range for u8)"), "{e}");
    let e = run(&mut lua, "fail(1)").unwrap_err().to_string();
    assert!(e.contains("nope"), "{e}");
    let r = run(&mut lua, "return pcall(fail, 1)").unwrap();
    assert!(matches!(r[0], Value::Bool(false)));
}

#[test]
fn closures_capture_and_limits_hold() {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let mut lua = Lua::new(Limits::default().fuel(2_000_000), Libs::SAFE);
    let f = lua
        .create_fn("hit", move |s: String| {
            h.fetch_add(1, Ordering::Relaxed);
            s.len()
        })
        .unwrap();
    lua.set_global("hit", f).unwrap();
    // Copying a big string out to a `String` costs fuel: a loop of it is stopped.
    // (Uncharged, the 1000 calls would cost little and finish: the copy is what stops it.)
    let e = run(&mut lua, "local s = string.rep('x', 1 << 20) for i = 1, 1000 do hit(s) end").unwrap_err();
    assert_eq!(e, Error::Limit(LimitKind::Fuel));
    assert!(hits.load(Ordering::Relaxed) > 0);
    // A plain `fn` item works too.
    fn double(x: f64) -> f64 {
        x * 2.0
    }
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    lua.register_fn("double", double).unwrap();
    let r = run(&mut lua, "return double(21)").unwrap();
    assert!(matches!(r[0], Value::Num(v) if v == 42.0));
}
