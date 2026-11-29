//! `#[derive(UserData)]` and `#[lua_methods]` (feature `derive`): fields, methods, the
//! errors a script gets for wrong types, unknown or read-only fields, and that what they
//! make is counted against the state's limits.

use remedy_lua::{Error, Libs, LimitKind, Limits, Lua, UserData, Value, Variadic, lua_methods};

#[derive(UserData, Clone, Debug, PartialEq)]
#[lua(name = "Point")]
struct Pt {
    #[lua(get, set)]
    x: f64,
    #[lua(get, set, rename = "y")]
    why: f64,
    #[lua(get)]
    label: String,
    #[lua(set)]
    secret_in: i64,
    #[lua(skip)]
    hidden: Vec<u8>,
    plain: u32,
}

#[lua_methods]
impl Pt {
    fn len(&self) -> f64 {
        (self.x * self.x + self.why * self.why).sqrt()
    }

    fn shift(&mut self, dx: f64, dy: Option<f64>) {
        self.x += dx;
        self.why += dy.unwrap_or(0.0);
    }

    #[lua(rename = "relabel")]
    fn set_label(&mut self, s: String) -> Result<String, Error> {
        if s.is_empty() {
            return Err(Error::runtime("empty label"));
        }
        Ok(std::mem::replace(&mut self.label, s))
    }

    fn sum(&self, xs: Variadic<i64>) -> (i64, usize) {
        (xs.iter().sum(), xs.len())
    }

    fn secret(&self) -> i64 {
        self.secret_in
    }

    fn twin(&self) -> Pt {
        self.clone()
    }

    #[lua(skip)]
    fn not_exposed(&self) -> u32 {
        self.plain + self.hidden.len() as u32
    }

    /// No receiver: left alone.
    fn new(x: f64, y: f64) -> Pt {
        Pt { x, why: y, label: "p".into(), secret_in: 0, hidden: vec![], plain: 0 }
    }
}

/// A type with no methods block and no fields.
#[derive(UserData)]
struct Opaque;

/// An enum with methods.
#[derive(UserData)]
enum Light {
    On,
    Off,
}

#[lua_methods]
impl Light {
    fn toggle(&mut self) -> bool {
        *self = match self {
            Light::On => Light::Off,
            Light::Off => Light::On,
        };
        matches!(self, Light::On)
    }
}

fn state() -> Lua {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let p = lua.create_typed_userdata(Pt::new(3.0, 4.0)).unwrap();
    lua.set_global("p", p).unwrap();
    lua
}

fn run(lua: &mut Lua, src: &str) -> Result<Vec<Value>, Error> {
    lua.exec(src, "=t")
}

fn err(lua: &mut Lua, src: &str) -> String {
    run(lua, src).unwrap_err().to_string()
}

#[test]
fn fields_read_and_write() {
    let mut lua = state();
    let r = run(&mut lua, "return p.x, p.y, p.label").unwrap();
    assert!(matches!(r[0], Value::Num(x) if x == 3.0));
    assert!(matches!(r[1], Value::Num(y) if y == 4.0));
    assert_eq!(lua.to_string_lossy(r[2]).as_deref(), Some("p"));
    run(&mut lua, "p.x = 6; p.y = '8'; p.secret_in = 42").unwrap();
    let p = lua.get_global("p").unwrap();
    let pt = lua.userdata::<Pt>(p).unwrap();
    assert_eq!((pt.x, pt.why, pt.secret_in), (6.0, 8.0, 42), "a numeric string converts as luaL_checknumber");
    // Hidden, skipped and write-only fields read as nil, as unknown keys do.
    let r = run(&mut lua, "return p.hidden, p.plain, p.secret_in, p.nope, p[1], p[string.rep('x', 1000)]")
        .unwrap();
    assert!(r.iter().all(|v| v.is_nil()), "{r:?}");
}

#[test]
fn methods_dispatch() {
    let mut lua = state();
    let r = run(&mut lua, "return p:len()").unwrap();
    assert!(matches!(r[0], Value::Num(v) if v == 5.0));
    run(&mut lua, "p:shift(1); p:shift(1, 2)").unwrap();
    let r = run(&mut lua, "return p.x, p.y").unwrap();
    assert!(matches!(r.as_slice(), [Value::Num(x), Value::Num(y)] if *x == 5.0 && *y == 6.0));
    let r = run(&mut lua, "local old = p:relabel('q'); return old, p.label").unwrap();
    assert_eq!(lua.to_string_lossy(r[0]).as_deref(), Some("p"));
    assert_eq!(lua.to_string_lossy(r[1]).as_deref(), Some("q"));
    let r = run(&mut lua, "return p:sum(1, 2, 3)").unwrap();
    assert!(matches!(r.as_slice(), [Value::Int(6), Value::Int(3)]));
    let r = run(&mut lua, "p.secret_in = 9; return p:secret()").unwrap();
    assert!(matches!(r.as_slice(), [Value::Int(9)]));
    // A method returning a derived type makes a new userdata of it.
    let r =
        run(&mut lua, "local t = p:twin(); t.x = 100; return t.x, p.x, getmetatable(t) == getmetatable(p)")
            .unwrap();
    assert!(
        matches!(r.as_slice(), [Value::Num(a), Value::Num(b), Value::Bool(true)] if *a == 100.0 && *b == 5.0)
    );
    // Skipped methods and receiver-less functions are not methods; neither are names of fields.
    let r = run(&mut lua, "return p.not_exposed, p.new, p.set_label").unwrap();
    assert!(r.iter().all(|v| v.is_nil()), "{r:?}");
    assert!(
        err(&mut lua, "return p:not_exposed()").contains("attempt to call"),
        "a missing method is a call of nil"
    );
    assert_eq!(Pt::new(0.0, 0.0).not_exposed(), 0, "still an ordinary Rust method");
}

#[test]
fn method_errors_are_c_lua_style() {
    let mut lua = state();
    let e = err(&mut lua, "p:shift('a')");
    assert!(e.contains("bad argument #1 to 'shift' (number expected, got string)"), "{e}");
    let e = err(&mut lua, "p:shift()");
    assert!(e.contains("bad argument #1 to 'shift' (number expected, got no value)"), "{e}");
    let e = err(&mut lua, "p:shift(1, {})");
    assert!(e.contains("bad argument #2 to 'shift' (number expected, got table)"), "{e}");
    let e = err(&mut lua, "p.shift(5, 1)");
    assert!(e.contains("bad argument #1 to 'shift' (Point expected, got number)"), "{e}");
    let e = err(&mut lua, "p.shift(nil, 1)");
    assert!(e.contains("(Point expected, got nil)"), "{e}");
    let e = err(&mut lua, "local o = ...; p.len(o)");
    assert!(e.contains("Point expected, got no value") || e.contains("Point expected, got nil"), "{e}");
    let e = err(&mut lua, "p:relabel('')");
    assert!(e.contains("empty label"), "{e}");
    let ok = run(&mut lua, "return pcall(p.relabel, p, '')").unwrap();
    assert!(matches!(ok[0], Value::Bool(false)), "a method's error is catchable");
    // Another type's userdata is not a Point either.
    let o = lua.create_typed_userdata(Opaque).unwrap();
    lua.set_global("o", o).unwrap();
    let e = err(&mut lua, "p.len(o)");
    assert!(e.contains("(Point expected, got Opaque)"), "{e}");
    let e = err(&mut lua, "getmetatable(p).__index(o, 'x')");
    assert!(e.contains("Point expected, got Opaque"), "{e}");
}

#[test]
fn field_errors() {
    let mut lua = state();
    let e = err(&mut lua, "p.x = 'abc'");
    assert!(e.contains("bad argument #3 to 'newindex' (number expected, got string for field 'x')"), "{e}");
    assert!(e.contains("number expected, got string for field 'x'"), "{e}");
    let e = err(&mut lua, "p.label = 'new'");
    assert!(e.contains("field 'label' of Point is read-only"), "{e}");
    for key in ["nope", "hidden", "plain", "len", "why"] {
        let e = err(&mut lua, &format!("p.{key} = 1"));
        assert!(e.contains(&format!("Point has no field '{key}'")), "{key}: {e}");
    }
    let e = err(&mut lua, "p[1] = 1");
    assert!(e.contains("Point has no field for a number key"), "{e}");
    let e = err(&mut lua, "p[string.rep('k', 300)] = 1");
    assert!(e.contains("Point has no field for this key"), "{e}");
    let e = err(&mut lua, "p.secret_in = 2^63");
    assert!(e.contains("number has no integer representation for field 'secret_in'"), "{e}");
    // Nothing changed.
    let p = lua.get_global("p").unwrap();
    assert_eq!(lua.userdata::<Pt>(p).unwrap(), &Pt::new(3.0, 4.0));
    // Opaque has no fields at all.
    let o = lua.create_typed_userdata(Opaque).unwrap();
    lua.set_global("o", o).unwrap();
    assert!(err(&mut lua, "o.a = 1").contains("Opaque has no field 'a'"));
    assert!(run(&mut lua, "return o.a").unwrap()[0].is_nil());
}

#[test]
fn enums_and_into_lua() {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let l = lua.create_typed_userdata(Light::Off).unwrap();
    lua.set_global("l", l).unwrap();
    let r = run(&mut lua, "return l:toggle(), l:toggle()").unwrap();
    assert!(matches!(r.as_slice(), [Value::Bool(true), Value::Bool(false)]));
    // A host function returning a derived type gives the script a userdata.
    lua.register_fn("point", |x: f64, y: f64| Pt::new(x, y)).unwrap();
    let r = run(&mut lua, "local q = point(6, 8); return q:len(), tostring(q):match('^Point')").unwrap();
    assert!(matches!(r[0], Value::Num(v) if v == 10.0));
    assert_eq!(lua.to_string_lossy(r[1]).as_deref(), Some("Point"), "__name names it");
}

#[test]
fn one_metatable_per_type_and_state() {
    let mut lua = state();
    let a = lua.userdata_metatable::<Pt>().unwrap();
    let b = lua.userdata_metatable::<Pt>().unwrap();
    assert_eq!(a, b);
    assert_ne!(a, lua.userdata_metatable::<Opaque>().unwrap());
    // It survives collections (it is rooted), and so do its methods.
    lua.collect_garbage().unwrap();
    lua.collect_garbage().unwrap();
    let r = run(&mut lua, "return p:len()").unwrap();
    assert!(matches!(r[0], Value::Num(v) if v == 5.0));
    // A host may add metamethods.
    let ts = lua.create_fn("__tostring", |_p: Value| "a point").unwrap();
    let k = lua.create_string("__tostring").unwrap();
    lua.table_set(a, k, ts).unwrap();
    let r = run(&mut lua, "return tostring(p)").unwrap();
    assert_eq!(lua.to_string_lossy(r[0]).as_deref(), Some("a point"));
}

#[test]
fn reentrant_and_replaced_metamethods_stay_safe() {
    let mut lua = state();
    // A script replacing __newindex cannot reach the Rust fields; replacing __index only
    // changes what its own lookups find.
    run(&mut lua, "getmetatable(p).__newindex = function() end; p.label = 'x'").unwrap();
    let p = lua.get_global("p").unwrap();
    assert_eq!(lua.userdata::<Pt>(p).unwrap().label, "p");
    // A method called with self from inside a callback works (the borrow is not held
    // while arguments convert or results are made).
    let mut lua = state();
    let r =
        run(&mut lua, "local t = {}; for i = 1, 100 do p:shift(1); t[i] = p:len() end; return #t").unwrap();
    assert!(matches!(r[0], Value::Int(100)));
}

#[test]
fn memory_is_counted() {
    // Making typed userdata in a loop is stopped by the memory limit.
    let mut lua = Lua::new(Limits::default().memory(2 << 20), Libs::SAFE);
    lua.register_fn("point", |x: f64, y: f64| Pt::new(x, y)).unwrap();
    let e = run(&mut lua, "local t = {}; for i = 1, 1e7 do t[i] = point(i, i) end").unwrap_err();
    assert_eq!(e, Error::Limit(LimitKind::Memory));
    // The metatable itself is charged: a state too small to hold it says so.
    let mut tiny = Lua::new(Limits::default().memory(1), Libs::NONE);
    assert!(tiny.create_typed_userdata(Pt::new(0.0, 0.0)).is_err());
    // A huge string assigned to a String field costs its copy's fuel.
    #[derive(UserData)]
    struct Sink {
        #[lua(get, set)]
        s: String,
    }
    let mut lua = Lua::new(Limits::default().fuel(200_000), Libs::SAFE);
    let s = lua.create_typed_userdata(Sink { s: String::new() }).unwrap();
    lua.set_global("s", s).unwrap();
    let e =
        run(&mut lua, "local big = string.rep('x', 1 << 20); for i = 1, 1000 do s.s = big end").unwrap_err();
    assert_eq!(e, Error::Limit(LimitKind::Fuel));
}

#[test]
fn hand_written_impl_defaults() {
    struct Bare;
    impl UserData for Bare {
        const NAME: &'static str = "Bare";
    }
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    let b = lua.create_typed_userdata(Bare).unwrap();
    lua.set_global("b", b).unwrap();
    assert!(run(&mut lua, "return b.x").unwrap()[0].is_nil());
    assert!(err(&mut lua, "b.x = 1").contains("Bare has no field 'x'"));
}
