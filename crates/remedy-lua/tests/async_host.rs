//! Async host functions (`Lua::create_async_function`, `Lua::call_async`): a call
//! suspends where a script calls one, resumes when its future is ready, and behaves as
//! if the function had simply returned.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::task::{Context, Poll, Waker};

use remedy_lua::{Error, Libs, LimitKind, Limits, Lua, Value};

/// Pending `n` times (waking itself each time), then ready with `v`.
struct After<T> {
    n: usize,
    v: Option<T>,
    polls: Option<Arc<AtomicUsize>>,
}

impl<T: Unpin> Future for After<T> {
    type Output = T;
    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<T> {
        if let Some(p) = &self.polls {
            p.fetch_add(1, Ordering::Relaxed);
        }
        if self.n == 0 {
            return Poll::Ready(self.v.take().expect("polled after ready"));
        }
        self.n -= 1;
        cx.waker().wake_by_ref();
        Poll::Pending
    }
}

fn after<T>(n: usize, v: T) -> After<T> {
    After { n, v: Some(v), polls: None }
}

/// Polls `fut` to the end with a no-op waker: the result and how many times it was pending.
fn drive<F: Future>(fut: F) -> (F::Output, usize) {
    let mut fut = std::pin::pin!(fut);
    let mut cx = Context::from_waker(Waker::noop());
    let mut pending = 0;
    loop {
        match fut.as_mut().poll(&mut cx) {
            Poll::Ready(v) => return (v, pending),
            Poll::Pending => pending += 1,
        }
    }
}

fn state() -> Lua {
    let mut lua = Lua::new(Limits::default(), Libs::STANDARD);
    // `echo(x)`: `x` after two pendings. `fail(msg)`: an error after one.
    lua.register_async("echo", |_, x: i64| async move { Ok(after(2, x).await) }).unwrap();
    lua.register_async("fail", |_, msg: String| async move {
        after(1, ()).await;
        Err::<(), _>(Error::Host(msg))
    })
    .unwrap();
    lua
}

fn run(lua: &mut Lua, src: &str) -> (Result<Vec<Value>, Error>, usize) {
    let f = lua.load(src, "=t").unwrap();
    drive(lua.call_async(f.value(), &[]))
}

#[test]
fn a_call_suspends_and_resumes_with_the_futures_value() {
    let mut lua = state();
    let (r, pending) = run(&mut lua, "return echo(1) + echo(2) * 10");
    assert_eq!(r.unwrap(), vec![Value::Int(21)]);
    assert_eq!(pending, 4, "two pendings per call");
    assert!(!lua.call_pending());
}

#[test]
fn every_kind_of_call_site() {
    let mut lua = state();
    // In a loop, through locals and upvalues.
    let (r, _) = run(&mut lua, "local s = 0; for i = 1, 50 do s = s + echo(i) end; return s");
    assert_eq!(r.unwrap(), vec![Value::Int(1275)]);
    // A tail call.
    let (r, _) = run(&mut lua, "local function f(x) return echo(x) end; return f(7)");
    assert_eq!(r.unwrap(), vec![Value::Int(7)]);
    // A generic `for` iterator.
    lua.register_async("next3", |_, (_s, i): (Value, i64)| async move {
        Ok(if i < 3 { Some(after(1, i + 1).await) } else { None })
    })
    .unwrap();
    let (r, _) = run(
        &mut lua,
        "local t = {}; for i in next3, nil, 0 do t[#t + 1] = i end; return table.concat(t, ',')",
    );
    let mut lua2 = state();
    let s = lua2.exec("return '1,2,3'", "=x").unwrap();
    assert_eq!(
        format!("{:?}", lua.to_data(r.unwrap()[0], Default::default()).unwrap()),
        format!("{:?}", lua2.to_data(s[0], Default::default()).unwrap())
    );
    // Inside a function `pcall` runs (its frames are Lua frames).
    let (r, _) = run(&mut lua, "local ok, v = pcall(function() return echo(5) end); return ok, v");
    assert_eq!(r.unwrap(), vec![Value::Bool(true), Value::Int(5)]);
    // Deep in Lua recursion.
    let (r, _) = run(
        &mut lua,
        "local function d(n) if n == 0 then return echo(1) end return 1 + d(n - 1) end; return d(200)",
    );
    assert_eq!(r.unwrap(), vec![Value::Int(201)]);
}

#[test]
fn a_futures_error_is_raised_where_the_function_was_called() {
    let mut lua = state();
    let (r, _) = run(&mut lua, "local ok, e = pcall(function() fail('boom') end); return ok, e");
    let r = r.unwrap();
    assert_eq!(r[0], Value::Bool(false));
    let msg = format!("{:?}", lua.to_data(r[1], Default::default()).unwrap());
    assert!(msg.contains("boom"), "{msg}");
    let (r, _) = run(&mut lua, "fail('uncaught')");
    let e = r.unwrap_err().to_string();
    assert!(e.contains("uncaught"), "{e}");
    // The state goes on.
    let (r, _) = run(&mut lua, "return echo(3)");
    assert_eq!(r.unwrap(), vec![Value::Int(3)]);
}

#[test]
fn same_results_and_fuel_as_a_plain_host_function() {
    let src = "local s = 0; for i = 1, 30 do s = s + echo(i) * 2 end; return s, ('x'):rep(s % 7)";
    let mut limits = Limits::default();
    limits.fuel = 1_000_000;
    let mut a = Lua::new(limits, Libs::STANDARD);
    a.register_async("echo", |_, x: i64| async move { Ok(after(3, x).await) }).unwrap();
    let f = a.load(src, "=t").unwrap();
    let (ra, _) = drive(a.call_async(f.value(), &[]));
    let fa = a.fuel_left();

    let mut b = Lua::new(limits, Libs::STANDARD);
    b.register_typed("echo", |_, x: i64| Ok(x)).unwrap();
    let f = b.load(src, "=t").unwrap();
    let rb = b.call(f.value(), &[]);
    let fb = b.fuel_left();
    let (ra, rb) = (ra.unwrap(), rb.unwrap());
    assert_eq!(ra[0], rb[0]);
    assert_eq!(a.to_data(ra[1], Default::default()).unwrap(), b.to_data(rb[1], Default::default()).unwrap());
    assert_eq!(fa, fb, "suspending costs no fuel");
}

#[test]
fn where_a_call_cannot_suspend_it_is_cs_error() {
    let mut lua = state();
    let boundary = |r: Result<Vec<Value>, Error>| {
        let e = r.unwrap_err().to_string();
        assert!(e.contains("attempt to yield across a C-call boundary"), "{e}");
    };
    // A metamethod that is a host function.
    let echo = lua.get_global("echo").unwrap();
    lua.set_global("echo_fn", echo).unwrap();
    boundary(run(&mut lua, "local t = setmetatable({}, { __index = echo_fn }); return t[1]").0);
    // A library function's callback.
    boundary(
        run(&mut lua, "local t = {3, 1, 2}; table.sort(t, function(a, b) return echo(a) < echo(b) end)").0,
    );
    boundary(run(&mut lua, "return (string.gsub('ab', '%w', function(c) echo(1) end))").0);
    // A plain `call`.
    let f = lua.load("return echo(1)", "=p").unwrap();
    boundary(lua.call(f.value(), &[]));
    // None of these left anything pending.
    assert!(!lua.call_pending());
    assert_eq!(run(&mut lua, "return echo(9)").0.unwrap(), vec![Value::Int(9)]);
}

/// Known limitation (documented): a coroutine is resumed through Rust, so a call inside
/// one cannot suspend; it is C Lua's error, raised at the call, and nothing is left behind.
#[test]
fn inside_a_coroutine_it_is_the_boundary_error() {
    let mut lua = state();
    let (r, _) = run(&mut lua, "return coroutine.wrap(function(a) return echo(a) end)(4)");
    let e = r.unwrap_err().to_string();
    assert!(e.contains("attempt to yield across a C-call boundary"), "{e}");
    let (r, _) = run(
        &mut lua,
        "local co = coroutine.create(function(a) return echo(a) end); return coroutine.resume(co, 4)",
    );
    let r = r.unwrap();
    assert_eq!(r[0], Value::Bool(false));
    let msg = format!("{:?}", lua.to_data(r[1], Default::default()).unwrap());
    assert!(msg.contains("C-call boundary"), "{msg}");
    // Yielding a coroutine around async calls made outside it is fine.
    let (r, _) = run(
        &mut lua,
        "local co = coroutine.wrap(function(a) local b = coroutine.yield(a + 1); return b * 2 end)
                                local x = co(echo(4)); return x, co(echo(x))",
    );
    assert_eq!(r.unwrap(), vec![Value::Int(5), Value::Int(10)]);
    assert!(!lua.call_pending());
}

#[test]
fn dropping_a_suspended_call_drops_it_and_the_state_goes_on() {
    let mut lua = state();
    lua.exec("x = 0", "=init").unwrap();
    let f = lua.load("x = 1; local v = echo(5); x = v; return v", "=t").unwrap();
    {
        let mut fut = Box::pin(lua.call_async(f.value(), &[]));
        let mut cx = Context::from_waker(Waker::noop());
        assert!(fut.as_mut().poll(&mut cx).is_pending());
    }
    assert!(!lua.call_pending());
    assert_eq!(lua.get_global("x").unwrap(), Value::Int(1), "it ran up to the suspension, no further");
    assert_eq!(lua.exec("return x + 1", "=after").unwrap(), vec![Value::Int(2)]);
}

#[test]
fn an_interrupt_while_suspended_stops_the_call() {
    let mut lua = state();
    let stop = lua.interrupt_handle();
    let f = lua.load("local v = echo(5); return v", "=t").unwrap();
    let mut fut = Box::pin(lua.call_async(f.value(), &[]));
    let mut cx = Context::from_waker(Waker::noop());
    assert!(fut.as_mut().poll(&mut cx).is_pending());
    stop.interrupt();
    let r = loop {
        if let Poll::Ready(r) = fut.as_mut().poll(&mut cx) {
            break r;
        }
    };
    assert!(matches!(r, Err(Error::Limit(LimitKind::Interrupted))), "{r:?}");
    drop(fut);
    stop.reset();
    assert!(!lua.call_pending());
    assert_eq!(lua.exec("return 1", "=after").unwrap(), vec![Value::Int(1)]);
}

#[test]
fn the_future_is_polled_with_the_executors_waker_and_not_before_it_is_called() {
    let mut lua = Lua::new(Limits::default(), Libs::BASE);
    let polls = Arc::new(AtomicUsize::new(0));
    let p = Arc::clone(&polls);
    lua.register_async("w", move |_, ()| {
        let p = Arc::clone(&p);
        async move { Ok(After { n: 3, v: Some(1i64), polls: Some(p) }.await) }
    })
    .unwrap();
    let f = lua.load("local a = 1 return w() + a", "=t").unwrap();
    let (r, pending) = drive(lua.call_async(f.value(), &[]));
    assert_eq!(r.unwrap(), vec![Value::Int(2)]);
    assert_eq!(pending, 3);
    assert_eq!(polls.load(Ordering::Relaxed), 4);
}

#[test]
fn ten_thousand_scripts_on_one_thread() {
    const N: usize = 10_000;
    let mut states: Vec<Lua> = (0..N)
        .map(|_| {
            let mut lua = Lua::new(Limits::default(), Libs::BASE);
            lua.register_async("io", |_, x: i64| async move { Ok(after(1 + (x as usize % 3), x).await) })
                .unwrap();
            lua
        })
        .collect();
    let funcs: Vec<Value> = states
        .iter_mut()
        .enumerate()
        .map(|(i, lua)| {
            let f = lua
                .load(format!("local s = 0 for k = 1, 5 do s = s + io(k + {i}) end return s"), "=s")
                .unwrap();
            f.value()
        })
        .collect();
    let mut futs: Vec<_> =
        states.iter_mut().zip(&funcs).map(|(lua, f)| Some(Box::pin(lua.call_async(*f, &[])))).collect();
    let mut cx = Context::from_waker(Waker::noop());
    let mut results = vec![None; N];
    let mut left = N;
    let mut rounds = 0;
    while left > 0 {
        rounds += 1;
        for (i, slot) in futs.iter_mut().enumerate() {
            if let Some(fut) = slot
                && let Poll::Ready(r) = fut.as_mut().poll(&mut cx)
            {
                results[i] = Some(r.unwrap());
                *slot = None;
                left -= 1;
            }
        }
    }
    drop(futs);
    for (i, r) in results.into_iter().enumerate() {
        let want = (1..=5).map(|k| (k + i) as i64).sum::<i64>();
        assert_eq!(r.unwrap(), vec![Value::Int(want)], "script {i}");
    }
    assert!(rounds > 5, "the scripts interleaved: {rounds} rounds");
}
