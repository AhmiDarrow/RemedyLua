//! Typed userdata: Rust values scripts use through fields and methods.
//!
//! A type that implements [`UserData`] (by hand, or with `#[derive(UserData)]` and
//! `#[lua_methods]` under the `derive` feature) becomes a userdata with
//! [`Lua::create_typed_userdata`]. Its metatable, made once per state and type, has
//! `__index` (readable fields, then methods), `__newindex` (writable fields; any other key
//! is an error) and `__name` (the type's name, which C Lua style errors use:
//! `bad argument #1 to 'f' (Point expected, got number)`).
//!
//! Everything it makes (the metatable, its functions, the userdata) is made through the
//! ordinary [`Lua::create_table`], [`Lua::create_function`] and [`Lua::create_userdata`],
//! so it counts against the state's memory limit like anything else.

use std::any::{Any, TypeId};
use std::collections::HashMap;

use crate::{Error, FromLua, IntoLua, Lua, Root, TableRef, Value};

/// A method of a [`UserData`] type: called with the userdata as its first argument (the
/// `self` of `obj:m(...)`) and the script's arguments after it.
pub type UserDataMethod = fn(&mut Lua, &[Value]) -> Result<Vec<Value>, Error>;

/// A Rust type scripts can hold as a userdata with fields and methods.
///
/// `#[derive(UserData)]` (feature `derive`) writes this; by hand it is three functions:
///
/// ```
/// use remedy_lua::{Error, IntoLua, Lua, Limits, Libs, UserData, UserDataMethod, Value};
///
/// struct Counter(i64);
///
/// impl UserData for Counter {
///     const NAME: &'static str = "Counter";
///     fn get_field(lua: &mut Lua, this: Value, key: &str) -> Option<Result<Value, Error>> {
///         let n = lua.userdata::<Counter>(this)?.0;
///         (key == "n").then(|| n.into_lua(lua))
///     }
///     fn methods() -> &'static [(&'static str, UserDataMethod)] {
///         &[("bump", |lua, args| {
///             let this = args.first().copied().unwrap_or(Value::Nil);
///             let c = lua.userdata_mut::<Counter>(this).ok_or_else(|| Error::runtime("not a Counter"))?;
///             c.0 += 1;
///             Ok(vec![])
///         })]
///     }
/// }
///
/// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
/// let c = lua.create_typed_userdata(Counter(1))?;
/// lua.set_global("c", c)?;
/// let r = lua.exec("c:bump(); c:bump(); return c.n", "=t")?;
/// assert!(matches!(r.as_slice(), [Value::Int(3)]));
/// assert!(lua.exec("c.n = 5", "=t").is_err(), "no writable field: an error, not a no-op");
/// # Ok::<(), remedy_lua::Error>(())
/// ```
pub trait UserData: Any + Send + Sized {
    /// The type's name in scripts: the metatable's `__name`, and what errors call it.
    const NAME: &'static str;

    /// Reads field `key` of `this` (a userdata holding `Self`): `None` when there is no
    /// readable field of that name (methods are looked up next; nothing found is `nil`).
    fn get_field(lua: &mut Lua, this: Value, key: &str) -> Option<Result<Value, Error>> {
        let _ = (lua, this, key);
        None
    }

    /// Writes field `key` of `this`. By default, and for any key that is not a writable
    /// field, an error ([`no_such_field`]), never a silent no-op.
    fn set_field(lua: &mut Lua, this: Value, key: &str, value: Value) -> Result<(), Error> {
        let _ = (lua, this, value);
        Err(no_such_field::<Self>(key))
    }

    /// The methods, by name.
    fn methods() -> &'static [(&'static str, UserDataMethod)] {
        &[]
    }
}

/// The error for assigning a field `T` does not have.
pub fn no_such_field<T: UserData>(key: &str) -> Error {
    Error::runtime(format!("{} has no field '{key}'", T::NAME))
}

/// The error for assigning a field of `T` that scripts may only read.
pub fn read_only_field<T: UserData>(key: &str) -> Error {
    Error::runtime(format!("field '{key}' of {} is read-only", T::NAME))
}

/// The metatables made for [`UserData`] types in one state, kept alive by their roots.
#[derive(Default)]
struct TypedMetas(HashMap<TypeId, Root>);

/// Keys longer than this are no field or method name (and are not copied out to look).
const MAX_KEY: usize = 255;

impl Lua {
    /// A userdata holding `data`, with the metatable of its [`UserData`] type: scripts read
    /// and write its fields and call its methods. Memory is counted as for
    /// [`Lua::create_userdata`].
    ///
    /// ```
    /// # use remedy_lua::{Lua, Limits, Libs, UserData, Value};
    /// struct Tag;
    /// impl UserData for Tag {
    ///     const NAME: &'static str = "Tag";
    /// }
    /// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    /// let t = lua.create_typed_userdata(Tag)?;
    /// assert!(lua.userdata::<Tag>(t).is_some());
    /// # Ok::<(), remedy_lua::Error>(())
    /// ```
    pub fn create_typed_userdata<T: UserData>(&mut self, data: T) -> Result<Value, Error> {
        let meta = self.userdata_metatable::<T>()?;
        self.create_userdata(data, Some(meta))
    }

    /// The metatable [`Lua::create_typed_userdata`] gives `T`'s userdata, made the first
    /// time it is asked for in this state. A host may add metamethods to it (`__tostring`,
    /// `__eq`); `__index`, `__newindex` and `__name` are the type's.
    ///
    /// ```
    /// # use remedy_lua::{Lua, Limits, Libs, UserData};
    /// struct Tag;
    /// impl UserData for Tag {
    ///     const NAME: &'static str = "Tag";
    /// }
    /// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    /// let a = lua.userdata_metatable::<Tag>()?;
    /// assert_eq!(a, lua.userdata_metatable::<Tag>()?, "one per state and type");
    /// # Ok::<(), remedy_lua::Error>(())
    /// ```
    pub fn userdata_metatable<T: UserData>(&mut self) -> Result<TableRef, Error> {
        let id = TypeId::of::<T>();
        if let Some(Value::Table(t)) =
            self.app_data::<TypedMetas>().and_then(|m| m.0.get(&id)).map(Root::value)
        {
            return Ok(t);
        }
        // Each object is rooted as soon as it is made: making the next may collect.
        let methods = self.create_table()?;
        let methods_root = self.root(Value::Table(methods));
        for &(name, f) in T::methods() {
            let func = self.create_function(name, f)?;
            let func = self.root(func);
            let k = self.create_string(name)?;
            self.table_set(methods, k, func.value())?;
        }
        let meta = self.create_table()?;
        let meta_root = self.root(Value::Table(meta));
        let index = self.create_function("__index", move |lua, args| index::<T>(lua, args, &methods_root))?;
        let index = self.root(index);
        let k = self.create_string("__index")?;
        self.table_set(meta, k, index.value())?;
        let newindex = self.create_function("__newindex", newindex::<T>)?;
        let newindex = self.root(newindex);
        let k = self.create_string("__newindex")?;
        self.table_set(meta, k, newindex.value())?;
        let name = self.create_string(T::NAME)?;
        let name = self.root(name);
        let k = self.create_string("__name")?;
        self.table_set(meta, k, name.value())?;
        if self.app_data::<TypedMetas>().is_none() {
            self.set_app_data(TypedMetas::default());
        }
        if let Some(m) = self.app_data_mut::<TypedMetas>() {
            m.0.insert(id, meta_root);
        }
        Ok(meta)
    }
}

/// The key as a field name, when it is a short UTF-8 string.
fn key_name(lua: &Lua, key: Value) -> Option<String> {
    let b = lua.str_bytes(key)?;
    if b.len() > MAX_KEY {
        return None;
    }
    std::str::from_utf8(b).ok().map(str::to_owned)
}

fn index<T: UserData>(lua: &mut Lua, args: &[Value], methods: &Root) -> Result<Vec<Value>, Error> {
    let this = check_self::<T>(lua, args)?;
    let key = args.get(1).copied().unwrap_or(Value::Nil);
    let Some(name) = key_name(lua, key) else { return Ok(vec![Value::Nil]) };
    if let Some(v) = T::get_field(lua, this, &name) {
        return Ok(vec![v?]);
    }
    let Value::Table(m) = methods.value() else { return Ok(vec![Value::Nil]) };
    Ok(vec![lua.table_get(m, key)])
}

fn newindex<T: UserData>(lua: &mut Lua, args: &[Value]) -> Result<Vec<Value>, Error> {
    let this = check_self::<T>(lua, args)?;
    let key = args.get(1).copied().unwrap_or(Value::Nil);
    let value = args.get(2).copied().unwrap_or(Value::Nil);
    let Some(name) = key_name(lua, key) else {
        let what = match key {
            Value::Str(_) => "this key".to_owned(),
            other => format!("a {} key", lua.arg_type_name(other)),
        };
        return Err(Error::runtime(format!("{} has no field for {what}", T::NAME)));
    };
    T::set_field(lua, this, &name, value)?;
    Ok(Vec::new())
}

/// The first argument, which must be a userdata holding a `T`: C Lua's `luaL_checkudata`
/// error otherwise (`calling 'm' on bad self` for a method call).
pub fn check_self<T: UserData>(lua: &Lua, args: &[Value]) -> Result<Value, Error> {
    match args.first() {
        Some(&v) if lua.userdata::<T>(v).is_some() => Ok(v),
        Some(&v) => Err(Error::BadArgument {
            position: 1,
            message: format!("{} expected, got {}", T::NAME, lua.arg_type_name(v)),
        }),
        None => {
            Err(Error::BadArgument { position: 1, message: format!("{} expected, got no value", T::NAME) })
        }
    }
}

fn gone<T: UserData>() -> Error {
    Error::runtime(format!("{} userdata is not available", T::NAME))
}

/// Shifts an argument error's position by one: a method's arguments come after `self`.
fn after_self(e: Error) -> Error {
    match e {
        Error::BadArgument { position, message } => Error::BadArgument { position: position + 1, message },
        other => other,
    }
}

/// Support for the code `#[derive(UserData)]` and `#[lua_methods]` write. Not a stable API.
#[doc(hidden)]
pub mod private {
    use super::*;
    use crate::{FromLuaMulti, HostResult};
    use std::marker::PhantomData;

    pub use super::check_self;

    /// The methods of a type with a `#[lua_methods]` block.
    pub trait LuaMethods {
        /// They.
        const METHODS: &'static [(&'static str, UserDataMethod)];
    }

    /// Finds a type's `#[lua_methods]`, or none (autoref specialization: the derive does
    /// not know whether the block exists).
    pub struct Probe<T>(pub PhantomData<T>);

    /// Taken when `T` has a `#[lua_methods]` block.
    pub trait HasMethods {
        /// Its methods.
        fn lua_methods(&self) -> &'static [(&'static str, UserDataMethod)];
    }

    impl<T: LuaMethods> HasMethods for &Probe<T> {
        fn lua_methods(&self) -> &'static [(&'static str, UserDataMethod)] {
            T::METHODS
        }
    }

    /// Taken otherwise.
    pub trait NoMethods {
        /// No methods.
        fn lua_methods(&self) -> &'static [(&'static str, UserDataMethod)];
    }

    impl<T> NoMethods for Probe<T> {
        fn lua_methods(&self) -> &'static [(&'static str, UserDataMethod)] {
            &[]
        }
    }

    /// A field's value, copied out.
    pub fn get_with<T: UserData, V: IntoLua>(
        lua: &mut Lua,
        this: Value,
        f: impl FnOnce(&T) -> V,
    ) -> Result<Value, Error> {
        let v = f(lua.userdata::<T>(this).ok_or_else(gone::<T>)?);
        v.into_lua(lua)
    }

    /// Sets a field from a script value: a value that does not convert is the
    /// `__newindex` call's `bad argument #3`, naming the field.
    pub fn set_with<T: UserData, V: FromLua>(
        lua: &mut Lua,
        this: Value,
        field: &str,
        value: Value,
        f: impl FnOnce(&mut T, V),
    ) -> Result<(), Error> {
        let v = V::from_lua(value, lua).map_err(|e| match e {
            Error::BadArgument { message, .. } => {
                Error::BadArgument { position: 3, message: format!("{message} for field '{field}'") }
            }
            other => other,
        })?;
        f(lua.userdata_mut::<T>(this).ok_or_else(gone::<T>)?, v);
        Ok(())
    }

    /// A method's arguments after `self`.
    pub fn method_args<A: FromLuaMulti>(lua: &mut Lua, args: &[Value]) -> Result<A, Error> {
        A::from_lua_multi(args.get(1..).unwrap_or_default(), lua).map_err(after_self)
    }

    /// Calls `f` on `this`'s data.
    pub fn with_ref<T: UserData, R>(lua: &Lua, this: Value, f: impl FnOnce(&T) -> R) -> Result<R, Error> {
        Ok(f(lua.userdata::<T>(this).ok_or_else(gone::<T>)?))
    }

    /// Calls `f` on `this`'s data, mutably.
    pub fn with_mut<T: UserData, R>(
        lua: &mut Lua,
        this: Value,
        f: impl FnOnce(&mut T) -> R,
    ) -> Result<R, Error> {
        Ok(f(lua.userdata_mut::<T>(this).ok_or_else(gone::<T>)?))
    }

    /// A method's results.
    pub fn results<R: HostResult>(lua: &mut Lua, r: R) -> Result<Vec<Value>, Error> {
        r.into_results(lua)
    }
}
