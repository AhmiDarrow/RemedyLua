//! Rust types as script objects with `#[derive(UserData)]` and `#[lua_methods]`, and host
//! functions from plain closures. Run with
//! `cargo run -p remedy-lua --example derive --features derive`.

use remedy_lua::{Error, Libs, Limits, Lua, UserData, Value, lua_methods};

/// A bank account scripts can read and use, but not corrupt.
#[derive(UserData)]
#[lua(name = "Account")]
struct Account {
    /// Read-only in scripts.
    #[lua(get)]
    owner: String,
    /// Read-only too: only `deposit` and `withdraw` change it.
    #[lua(get)]
    balance: i64,
    /// Scripts may set a note (a string, or a number made one).
    #[lua(get, set)]
    note: String,
    /// Never visible to scripts.
    pin: u32,
}

#[lua_methods]
impl Account {
    fn deposit(&mut self, amount: i64) -> Result<i64, Error> {
        if amount <= 0 {
            return Err(Error::runtime("deposit must be positive"));
        }
        self.balance += amount;
        Ok(self.balance)
    }

    fn withdraw(&mut self, amount: i64, pin: u32) -> Result<i64, Error> {
        if pin != self.pin {
            return Err(Error::runtime("wrong pin"));
        }
        if amount > self.balance {
            return Err(Error::runtime("insufficient funds"));
        }
        self.balance -= amount;
        Ok(self.balance)
    }

    #[lua(rename = "summary")]
    fn describe(&self) -> String {
        format!("{}: {} ({})", self.owner, self.balance, self.note)
    }
}

fn main() -> Result<(), Error> {
    let mut lua = Lua::new(Limits::default(), Libs::SAFE);

    // A plain closure: typed arguments, no `&mut Lua`, no tuple.
    lua.register_fn("bank.open", |owner: String, pin: u32| Account {
        owner,
        balance: 0,
        note: String::new(),
        pin,
    })?;

    let out = lua.exec(
        "local a = bank.open('ada', 1234) \
         a:deposit(100) \
         a.note = 'savings' \
         local ok1, e1 = pcall(a.withdraw, a, 30, 1111) \
         local ok2, e2 = pcall(function() a.balance = 1e9 end) \
         local ok3, e3 = pcall(function() a:deposit('lots') end) \
         a:withdraw(30, 1234) \
         return a:summary(), e1, e2, e3, a.pin",
        "=example",
    )?;
    for v in out {
        match v {
            Value::Nil => println!("nil"),
            v => println!("{}", lua.to_string_lossy(v).unwrap_or_default()),
        }
    }
    Ok(())
}
