//! Serde to and from live tables (feature `serde`): `Lua::to_table_serde` and
//! `Lua::from_table_serde`, round trips through scripts, and hostile tables (cycles,
//! nesting, size, wrong shapes) that must be errors, never hangs or crashes.

use std::collections::{BTreeMap, HashMap};

use remedy_lua::{Error, Libs, LimitKind, Limits, Lua, MAX_SERDE_DEPTH, TableRef, Value};
use serde::{Deserialize, Serialize};

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
enum Shape {
    Dot,
    Circle { r: f64 },
    Rect(u32, u32),
    Named(String),
}

#[derive(Serialize, Deserialize, Debug, PartialEq, Clone)]
struct Scene {
    name: String,
    count: u16,
    ratio: f32,
    on: bool,
    tags: Vec<String>,
    shapes: Vec<Shape>,
    extra: Option<i64>,
    nested: BTreeMap<String, Vec<i64>>,
    pair: (i64, String),
    #[serde(with = "bytes_as_seq")]
    blob: Vec<u8>,
}

mod bytes_as_seq {
    pub fn serialize<S: serde::Serializer>(b: &[u8], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_bytes(b)
    }
    pub fn deserialize<'de, D: serde::Deserializer<'de>>(d: D) -> Result<Vec<u8>, D::Error> {
        serde::Deserialize::deserialize(d)
    }
}

fn scene() -> Scene {
    Scene {
        name: "demo".into(),
        count: 3,
        ratio: 0.5,
        on: true,
        tags: vec!["a".into(), "b".into()],
        shapes: vec![Shape::Dot, Shape::Circle { r: 2.0 }, Shape::Rect(3, 4), Shape::Named("n".into())],
        extra: None,
        nested: BTreeMap::from([("k".into(), vec![1, 2]), ("empty".into(), vec![])]),
        pair: (7, "seven".into()),
        blob: vec![0, 255, 7],
    }
}

fn table(lua: &mut Lua, src: &str) -> TableRef {
    match lua.exec(src, "=t").unwrap().first() {
        Some(Value::Table(t)) => *t,
        other => panic!("{other:?}"),
    }
}

#[test]
fn round_trip_through_a_script() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let t = lua.to_table_serde(&scene()).unwrap();
    lua.set_global("s", Value::Table(t)).unwrap();
    // The shapes scripts see.
    let r = lua
        .exec(
            "return s.name, #s.tags, s.shapes[1], s.shapes[2].Circle.r, s.shapes[3].Rect[2], \
             s.extra, s.pair[2], s.blob[2], s.nested.k[2], next(s.nested.empty)",
            "=t",
        )
        .unwrap();
    let shown: Vec<String> = r.iter().map(|v| super::common::show(&lua, *v)).collect();
    assert_eq!(shown, ["demo", "2", "Dot", "2.0", "4", "nil", "seven", "255", "2", "nil"]);
    let back: Scene = lua.from_table_serde(t).unwrap();
    assert_eq!(back, scene());
    // A script edits it; integral floats read as integers and integers as floats.
    lua.exec(
        "s.count = 4.0; s.ratio = 1; s.extra = 9; s.tags[3] = 'c'; s.shapes = {'Dot', {Named = 'x'}}",
        "=t",
    )
    .unwrap();
    let back: Scene = lua.from_table_serde(t).unwrap();
    assert_eq!((back.count, back.ratio, back.extra), (4, 1.0, Some(9)));
    assert_eq!(back.tags, ["a", "b", "c"]);
    assert_eq!(back.shapes, [Shape::Dot, Shape::Named("x".into())]);
}

#[test]
fn maps_and_sequences() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let m: HashMap<i64, String> = read(&mut lua, "return {[10] = 'a', [20] = 'b'}").unwrap();
    assert_eq!(m, HashMap::from([(10, "a".into()), (20, "b".into())]));
    let v: Vec<i64> = read(&mut lua, "return {}").unwrap();
    assert!(v.is_empty(), "an empty table is an empty sequence");
    let m: BTreeMap<String, i64> = read(&mut lua, "return {}").unwrap();
    assert!(m.is_empty(), "and an empty map");
    let e = read::<Vec<i64>>(&mut lua, "return {1, 2, [4] = 4}").unwrap_err();
    assert!(e.to_string().contains("sequence"), "{e}");
    // A sequence of `None` makes holes; not a table at all is an error.
    let t = lua.to_table_serde(&vec![Some(1), None, Some(3)]).unwrap();
    assert_eq!(lua.table_pairs(t).len(), 2);
    assert!(matches!(lua.to_table_serde(&5), Err(Error::Host(m)) if m.contains("a number, not a table")));
    assert!(lua.to_table_serde(&"s").is_err());
    assert!(lua.to_table_serde(&()).is_err());
}

#[test]
fn wrong_shapes_are_runtime_errors() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let cases = [
        ("return {name = 1}", "invalid type"),
        ("return {name = 'x', count = -1}", "invalid value"),
        ("return {name = 'x', count = 1.5}", "invalid type"),
        ("return {name = 'x'}", "missing field"),
    ];
    for (src, want) in cases {
        let t = table(&mut lua, src);
        let e = lua.from_table_serde::<Scene>(t).unwrap_err();
        assert!(matches!(&e, Error::Runtime { message, .. } if message.contains(want)), "{src}: {e:?}");
    }
    let t = table(&mut lua, "return {Circle = {r = 1}, Dot = true}");
    assert!(lua.from_table_serde::<Shape>(t).is_err(), "a variant table has one key");
    let t = table(&mut lua, "return {f = function() end}");
    let e = lua.from_table_serde::<BTreeMap<String, i64>>(t).unwrap_err();
    assert!(e.to_string().contains("a function cannot be deserialized"), "{e}");
}

#[test]
fn cycles_are_errors_not_loops() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    for src in [
        "local t = {} t.me = t return t",
        "local a, b = {}, {} a.b = b b.a = a return a",
        "local t = {} t[t] = 1 return t",
        "local t = {1, 2} t[3] = {{{t}}} return t",
    ] {
        let t = table(&mut lua, src);
        let e = lua.from_table_serde::<serde_json::Value>(t).unwrap_err();
        assert!(e.to_string().contains("cycle"), "{src}: {e}");
    }
    // The same table twice, not inside itself, is fine.
    let t = table(&mut lua, "local s = {1} return {s, s, {s}}");
    let v: serde_json::Value = lua.from_table_serde(t).unwrap();
    assert_eq!(v, serde_json::json!([[1], [1], [[1]]]));
}

#[test]
fn nesting_is_bounded_both_ways() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let deep =
        |n: usize| format!("local t = {{}} local c = t for i = 1, {n} do c[1] = {{}} c = c[1] end return t");
    let t = table(&mut lua, &deep(MAX_SERDE_DEPTH - 1));
    assert!(lua.from_table_serde::<serde_json::Value>(t).is_ok(), "the limit itself is accepted");
    for n in [MAX_SERDE_DEPTH, 10_000] {
        let t = table(&mut lua, &deep(n));
        let e = lua.from_table_serde::<serde_json::Value>(t).unwrap_err();
        assert!(e.to_string().contains("nested too deeply"), "{n}: {e}");
    }
    // A deeply nested Rust value is an error too, not a stack overflow.
    let mut v = serde_json::json!(1);
    for _ in 0..MAX_SERDE_DEPTH + 1 {
        v = serde_json::json!([v]);
    }
    let e = lua.to_table_serde(&v).unwrap_err();
    assert!(e.to_string().contains("nested too deeply"), "{e}");
    let mut v = serde_json::json!(1);
    for _ in 0..MAX_SERDE_DEPTH {
        v = serde_json::json!([v]);
    }
    lua.to_table_serde(&v).unwrap();
}

#[test]
fn sizes_are_charged() {
    // Making the table counts against the memory limit.
    let mut lua = Lua::new(Limits::default().memory(1 << 20), Libs::SAFE);
    let big = vec!["x".repeat(4096); 1024];
    assert_eq!(lua.to_table_serde(&big).unwrap_err(), Error::Limit(LimitKind::Memory));
    let small = vec!["x".repeat(16); 16];
    lua.to_table_serde(&small).unwrap();

    // Reading one inside a host function costs the fuel of the copy: a script cannot make
    // the host copy more than its fuel pays for.
    let mut lua = Lua::new(Limits::default().fuel(1_000_000), Libs::SAFE);
    lua.register_typed("take", |lua, t: TableRef| lua.from_table_serde::<Vec<String>>(t).map(|v| v.len()))
        .unwrap();
    let e = lua
        .exec(
            "local t = {} for i = 1, 4 do t[i] = string.rep('x', 1 << 20) end for i = 1, 1000 do take(t) end",
            "=t",
        )
        .unwrap_err();
    assert_eq!(e, Error::Limit(LimitKind::Fuel));
    // And past the value/byte bounds it is an error at once.
    let mut lua = Lua::new(Limits::default().memory(64 << 20), Libs::SAFE);
    let t = table(&mut lua, "local t = {} for i = 1, 3 do t[i] = string.rep('x', 4 << 20) end return t");
    let e = lua.from_table_serde::<Vec<String>>(t).unwrap_err();
    assert!(e.to_string().contains("too much data"), "{e}");
    let t = table(&mut lua, "local t = {} for i = 1, 250000 do t[i] = i end return t");
    let e = lua.from_table_serde::<Vec<i64>>(t).unwrap_err();
    assert!(e.to_string().contains("too much data"), "{e}");
}

#[test]
fn metatables_are_ignored() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let t = table(
        &mut lua,
        "return setmetatable({a = 1}, {__index = function() error('ran') end, __pairs = error})",
    );
    let m: BTreeMap<String, i64> = lua.from_table_serde(t).unwrap();
    assert_eq!(m, BTreeMap::from([("a".into(), 1)]));
}

fn read<T: serde::de::DeserializeOwned>(lua: &mut Lua, src: &str) -> Result<T, Error> {
    let t = table(lua, src);
    lua.from_table_serde(t)
}
