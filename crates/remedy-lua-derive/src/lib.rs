//! `#[derive(UserData)]` and `#[lua_methods]` for
//! [remedy-lua](https://crates.io/crates/remedy-lua). Use them through remedy-lua's
//! `derive` feature (`remedy_lua::UserData`, `remedy_lua::lua_methods`); the code they
//! write names `::remedy_lua`.
//!
//! - `#[derive(UserData)]` on a struct (or enum, for methods only) implements
//!   `remedy_lua::UserData`. Fields are hidden unless marked: `#[lua(get)]` (read, the
//!   type `Clone + IntoLua`), `#[lua(get, set)]` (also written, the type `FromLua`),
//!   `#[lua(set)]` (write-only), `#[lua(rename = "name")]` (its name in scripts) and
//!   `#[lua(skip)]` (hidden, said out loud). `#[lua(name = "Point")]` on the type sets its
//!   name in scripts and errors (by default, the type's).
//! - `#[lua_methods]` on an inherent `impl` block exposes each `fn` taking `&self` or
//!   `&mut self` as a method; its other arguments are `FromLua` (the last may be a
//!   `Variadic`) and it returns anything `IntoLuaMulti` is, or a
//!   `Result<_, remedy_lua::Error>`. `#[lua(rename = "name")]` and `#[lua(skip)]` work on
//!   them too; functions without a `self` receiver are left alone.

use proc_macro::TokenStream;
use proc_macro2::TokenStream as Tokens;
use quote::{format_ident, quote};
use syn::ext::IdentExt;
use syn::spanned::Spanned;
use syn::{
    Attribute, Data, DeriveInput, Error, Fields, FnArg, ImplItem, ImplItemFn, ItemImpl, LitStr, ReceiverKind,
    Result, Type,
};

/// Implements `remedy_lua::UserData` (and `IntoLua`, making the userdata) for a type. See
/// the crate documentation for the attributes.
///
/// ```
/// use remedy_lua::{Lua, Limits, Libs, UserData, Value};
///
/// #[derive(UserData)]
/// #[lua(name = "Player")]
/// struct Player {
///     #[lua(get)]
///     name: String,
///     #[lua(get, set)]
///     hp: i64,
///     #[lua(get, rename = "lvl")]
///     level: u8,
///     token: String, // not exposed
/// }
///
/// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
/// let p = lua.create_typed_userdata(Player { name: "ada".into(), hp: 10, level: 2, token: "s3cret".into() })?;
/// lua.set_global("p", p)?;
/// let r = lua.exec("p.hp = p.hp - 3; return p.name, p.hp, p.lvl, p.token", "=t")?;
/// assert!(matches!(r[1..], [Value::Int(7), Value::Int(2), Value::Nil]));
/// // Writing a read-only or unknown field is an error, and so is a wrong type.
/// assert!(lua.exec("p.name = 'x'", "=t").unwrap_err().to_string().contains("read-only"));
/// assert!(lua.exec("p.token = 'x'", "=t").unwrap_err().to_string().contains("no field 'token'"));
/// assert!(lua.exec("p.hp = {}", "=t").unwrap_err().to_string().contains("number expected, got table"));
/// # Ok::<(), remedy_lua::Error>(())
/// ```
#[proc_macro_derive(UserData, attributes(lua))]
pub fn derive_user_data(input: TokenStream) -> TokenStream {
    let input = syn::parse_macro_input!(input as DeriveInput);
    derive(input).unwrap_or_else(Error::into_compile_error).into()
}

/// Exposes the `&self` / `&mut self` methods of an inherent `impl` block to scripts, for a
/// type that derives `UserData`. See the crate documentation.
///
/// ```
/// use remedy_lua::{Error, Lua, Limits, Libs, UserData, Value, lua_methods};
///
/// #[derive(UserData, Default)]
/// struct Stack {
///     items: Vec<i64>,
/// }
///
/// #[lua_methods]
/// impl Stack {
///     fn push(&mut self, v: i64) {
///         self.items.push(v);
///     }
///     fn pop(&mut self) -> Result<i64, Error> {
///         self.items.pop().ok_or_else(|| Error::runtime("empty stack"))
///     }
///     #[lua(rename = "len")]
///     fn size(&self) -> usize {
///         self.items.len()
///     }
/// }
///
/// let mut lua = Lua::new(Limits::default(), Libs::SAFE);
/// let s = lua.create_typed_userdata(Stack::default())?;
/// lua.set_global("s", s)?;
/// let r = lua.exec("s:push(1); s:push(2); return s:pop(), s:len()", "=t")?;
/// assert!(matches!(r.as_slice(), [Value::Int(2), Value::Int(1)]));
/// let e = lua.exec("s:push('x')", "=t").unwrap_err().to_string();
/// assert!(e.contains("bad argument #1 to 'push' (number expected, got string)"), "{e}");
/// # Ok::<(), remedy_lua::Error>(())
/// ```
#[proc_macro_attribute]
pub fn lua_methods(attr: TokenStream, item: TokenStream) -> TokenStream {
    let attr = Tokens::from(attr);
    if !attr.is_empty() {
        return Error::new(attr.span(), "#[lua_methods] takes no arguments").into_compile_error().into();
    }
    let item = syn::parse_macro_input!(item as ItemImpl);
    methods(item).unwrap_or_else(Error::into_compile_error).into()
}

/// What `#[lua(...)]` attributes said about one item.
#[derive(Default)]
struct LuaAttrs {
    get: bool,
    set: bool,
    skip: bool,
    rename: Option<LitStr>,
    name: Option<LitStr>,
    /// Where the first attribute was, for errors.
    span: Option<proc_macro2::Span>,
}

fn parse_attrs(attrs: &[Attribute]) -> Result<LuaAttrs> {
    let mut out = LuaAttrs::default();
    for attr in attrs.iter().filter(|a| a.path().is_ident("lua")) {
        out.span.get_or_insert(attr.span());
        attr.parse_nested_meta(|meta| {
            if meta.path.is_ident("get") {
                out.get = true;
            } else if meta.path.is_ident("set") {
                out.set = true;
            } else if meta.path.is_ident("skip") {
                out.skip = true;
            } else if meta.path.is_ident("rename") {
                out.rename = Some(meta.value()?.parse()?);
            } else if meta.path.is_ident("name") {
                out.name = Some(meta.value()?.parse()?);
            } else {
                return Err(meta.error("unknown lua attribute (expected get, set, skip, rename or name)"));
            }
            Ok(())
        })?;
    }
    Ok(out)
}

fn derive(input: DeriveInput) -> Result<Tokens> {
    if !input.generics.params.is_empty() {
        return Err(Error::new(input.generics.span(), "UserData cannot be derived for a generic type"));
    }
    let ident = &input.ident;
    let top = parse_attrs(&input.attrs)?;
    if top.get || top.set || top.skip || top.rename.is_some() {
        return Err(Error::new(
            top.span.unwrap_or_else(|| ident.span()),
            "on a type, #[lua] takes only `name = \"...\"`",
        ));
    }
    let type_name = top.name.as_ref().map_or_else(|| ident.unraw().to_string(), LitStr::value);

    let mut gets = Vec::new();
    let mut sets = Vec::new();
    let mut seen: Vec<String> = Vec::new();
    match &input.data {
        Data::Struct(s) => match &s.fields {
            Fields::Named(named) => {
                for field in &named.named {
                    let a = parse_attrs(&field.attrs)?;
                    if a.name.is_some() {
                        return Err(Error::new(
                            field.span(),
                            "`name` goes on the type; use `rename` on a field",
                        ));
                    }
                    if a.skip && (a.get || a.set || a.rename.is_some()) {
                        return Err(Error::new(field.span(), "a skipped field takes no other lua attribute"));
                    }
                    if !(a.get || a.set) {
                        if a.rename.is_some() {
                            return Err(Error::new(field.span(), "`rename` needs `get` and/or `set`"));
                        }
                        continue;
                    }
                    let Some(fid) = &field.ident else { continue };
                    let lua_name = a.rename.as_ref().map_or_else(|| fid.unraw().to_string(), LitStr::value);
                    if seen.contains(&lua_name) {
                        return Err(Error::new(
                            field.span(),
                            format!("two fields are named '{lua_name}' in Lua"),
                        ));
                    }
                    seen.push(lua_name.clone());
                    let ty = &field.ty;
                    if a.get {
                        gets.push(quote! {
                            #lua_name => ::core::option::Option::Some(
                                ::remedy_lua::__private::get_with::<Self, #ty>(lua, this, |s| ::core::clone::Clone::clone(&s.#fid))
                            )
                        });
                    }
                    if a.set {
                        sets.push(quote! {
                            #lua_name => ::remedy_lua::__private::set_with::<Self, #ty>(lua, this, key, value, |s, v| s.#fid = v)
                        });
                    } else {
                        sets.push(quote! {
                            #lua_name => ::core::result::Result::Err(::remedy_lua::read_only_field::<Self>(key))
                        });
                    }
                }
            }
            Fields::Unnamed(fields) => {
                for field in &fields.unnamed {
                    if field.attrs.iter().any(|a| a.path().is_ident("lua")) {
                        return Err(Error::new(field.span(), "only named fields can be exposed to Lua"));
                    }
                }
            }
            Fields::Unit => {}
        },
        Data::Enum(e) => {
            for v in &e.variants {
                for f in &v.fields {
                    if f.attrs.iter().any(|a| a.path().is_ident("lua")) {
                        return Err(Error::new(f.span(), "an enum's fields cannot be exposed to Lua"));
                    }
                }
            }
        }
        Data::Union(u) => {
            return Err(Error::new(u.union_token.span(), "UserData cannot be derived for a union"));
        }
    }

    Ok(quote! {
        impl ::remedy_lua::UserData for #ident {
            const NAME: &'static str = #type_name;

            #[allow(unused_variables)]
            fn get_field(
                lua: &mut ::remedy_lua::Lua,
                this: ::remedy_lua::Value,
                key: &str,
            ) -> ::core::option::Option<::core::result::Result<::remedy_lua::Value, ::remedy_lua::Error>> {
                match key {
                    #(#gets,)*
                    _ => ::core::option::Option::None,
                }
            }

            #[allow(unused_variables)]
            fn set_field(
                lua: &mut ::remedy_lua::Lua,
                this: ::remedy_lua::Value,
                key: &str,
                value: ::remedy_lua::Value,
            ) -> ::core::result::Result<(), ::remedy_lua::Error> {
                match key {
                    #(#sets,)*
                    _ => ::core::result::Result::Err(::remedy_lua::no_such_field::<Self>(key)),
                }
            }

            fn methods() -> &'static [(&'static str, ::remedy_lua::UserDataMethod)] {
                #[allow(unused_imports)]
                use ::remedy_lua::__private::{HasMethods as _, NoMethods as _};
                (&&::remedy_lua::__private::Probe::<Self>(::core::marker::PhantomData)).lua_methods()
            }
        }

        impl ::remedy_lua::IntoLua for #ident {
            fn into_lua(
                self,
                lua: &mut ::remedy_lua::Lua,
            ) -> ::core::result::Result<::remedy_lua::Value, ::remedy_lua::Error> {
                lua.create_typed_userdata(self)
            }
        }
    })
}

/// One exposed method: its wrapper and its table entry.
fn method(f: &ImplItemFn, a: &LuaAttrs, seen: &mut Vec<String>) -> Result<Option<(Tokens, Tokens)>> {
    let sig = &f.sig;
    let receiver = match sig.inputs.first() {
        Some(FnArg::Receiver(r)) => r,
        _ => {
            if a.rename.is_some() {
                return Err(Error::new(sig.span(), "only a method taking &self or &mut self can be exposed"));
            }
            return Ok(None);
        }
    };
    let mutable = match &receiver.kind {
        ReceiverKind::Reference(_, _, m) => m.is_some(),
        _ => return Err(Error::new(receiver.span(), "a Lua method takes &self or &mut self")),
    };
    if sig.asyncness.is_some() {
        return Err(Error::new(sig.span(), "a Lua method cannot be async"));
    }
    if !sig.generics.params.is_empty() {
        return Err(Error::new(sig.generics.span(), "a Lua method cannot be generic"));
    }
    if sig.variadic.is_some() {
        return Err(Error::new(sig.span(), "a Lua method cannot be C-variadic"));
    }
    let tys: Vec<&Type> = sig
        .inputs
        .iter()
        .skip(1)
        .filter_map(|arg| match arg {
            FnArg::Typed(p) => Some(&*p.ty),
            FnArg::Receiver(_) => None,
        })
        .collect();
    let args: Vec<_> = (0..tys.len()).map(|i| format_ident!("__a{}", i)).collect();
    let ident = &sig.ident;
    let lua_name = a.rename.as_ref().map_or_else(|| ident.unraw().to_string(), LitStr::value);
    if seen.contains(&lua_name) {
        return Err(Error::new(sig.span(), format!("two methods are named '{lua_name}' in Lua")));
    }
    seen.push(lua_name.clone());
    let wrapper = format_ident!("__remedy_lua_method_{}", ident.unraw());
    let with = if mutable { quote!(with_mut) } else { quote!(with_ref) };
    let def = quote! {
        #[doc(hidden)]
        #[allow(non_snake_case, clippy::let_unit_value, clippy::unused_unit)]
        fn #wrapper(
            lua: &mut ::remedy_lua::Lua,
            args: &[::remedy_lua::Value],
        ) -> ::core::result::Result<::std::vec::Vec<::remedy_lua::Value>, ::remedy_lua::Error> {
            let this = ::remedy_lua::__private::check_self::<Self>(lua, args)?;
            let (#(#args,)*): (#(#tys,)*) = ::remedy_lua::__private::method_args(lua, args)?;
            let r = ::remedy_lua::__private::#with::<Self, _>(lua, this, |s| Self::#ident(s, #(#args),*))?;
            ::remedy_lua::__private::results(lua, r)
        }
    };
    let entry = quote! { (#lua_name, Self::#wrapper as ::remedy_lua::UserDataMethod) };
    Ok(Some((def, entry)))
}

fn methods(mut item: ItemImpl) -> Result<Tokens> {
    if let Some((path, _)) = &item.trait_ {
        return Err(Error::new(
            path.span(),
            "#[lua_methods] goes on an inherent impl block, not a trait impl",
        ));
    }
    if !item.generics.params.is_empty() {
        return Err(Error::new(item.generics.span(), "#[lua_methods] cannot be used on a generic impl"));
    }
    let mut defs = Vec::new();
    let mut entries = Vec::new();
    let mut seen = Vec::new();
    for it in &mut item.items {
        let ImplItem::Fn(f) = it else { continue };
        let a = parse_attrs(&f.attrs)?;
        f.attrs.retain(|attr| !attr.path().is_ident("lua"));
        if a.get || a.set || a.name.is_some() {
            return Err(Error::new(
                f.sig.span(),
                "on a method, #[lua] takes only `skip` or `rename = \"...\"`",
            ));
        }
        if a.skip {
            if a.rename.is_some() {
                return Err(Error::new(f.sig.span(), "a skipped method takes no other lua attribute"));
            }
            continue;
        }
        if let Some((def, entry)) = method(f, &a, &mut seen)? {
            defs.push(def);
            entries.push(entry);
        }
    }
    let self_ty = &item.self_ty;
    Ok(quote! {
        #item

        impl #self_ty {
            #(#defs)*
        }

        impl ::remedy_lua::__private::LuaMethods for #self_ty {
            const METHODS: &'static [(&'static str, ::remedy_lua::UserDataMethod)] = &[#(#entries),*];
        }
    })
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
    use super::*;
    use syn::parse_quote;

    fn derive_err(input: DeriveInput) -> String {
        match derive(input) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.to_string(),
        }
    }

    fn methods_err(input: ItemImpl) -> String {
        match methods(input) {
            Ok(_) => panic!("expected an error"),
            Err(e) => e.to_string(),
        }
    }

    #[test]
    fn derive_accepts_the_documented_shapes() {
        let out = derive(parse_quote! {
            #[lua(name = "P")]
            struct P { #[lua(get, set)] x: f64, #[lua(get, rename = "y")] why: f64, #[lua(skip)] h: u8, plain: u8 }
        })
        .unwrap()
        .to_string();
        assert!(out.contains("\"P\""), "{out}");
        assert!(out.contains("\"x\"") && out.contains("\"y\""), "{out}");
        assert!(!out.contains("\"why\"") && !out.contains("\"plain\"") && !out.contains("\"h\""), "{out}");
        assert!(out.contains("read_only_field"), "y is read-only: {out}");
        derive(parse_quote! { struct Unit; }).unwrap();
        derive(parse_quote! { struct Tuple(u8, u8); }).unwrap();
        derive(parse_quote! { enum E { A, B(u8) } }).unwrap();
    }

    #[test]
    fn derive_rejects_what_it_cannot_do() {
        assert!(derive_err(parse_quote! { struct G<T> { x: T } }).contains("generic"));
        assert!(derive_err(parse_quote! { union U { a: u8 } }).contains("union"));
        assert!(derive_err(parse_quote! { struct S { #[lua(get, skip)] x: u8 } }).contains("skipped"));
        assert!(derive_err(parse_quote! { struct S { #[lua(rename = "y")] x: u8 } }).contains("needs `get`"));
        assert!(
            derive_err(parse_quote! { struct S { #[lua(fly)] x: u8 } }).contains("unknown lua attribute")
        );
        assert!(
            derive_err(parse_quote! { struct S { #[lua(name = "a")] x: u8 } }).contains("goes on the type")
        );
        assert!(derive_err(parse_quote! { #[lua(get)] struct S; }).contains("only `name"));
        assert!(derive_err(parse_quote! { struct S(#[lua(get)] u8); }).contains("named fields"));
        assert!(derive_err(parse_quote! { enum E { A(#[lua(get)] u8) } }).contains("enum"));
        let dup = parse_quote! { struct S { #[lua(get)] x: u8, #[lua(get, rename = "x")] y: u8 } };
        assert!(derive_err(dup).contains("two fields"));
    }

    #[test]
    fn methods_expose_receivers_only() {
        let out = methods(parse_quote! {
            impl S {
                fn a(&self) {}
                fn b(&mut self, x: i64) -> i64 { x }
                #[lua(rename = "see")] fn c(&self) {}
                #[lua(skip)] fn d(&self) {}
                fn new() -> Self { S }
            }
        })
        .unwrap()
        .to_string();
        for want in ["\"a\"", "\"b\"", "\"see\"", "with_mut", "with_ref"] {
            assert!(out.contains(want), "{want}: {out}");
        }
        assert!(!out.contains("\"d\"") && !out.contains("\"new\"") && !out.contains("\"c\""), "{out}");
        assert!(!out.contains("# [lua"), "lua attributes are removed: {out}");
    }

    #[test]
    fn methods_reject_what_they_cannot_do() {
        assert!(methods_err(parse_quote! { impl Tr for S {} }).contains("trait impl"));
        assert!(methods_err(parse_quote! { impl<T> S<T> {} }).contains("generic"));
        assert!(methods_err(parse_quote! { impl S { fn a(self) {} } }).contains("&self"));
        assert!(methods_err(parse_quote! { impl S { async fn a(&self) {} } }).contains("async"));
        assert!(methods_err(parse_quote! { impl S { fn a<T>(&self, t: T) {} } }).contains("generic"));
        assert!(methods_err(parse_quote! { impl S { #[lua(rename = "x")] fn a() {} } }).contains("&self"));
        assert!(methods_err(parse_quote! { impl S { #[lua(get)] fn a(&self) {} } }).contains("only `skip`"));
        assert!(
            methods_err(parse_quote! { impl S { #[lua(skip, rename = "b")] fn a(&self) {} } })
                .contains("skipped")
        );
        let dup = parse_quote! { impl S { fn a(&self) {} #[lua(rename = "a")] fn b(&self) {} } };
        assert!(methods_err(dup).contains("two methods"));
    }
}
