//! Host functions that suspend the running call until a future is ready
//! ([`Lua::create_async_function`], [`Lua::call_async`]).
//!
//! An async host function, called from a script, converts its arguments, makes its future
//! and suspends the call: every Lua frame stays as it is in the state, the Rust stack is
//! unwound, and [`CallFuture`] returns `Poll::Pending` to the executor. When the future is
//! ready the call is resumed: the instruction that called the function runs again (its
//! fetch's fuel given back), and the function returns what the future gave, converted
//! into values in the state. To the script the function simply returned; its results, the
//! fuel it used and every effect are those of a plain host function returning the same.
//!
//! No runtime is assumed: the futures are polled with the executor's own context, so one
//! thread can drive thousands of states. A call can suspend only where nothing but Lua
//! frames lie under the function, as C Lua's `lua_yieldk` can only yield there: called
//! straight from Lua code (a call, a tail call, a generic `for` iterator) in the call
//! `call_async` made, not from a metamethod, a library function's callback (`table.sort`'s
//! comparator, `string.gsub`'s replacement), a coroutine resumed from Rust, or a plain
//! [`Lua::call`]. Anywhere else it is the error "attempt to yield across a C-call
//! boundary".

use std::future::Future;
use std::pin::Pin;
use std::task::{Context, Poll};

use crate::{Error, FromLuaMulti, IntoLuaMulti, Lua, Value};

/// The future a suspended call waits on.
pub(crate) type AsyncFut = Pin<Box<dyn Future<Output = Result<AsyncOut, Error>> + Send>>;
/// Its output: what makes the function's results in the state, once it runs again.
pub(crate) type AsyncOut = Box<dyn FnOnce(&mut Lua) -> Result<Vec<Value>, Error> + Send>;

/// The message for a suspension where one cannot happen.
const ACROSS_BOUNDARY: &str = "attempt to yield across a C-call boundary";

impl Lua {
    /// Whether the host function running now may suspend the call: called straight
    /// from Lua code, with only Lua frames under it, in a call from [`Lua::call_async`].
    fn may_suspend(&self) -> bool {
        self.async_mode
            && self.entry == 1
            && self.c_depth == 1
            && self.native_depth == 1
            && self.resume_depth == 0
            && self.native_from_lua
    }

    /// A Rust function scripts call as any other, which returns a future: the call from
    /// [`Lua::call_async`] it is in suspends until the future is ready, and the function
    /// returns what it gave. Arguments are read as [`Lua::create_typed`] reads them,
    /// before the future is made (so it owns what it needs); results are made with
    /// [`IntoLuaMulti`] when the call resumes. An error from the future is raised where the
    /// function was called, as a host function's error is. Called where a call cannot
    /// suspend (see the module docs), it raises "attempt to yield across a C-call
    /// boundary" without making the future.
    pub fn create_async_function<A, R, F, Fut>(&mut self, name: &str, f: F) -> Result<Value, Error>
    where
        A: FromLuaMulti + 'static,
        R: IntoLuaMulti + Send + 'static,
        F: Fn(&mut Lua, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, Error>> + Send + 'static,
    {
        self.create_function(name, move |lua, args| {
            if let Some(out) = lua.async_ready.take() {
                // The call resumed: what the future gave.
                return out.and_then(|make| make(lua));
            }
            if !lua.may_suspend() {
                return Err(Error::Host(ACROSS_BOUNDARY.into()));
            }
            let a = A::from_lua_multi(args, lua)?;
            let fut = f(lua, a);
            lua.async_fut = Some(Box::pin(async move {
                let r = fut.await?;
                Ok(Box::new(move |lua: &mut Lua| r.into_lua_multi(lua)) as AsyncOut)
            }));
            lua.async_suspend = true;
            Err(Error::Host("suspended".into()))
        })
    }

    /// Makes an async Rust function a global (`name`) or a field of a global table
    /// (`lib.name`), as [`Lua::register`] does.
    pub fn register_async<A, R, F, Fut>(&mut self, name: &str, f: F) -> Result<(), Error>
    where
        A: FromLuaMulti + 'static,
        R: IntoLuaMulti + Send + 'static,
        F: Fn(&mut Lua, A) -> Fut + Send + Sync + 'static,
        Fut: Future<Output = Result<R, Error>> + Send + 'static,
    {
        let short = name.rsplit('.').next().unwrap_or(name).to_owned();
        let func = self.create_async_function(&short, f)?;
        self.register_value(name, func)
    }

    /// Calls `f` as [`Lua::call`] does, as a future: async host functions it reaches
    /// suspend it (see [`Lua::create_async_function`]) and it resumes when their futures
    /// are ready. The call's fuel is that of `call` (time suspended spends none); its
    /// deadline is wall-clock and keeps running while it is suspended; an interrupt set
    /// meanwhile stops it at its next poll. Dropping the future before it is ready drops
    /// the call, as [`Lua::cancel_call`] does: the state is usable again. While it is
    /// suspended nothing else runs in the state (every entry returns an error).
    pub fn call_async(&mut self, f: Value, args: &[Value]) -> CallFuture<'_> {
        CallFuture { lua: self, start: Some((f, args.to_vec())), done: false }
    }

    /// Whether a call is suspended (by [`Lua::call_async`]) or paused (by the unstable
    /// `start_call`).
    pub fn call_pending(&self) -> bool {
        self.gc_is_pending()
    }

    /// Drops the suspended or paused call (a collector step it paused in is finished
    /// first, uncharged): the state is usable again, as after a call stopped by a limit.
    /// Nothing when none is.
    pub fn cancel_call(&mut self) {
        self.async_fut = None;
        self.async_ready = None;
        self.async_suspend = false;
        self.async_mode = false;
        self.gc_drop_pending();
    }

    /// Where a poll left the call: `None` while it is still waiting on a future.
    fn async_settled(&mut self, r: Result<Vec<Value>, Error>) -> Option<Result<Vec<Value>, Error>> {
        if self.async_fut.is_some() && self.gc_is_pending() {
            return None;
        }
        // Ended (returned, raised or stopped): nothing of it is kept.
        self.async_fut = None;
        self.async_ready = None;
        self.async_suspend = false;
        self.async_mode = false;
        Some(r)
    }
}

/// A call from [`Lua::call_async`]: its results when it is ready.
#[must_use = "a call does nothing until it is polled"]
pub struct CallFuture<'a> {
    lua: &'a mut Lua,
    start: Option<(Value, Vec<Value>)>,
    done: bool,
}

impl std::fmt::Debug for CallFuture<'_> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("CallFuture")
            .field("started", &self.start.is_none())
            .field("done", &self.done)
            .finish()
    }
}

impl Future for CallFuture<'_> {
    type Output = Result<Vec<Value>, Error>;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(Err(Error::Host("the call was polled after it was ready".into())));
        }
        let lua = &mut *this.lua;
        if let Some((f, args)) = this.start.take() {
            lua.async_mode = true;
            let r = lua.call(f, &args);
            if let Some(r) = lua.async_settled(r) {
                this.done = true;
                return Poll::Ready(r);
            }
        }
        loop {
            let Some(fut) = lua.async_fut.as_mut() else {
                // Paused with no future (cannot happen: `call_async` sets no poll budget).
                lua.cancel_call();
                this.done = true;
                return Poll::Ready(Err(Error::Host("internal: a pending call without a future".into())));
            };
            match fut.as_mut().poll(cx) {
                Poll::Pending => return Poll::Pending,
                Poll::Ready(out) => {
                    lua.async_fut = None;
                    lua.async_ready = Some(out);
                }
            }
            let r = lua.resume_poll();
            if let Some(r) = lua.async_settled(r) {
                this.done = true;
                return Poll::Ready(r);
            }
        }
    }
}

impl Drop for CallFuture<'_> {
    fn drop(&mut self) {
        if !self.done && self.start.is_none() {
            self.lua.cancel_call();
        }
    }
}
