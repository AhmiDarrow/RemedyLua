//! Serde to and from live tables (feature `serde`): [`Lua::to_table_serde`] and
//! [`Lua::from_table_serde`].
//!
//! Both go through [`Data`], so they share its shapes (see `Data`'s `Serialize`), its depth
//! bound ([`MAX_SERDE_DEPTH`]) and its charging: the table is made with
//! [`Lua::from_data`], which counts every string and table against the memory limit, and
//! what is copied out is charged as fuel inside a call, as [`FromLua`](crate::FromLua) for
//! `Data` is. Reading a table also stops at [`DataLimits::default`]'s value and byte
//! bounds, and a table that holds itself (directly or further down) is an error, not a
//! loop.
//!
//! Rust shapes become tables as serde_json makes JSON of them: a struct or map is a table
//! of its entries, a sequence or tuple a table with keys `1..=n`, `None` and `()` are `nil`
//! (left out of tables, which cannot hold `nil`), a unit enum variant is its name, and any
//! other variant is a table with its name as the one key (`{Circle = {r = 1}}`). Byte
//! strings are sequences of integers. Reading back accepts the same shapes; a float with an
//! integral value reads as an integer and an integer as a float.

use std::fmt;

use serde::de::{self, DeserializeOwned, DeserializeSeed, IntoDeserializer, Visitor};
use serde::ser::{self, Serialize};

use crate::convert::data_bytes;
use crate::serde_impl::as_sequence;
use crate::{Data, DataLimits, Error, Lua, MAX_SERDE_DEPTH, TableRef, Value};

/// A serde error, as text.
#[derive(Debug)]
struct SerdeError(String);

impl fmt::Display for SerdeError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for SerdeError {}

impl ser::Error for SerdeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        SerdeError(msg.to_string())
    }
}

impl de::Error for SerdeError {
    fn custom<T: fmt::Display>(msg: T) -> Self {
        SerdeError(msg.to_string())
    }
}

fn kind(d: &Data) -> &'static str {
    match d {
        Data::Nil => "nil",
        Data::Bool(_) => "a boolean",
        Data::Int(_) | Data::Num(_) => "a number",
        Data::Str(_) => "a string",
        Data::Table(_) => "a table",
    }
}

impl Lua {
    /// Makes a new table from a Rust value that serializes to a map, struct or sequence
    /// (anything else is an [`Error::Host`]). Nested deeper than [`MAX_SERDE_DEPTH`] is an
    /// error; the table's strings and tables count against the memory limit.
    ///
    /// ```
    /// # use remedy_lua::{Lua, Limits, Libs, Value};
    /// # use std::collections::BTreeMap;
    /// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    /// let cfg = BTreeMap::from([("name", "probe"), ("mode", "fast")]);
    /// let t = lua.to_table_serde(&cfg)?;
    /// lua.set_global("cfg", Value::Table(t))?;
    /// let r = lua.exec("return cfg.name .. ':' .. cfg.mode", "=t")?;
    /// assert_eq!(lua.to_string_lossy(r[0]).as_deref(), Some("probe:fast"));
    /// # Ok::<(), remedy_lua::Error>(())
    /// ```
    pub fn to_table_serde<T: Serialize + ?Sized>(&mut self, value: &T) -> Result<TableRef, Error> {
        let d = value.serialize(ToData(0)).map_err(|e| Error::Host(e.0))?;
        if !matches!(d, Data::Table(_)) {
            return Err(Error::Host(format!("the value serializes to {}, not a table", kind(&d))));
        }
        self.charge_copy(data_bytes(&d))?;
        match self.from_data(&d)? {
            Value::Table(t) => Ok(t),
            _ => Err(Error::Host("the value did not make a table".into())),
        }
    }

    /// Reads a Rust value from a table, raw (no metamethod runs). A table nested deeper than
    /// [`MAX_SERDE_DEPTH`], one that holds itself, one past [`DataLimits::default`]'s
    /// bounds, one holding a function, userdata or thread, or one of the wrong shape for
    /// `T`, is an [`Error::Runtime`] (a script handing a host function bad data can catch it).
    /// Inside a call, what is copied out is charged as fuel.
    ///
    /// ```
    /// # use remedy_lua::{Lua, Limits, Libs, Value};
    /// #[derive(serde::Deserialize, Debug, PartialEq)]
    /// struct Job { name: String, tries: u8, tags: Vec<String> }
    ///
    /// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
    /// let r = lua.exec("return { name = 'build', tries = 3, tags = {'a', 'b'} }", "=t")?;
    /// let Value::Table(t) = r[0] else { unreachable!() };
    /// let job: Job = lua.from_table_serde(t)?;
    /// assert_eq!(job, Job { name: "build".into(), tries: 3, tags: vec!["a".into(), "b".into()] });
    /// # Ok::<(), remedy_lua::Error>(())
    /// ```
    pub fn from_table_serde<T: DeserializeOwned>(&mut self, t: TableRef) -> Result<T, Error> {
        let v = Value::Table(t);
        self.check_live_now(v)?;
        let limits = DataLimits::default();
        let mut budget = (limits.nodes, limits.bytes);
        let mut path = Vec::new();
        let d = crate::table::host_side(|| self.serde_walk(v, &mut path, &mut budget))?;
        self.charge_copy(data_bytes(&d))?;
        T::deserialize(De(&d)).map_err(|e| Error::runtime(e.0))
    }

    /// `v` as [`Data`], following tables raw; `path` is the tables it is inside.
    fn serde_walk(
        &self,
        v: Value,
        path: &mut Vec<TableRef>,
        budget: &mut (usize, usize),
    ) -> Result<Data, Error> {
        if budget.0 == 0 {
            return Err(Error::runtime("too much data"));
        }
        budget.0 -= 1;
        Ok(match v {
            Value::Nil => Data::Nil,
            Value::Bool(b) => Data::Bool(b),
            Value::Int(i) => Data::Int(i),
            Value::Num(f) => Data::Num(f),
            Value::Str(s) => {
                let b = self.bytes(s);
                budget.1 = budget.1.checked_sub(b.len()).ok_or_else(|| Error::runtime("too much data"))?;
                Data::Str(String::from_utf8_lossy(b).into_owned())
            }
            Value::Table(t) => {
                if path.contains(&t) {
                    return Err(Error::runtime("table contains a cycle"));
                }
                if path.len() >= MAX_SERDE_DEPTH {
                    return Err(Error::runtime("table nested too deeply"));
                }
                let Some(tab) = self.heap.tables.get(t.idx).filter(|_| self.heap.is_live(v)) else {
                    return Ok(Data::Table(Vec::new()));
                };
                path.push(t);
                let mut out = Vec::new();
                for (k, val) in tab.entries() {
                    let k = self.serde_walk(k, path, budget)?;
                    let val = self.serde_walk(val, path, budget)?;
                    out.push((k, val));
                }
                path.pop();
                Data::Table(out)
            }
            other => return Err(Error::runtime(format!("a {} cannot be deserialized", other.type_name()))),
        })
    }
}

// ---- Rust value -> Data ----

/// Serializes a value at nesting `.0`.
struct ToData(usize);

impl ToData {
    /// A table at this depth may hold values one deeper.
    fn table(&self) -> Result<usize, SerdeError> {
        if self.0 >= MAX_SERDE_DEPTH {
            return Err(SerdeError("data nested too deeply".into()));
        }
        Ok(self.0 + 1)
    }
}

/// A sequence being built: its items are at `depth`.
struct SeqB {
    depth: usize,
    items: Vec<(Data, Data)>,
}

impl SeqB {
    fn push<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), SerdeError> {
        let n = i64::try_from(self.items.len()).map_err(|_| SerdeError("sequence too long".into()))?;
        let v = v.serialize(ToData(self.depth))?;
        self.items.push((Data::Int(n + 1), v));
        Ok(())
    }

    /// The table: a `nil` item leaves a hole, as `[1, null, 3]` does (tables do not hold nil).
    fn done(self) -> Data {
        Data::Table(self.items.into_iter().filter(|(_, v)| *v != Data::Nil).collect())
    }
}

/// A map or struct being built: its entries are at `depth`.
struct MapB {
    depth: usize,
    entries: Vec<(Data, Data)>,
    key: Option<Data>,
}

impl MapB {
    fn entry(&mut self, k: Data, v: Data) {
        if k != Data::Nil && v != Data::Nil {
            self.entries.push((k, v));
        }
    }
}

/// An enum variant with content: `{variant = content}`.
struct VariantB<B> {
    variant: &'static str,
    inner: B,
}

impl ser::Serializer for ToData {
    type Ok = Data;
    type Error = SerdeError;
    type SerializeSeq = SeqB;
    type SerializeTuple = SeqB;
    type SerializeTupleStruct = SeqB;
    type SerializeTupleVariant = VariantB<SeqB>;
    type SerializeMap = MapB;
    type SerializeStruct = MapB;
    type SerializeStructVariant = VariantB<MapB>;

    fn serialize_bool(self, v: bool) -> Result<Data, SerdeError> {
        Ok(Data::Bool(v))
    }
    fn serialize_i8(self, v: i8) -> Result<Data, SerdeError> {
        Ok(Data::Int(v.into()))
    }
    fn serialize_i16(self, v: i16) -> Result<Data, SerdeError> {
        Ok(Data::Int(v.into()))
    }
    fn serialize_i32(self, v: i32) -> Result<Data, SerdeError> {
        Ok(Data::Int(v.into()))
    }
    fn serialize_i64(self, v: i64) -> Result<Data, SerdeError> {
        Ok(Data::Int(v))
    }
    fn serialize_i128(self, v: i128) -> Result<Data, SerdeError> {
        Ok(i64::try_from(v).map_or(Data::Num(v as f64), Data::Int))
    }
    fn serialize_u8(self, v: u8) -> Result<Data, SerdeError> {
        Ok(Data::Int(v.into()))
    }
    fn serialize_u16(self, v: u16) -> Result<Data, SerdeError> {
        Ok(Data::Int(v.into()))
    }
    fn serialize_u32(self, v: u32) -> Result<Data, SerdeError> {
        Ok(Data::Int(v.into()))
    }
    /// Above `i64::MAX`, a float (as `Data`'s `Deserialize` does).
    fn serialize_u64(self, v: u64) -> Result<Data, SerdeError> {
        Ok(i64::try_from(v).map_or(Data::Num(v as f64), Data::Int))
    }
    fn serialize_u128(self, v: u128) -> Result<Data, SerdeError> {
        Ok(i64::try_from(v).map_or(Data::Num(v as f64), Data::Int))
    }
    fn serialize_f32(self, v: f32) -> Result<Data, SerdeError> {
        Ok(Data::Num(v.into()))
    }
    fn serialize_f64(self, v: f64) -> Result<Data, SerdeError> {
        Ok(Data::Num(v))
    }
    fn serialize_char(self, v: char) -> Result<Data, SerdeError> {
        Ok(Data::Str(v.to_string()))
    }
    fn serialize_str(self, v: &str) -> Result<Data, SerdeError> {
        Ok(Data::Str(v.to_owned()))
    }
    fn serialize_bytes(self, v: &[u8]) -> Result<Data, SerdeError> {
        self.table()?;
        Ok(Data::Table(v.iter().zip(1..).map(|(&b, i)| (Data::Int(i), Data::Int(b.into()))).collect()))
    }
    fn serialize_none(self) -> Result<Data, SerdeError> {
        Ok(Data::Nil)
    }
    fn serialize_some<T: Serialize + ?Sized>(self, v: &T) -> Result<Data, SerdeError> {
        v.serialize(self)
    }
    fn serialize_unit(self) -> Result<Data, SerdeError> {
        Ok(Data::Nil)
    }
    fn serialize_unit_struct(self, _name: &'static str) -> Result<Data, SerdeError> {
        Ok(Data::Nil)
    }
    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _i: u32,
        variant: &'static str,
    ) -> Result<Data, SerdeError> {
        Ok(Data::Str(variant.to_owned()))
    }
    fn serialize_newtype_struct<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        v: &T,
    ) -> Result<Data, SerdeError> {
        v.serialize(self)
    }
    fn serialize_newtype_variant<T: Serialize + ?Sized>(
        self,
        _name: &'static str,
        _i: u32,
        variant: &'static str,
        v: &T,
    ) -> Result<Data, SerdeError> {
        let inner = v.serialize(ToData(self.table()?))?;
        Ok(Data::Table(vec![(Data::Str(variant.to_owned()), inner)]))
    }
    fn serialize_seq(self, len: Option<usize>) -> Result<SeqB, SerdeError> {
        Ok(SeqB { depth: self.table()?, items: Vec::with_capacity(len.unwrap_or(0).min(1 << 12)) })
    }
    fn serialize_tuple(self, len: usize) -> Result<SeqB, SerdeError> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<SeqB, SerdeError> {
        self.serialize_seq(Some(len))
    }
    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _i: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantB<SeqB>, SerdeError> {
        let inner = ToData(self.table()?).serialize_seq(Some(len))?;
        Ok(VariantB { variant, inner })
    }
    fn serialize_map(self, len: Option<usize>) -> Result<MapB, SerdeError> {
        Ok(MapB {
            depth: self.table()?,
            entries: Vec::with_capacity(len.unwrap_or(0).min(1 << 12)),
            key: None,
        })
    }
    fn serialize_struct(self, _name: &'static str, len: usize) -> Result<MapB, SerdeError> {
        self.serialize_map(Some(len))
    }
    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _i: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<VariantB<MapB>, SerdeError> {
        let inner = ToData(self.table()?).serialize_map(Some(len))?;
        Ok(VariantB { variant, inner })
    }
}

impl ser::SerializeSeq for SeqB {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), SerdeError> {
        self.push(v)
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(self.done())
    }
}

impl ser::SerializeTuple for SeqB {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_element<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), SerdeError> {
        self.push(v)
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(self.done())
    }
}

impl ser::SerializeTupleStruct for SeqB {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), SerdeError> {
        self.push(v)
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(self.done())
    }
}

impl ser::SerializeTupleVariant for VariantB<SeqB> {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), SerdeError> {
        self.inner.push(v)
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(Data::Table(vec![(Data::Str(self.variant.to_owned()), self.inner.done())]))
    }
}

impl ser::SerializeMap for MapB {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_key<T: Serialize + ?Sized>(&mut self, k: &T) -> Result<(), SerdeError> {
        self.key = Some(k.serialize(ToData(self.depth))?);
        Ok(())
    }
    fn serialize_value<T: Serialize + ?Sized>(&mut self, v: &T) -> Result<(), SerdeError> {
        let k = self.key.take().ok_or_else(|| SerdeError("a map value without a key".into()))?;
        let v = v.serialize(ToData(self.depth))?;
        self.entry(k, v);
        Ok(())
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(Data::Table(self.entries))
    }
}

impl ser::SerializeStruct for MapB {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, v: &T) -> Result<(), SerdeError> {
        let v = v.serialize(ToData(self.depth))?;
        self.entry(Data::Str(key.to_owned()), v);
        Ok(())
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(Data::Table(self.entries))
    }
}

impl ser::SerializeStructVariant for VariantB<MapB> {
    type Ok = Data;
    type Error = SerdeError;
    fn serialize_field<T: Serialize + ?Sized>(&mut self, key: &'static str, v: &T) -> Result<(), SerdeError> {
        ser::SerializeStruct::serialize_field(&mut self.inner, key, v)
    }
    fn end(self) -> Result<Data, SerdeError> {
        Ok(Data::Table(vec![(Data::Str(self.variant.to_owned()), Data::Table(self.inner.entries))]))
    }
}

// ---- Data -> Rust value ----

/// Deserializes from a `Data` (at most `MAX_SERDE_DEPTH` deep, as `serde_walk` makes it).
struct De<'a>(&'a Data);

impl De<'_> {
    fn unexpected(&self) -> de::Unexpected<'_> {
        match self.0 {
            Data::Nil => de::Unexpected::Unit,
            Data::Bool(b) => de::Unexpected::Bool(*b),
            Data::Int(i) => de::Unexpected::Signed(*i),
            Data::Num(f) => de::Unexpected::Float(*f),
            Data::Str(s) => de::Unexpected::Str(s),
            Data::Table(_) => de::Unexpected::Map,
        }
    }

    /// An integer: an integer, or a float with an integral value in range.
    fn int<'de, V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match *self.0 {
            Data::Int(i) => v.visit_i64(i),
            Data::Num(f) if f.fract() == 0.0 && f >= -(2f64.powi(63)) && f < 2f64.powi(63) => {
                v.visit_i64(f as i64)
            }
            _ => de::Deserializer::deserialize_any(self, v),
        }
    }

    fn float<'de, V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match *self.0 {
            Data::Int(i) => v.visit_f64(i as f64),
            _ => de::Deserializer::deserialize_any(self, v),
        }
    }
}

struct SeqD<'a>(std::vec::IntoIter<&'a Data>);

impl<'de> de::SeqAccess<'de> for SeqD<'_> {
    type Error = SerdeError;
    fn next_element_seed<T: DeserializeSeed<'de>>(
        &mut self,
        seed: T,
    ) -> Result<Option<T::Value>, SerdeError> {
        self.0.next().map(|d| seed.deserialize(De(d))).transpose()
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.0.len())
    }
}

struct MapD<'a> {
    it: std::slice::Iter<'a, (Data, Data)>,
    value: Option<&'a Data>,
}

impl<'de> de::MapAccess<'de> for MapD<'_> {
    type Error = SerdeError;
    fn next_key_seed<K: DeserializeSeed<'de>>(&mut self, seed: K) -> Result<Option<K::Value>, SerdeError> {
        let Some((k, v)) = self.it.next() else { return Ok(None) };
        self.value = Some(v);
        seed.deserialize(De(k)).map(Some)
    }
    fn next_value_seed<V: DeserializeSeed<'de>>(&mut self, seed: V) -> Result<V::Value, SerdeError> {
        let v = self.value.take().ok_or_else(|| SerdeError("a map value without a key".into()))?;
        seed.deserialize(De(v))
    }
    fn size_hint(&self) -> Option<usize> {
        Some(self.it.len())
    }
}

struct EnumD<'a> {
    variant: &'a str,
    value: &'a Data,
}

impl<'de, 'a> de::EnumAccess<'de> for EnumD<'a> {
    type Error = SerdeError;
    type Variant = De<'a>;
    fn variant_seed<V: DeserializeSeed<'de>>(self, seed: V) -> Result<(V::Value, De<'a>), SerdeError> {
        let d: de::value::StrDeserializer<'_, SerdeError> = self.variant.into_deserializer();
        Ok((seed.deserialize(d)?, De(self.value)))
    }
}

impl<'de> de::VariantAccess<'de> for De<'_> {
    type Error = SerdeError;
    fn unit_variant(self) -> Result<(), SerdeError> {
        Ok(())
    }
    fn newtype_variant_seed<T: DeserializeSeed<'de>>(self, seed: T) -> Result<T::Value, SerdeError> {
        seed.deserialize(self)
    }
    fn tuple_variant<V: Visitor<'de>>(self, _len: usize, v: V) -> Result<V::Value, SerdeError> {
        de::Deserializer::deserialize_seq(self, v)
    }
    fn struct_variant<V: Visitor<'de>>(
        self,
        _fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, SerdeError> {
        de::Deserializer::deserialize_map(self, v)
    }
}

macro_rules! ints {
    ($($f:ident)*) => {$(
        fn $f<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
            self.int(v)
        }
    )*};
}

impl<'de> de::Deserializer<'de> for De<'_> {
    type Error = SerdeError;

    fn deserialize_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match self.0 {
            Data::Nil => v.visit_unit(),
            Data::Bool(b) => v.visit_bool(*b),
            Data::Int(i) => v.visit_i64(*i),
            Data::Num(f) => v.visit_f64(*f),
            Data::Str(s) => v.visit_str(s),
            Data::Table(pairs) => match as_sequence(pairs) {
                Some(items) if !items.is_empty() => v.visit_seq(SeqD(items.into_iter())),
                _ => v.visit_map(MapD { it: pairs.iter(), value: None }),
            },
        }
    }

    ints!(deserialize_i8 deserialize_i16 deserialize_i32 deserialize_i64 deserialize_i128
          deserialize_u8 deserialize_u16 deserialize_u32 deserialize_u64 deserialize_u128);

    fn deserialize_f32<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        self.float(v)
    }
    fn deserialize_f64<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        self.float(v)
    }

    fn deserialize_option<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match self.0 {
            Data::Nil => v.visit_none(),
            _ => v.visit_some(self),
        }
    }

    fn deserialize_newtype_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        v: V,
    ) -> Result<V::Value, SerdeError> {
        v.visit_newtype_struct(self)
    }

    fn deserialize_bytes<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match self.0 {
            Data::Str(s) => v.visit_bytes(s.as_bytes()),
            _ => self.deserialize_any(v),
        }
    }
    fn deserialize_byte_buf<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        self.deserialize_bytes(v)
    }

    fn deserialize_seq<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match self.0 {
            Data::Table(pairs) => match as_sequence(pairs) {
                Some(items) => v.visit_seq(SeqD(items.into_iter())),
                None => Err(de::Error::invalid_type(de::Unexpected::Map, &"a sequence (keys 1..n)")),
            },
            _ => Err(de::Error::invalid_type(self.unexpected(), &v)),
        }
    }
    fn deserialize_tuple<V: Visitor<'de>>(self, _len: usize, v: V) -> Result<V::Value, SerdeError> {
        self.deserialize_seq(v)
    }
    fn deserialize_tuple_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _len: usize,
        v: V,
    ) -> Result<V::Value, SerdeError> {
        self.deserialize_seq(v)
    }

    fn deserialize_map<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        match self.0 {
            Data::Table(pairs) => v.visit_map(MapD { it: pairs.iter(), value: None }),
            _ => Err(de::Error::invalid_type(self.unexpected(), &v)),
        }
    }
    fn deserialize_struct<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _fields: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, SerdeError> {
        self.deserialize_map(v)
    }

    fn deserialize_enum<V: Visitor<'de>>(
        self,
        _name: &'static str,
        _variants: &'static [&'static str],
        v: V,
    ) -> Result<V::Value, SerdeError> {
        match self.0 {
            Data::Str(s) => v.visit_enum(EnumD { variant: s, value: &Data::Nil }),
            Data::Table(pairs) => match pairs.as_slice() {
                [(Data::Str(variant), value)] => v.visit_enum(EnumD { variant, value }),
                _ => Err(de::Error::invalid_value(
                    de::Unexpected::Map,
                    &"a variant name, or a table with one key, the variant's name",
                )),
            },
            _ => Err(de::Error::invalid_type(self.unexpected(), &v)),
        }
    }

    fn deserialize_ignored_any<V: Visitor<'de>>(self, v: V) -> Result<V::Value, SerdeError> {
        v.visit_unit()
    }

    serde::forward_to_deserialize_any! {
        bool char str string unit unit_struct identifier
    }
}
