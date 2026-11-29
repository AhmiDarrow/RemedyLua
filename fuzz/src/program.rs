//! A structured program generator: `arbitrary` picks a tree, `render` prints it as source
//! that parses by construction (`break`/`continue` only inside loops, `return` as
//! `do return ... end`, depth capped). In the `.rlua` dialect it also uses annotations,
//! `type` aliases, compound assignment, `continue` and backtick interpolation.
use arbitrary::{Arbitrary, Unstructured};
use std::fmt::Write;

const MAX_DEPTH: u32 = 6;
const MAX_ITEMS: usize = 6;

const NAMES: &[&str] = &["a", "b", "c", "t", "s", "f"];
const STRS: &[&str] = &[
    "", "a", "abc", "%d", "%s", "x", "(%w+)", "10", "0x10", "1e2", "__index", "__add", "k", "%a+", "\\0",
    "[^a]", "%5.2f", "nil", "\\u{48}i",
];
const FIELDS: &[&str] = &["x", "y", "n", "__index", "__call", "__len", "__eq", "__lt", "__concat", "__close"];
const CALLEES: &[&str] = &[
    "print",
    "type",
    "tostring",
    "tonumber",
    "pairs",
    "ipairs",
    "select",
    "pcall",
    "error",
    "setmetatable",
    "getmetatable",
    "rawget",
    "rawset",
    "rawlen",
    "rawequal",
    "next",
    "assert",
    "load",
    "collectgarbage",
    "string.rep",
    "string.format",
    "string.sub",
    "string.gsub",
    "string.find",
    "string.match",
    "string.byte",
    "string.char",
    "string.pack",
    "string.unpack",
    "table.insert",
    "table.remove",
    "table.concat",
    "table.sort",
    "table.unpack",
    "table.pack",
    "table.move",
    "math.floor",
    "math.max",
    "math.random",
    "math.tointeger",
    "math.fmod",
    "coroutine.wrap",
    "coroutine.yield",
    "coroutine.resume",
    "coroutine.create",
    "coroutine.status",
    "utf8.char",
    "utf8.len",
    "utf8.codepoint",
    "os.time",
    "os.date",
    "os.clock",
    "require",
    "xpcall",
    "debug.traceback",
    "select",
];
const METHODS: &[&str] = &["rep", "sub", "upper", "len", "format", "byte", "gsub", "find", "reverse"];

#[derive(Arbitrary, Debug, Clone, Copy)]
pub enum Ty {
    Any,
    Number,
    Integer,
    Str,
    Boolean,
    Table,
    OptNumber,
    ArrNumber,
    MapStrNum,
    Alias(u8),
    Fun,
    Union,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Pow,
    Concat,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    And,
    Or,
    BAnd,
    BOr,
    BXor,
    Shl,
    Shr,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
pub enum UnOp {
    Neg,
    Not,
    Len,
    BNot,
}

#[derive(Arbitrary, Debug, Clone, Copy)]
pub enum CompOp {
    Add,
    Sub,
    Mul,
    Div,
    IDiv,
    Mod,
    Concat,
}

#[derive(Arbitrary, Debug)]
pub enum Expr {
    Nil,
    True,
    False,
    Int(i16),
    BigInt(i64),
    Float(f32),
    Str(u8),
    Var(u8),
    Vararg,
    Bin(Box<Expr>, BinOp, Box<Expr>),
    Un(UnOp, Box<Expr>),
    Table(Vec<(Option<Expr>, Expr)>),
    Index(Box<Expr>, Box<Expr>),
    Field(Box<Expr>, u8),
    Call(u8, Vec<Expr>),
    CallExpr(Box<Expr>, Vec<Expr>),
    Method(Box<Expr>, u8, Vec<Expr>),
    Func(Vec<(u8, Option<Ty>)>, bool, Option<Ty>, Vec<Stmt>),
    Interp(Vec<Piece>),
    Paren(Box<Expr>),
}

#[derive(Arbitrary, Debug)]
pub enum Piece {
    Text(u8),
    Expr(Expr),
}

#[derive(Arbitrary, Debug)]
pub enum LVal {
    Var(u8),
    Global(u8),
    Field(Expr, u8),
    Index(Expr, Expr),
}

#[derive(Arbitrary, Debug)]
pub enum Stmt {
    Local(Vec<(u8, Option<Ty>)>, Vec<Expr>),
    LocalAttr(u8, bool, Expr),
    Assign(Vec<LVal>, Vec<Expr>),
    Compound(LVal, CompOp, Expr),
    Call(Expr),
    If(Expr, Vec<Stmt>, Option<Vec<Stmt>>),
    While(Expr, Vec<Stmt>),
    NumFor(u8, Option<Ty>, Expr, Expr, Option<Expr>, Vec<Stmt>),
    GenFor(u8, u8, Expr, Vec<Stmt>),
    Repeat(Vec<Stmt>, Expr),
    Do(Vec<Stmt>),
    LocalFunc(u8, Vec<(u8, Option<Ty>)>, Option<Ty>, Vec<Stmt>),
    Return(Vec<Expr>),
    Break,
    Continue,
    TypeAlias(u8, Ty),
    Pcall(Vec<Stmt>),
    Goto(bool),
}

#[derive(Arbitrary, Debug)]
pub struct Program {
    pub rlua: bool,
    pub body: Vec<Stmt>,
    pub ret: Vec<Expr>,
}

impl Program {
    /// A program from raw fuzz bytes.
    pub fn from_bytes(data: &[u8]) -> arbitrary::Result<Program> {
        Program::arbitrary_take_rest(Unstructured::new(data))
    }

    /// The program as source, in the `.rlua` dialect or plain Lua 5.4.
    pub fn render(&self, rlua: bool) -> String {
        let mut r = R { out: String::new(), rlua, loops: 0, depth: 0, labels: 0 };
        r.block(&self.body);
        r.out.push_str("return ");
        r.exprs(&self.ret);
        r.out.push('\n');
        r.out
    }
}

fn pick<'a>(list: &'a [&'a str], i: u8) -> &'a str {
    list.get(usize::from(i) % list.len()).copied().unwrap_or("x")
}

struct R {
    out: String,
    rlua: bool,
    loops: u32,
    depth: u32,
    labels: u32,
}

impl R {
    fn ty(&mut self, t: Ty) {
        let s = match t {
            Ty::Any => "any",
            Ty::Number => "number",
            Ty::Integer => "integer",
            Ty::Str => "string",
            Ty::Boolean => "boolean",
            Ty::Table => "table",
            Ty::OptNumber => "number?",
            Ty::ArrNumber => "{number}",
            Ty::MapStrNum => "{[string]: number}",
            Ty::Alias(i) => ["T0", "T1", "T2"][usize::from(i) % 3],
            Ty::Fun => "(number, ...any) -> (string, any)",
            Ty::Union => "string | number | {x: number?, y: string}",
        };
        self.out.push_str(s);
    }

    fn ann(&mut self, t: Option<Ty>) {
        if self.rlua
            && let Some(t) = t
        {
            self.out.push_str(": ");
            self.ty(t);
        }
    }

    fn name(&mut self, i: u8) {
        self.out.push_str(pick(NAMES, i));
    }

    fn exprs(&mut self, es: &[Expr]) {
        for (i, e) in es.iter().take(MAX_ITEMS).enumerate() {
            if i > 0 {
                self.out.push_str(", ");
            }
            self.expr(e);
        }
    }

    fn params(&mut self, ps: &[(u8, Option<Ty>)], vararg: bool) {
        self.out.push('(');
        let mut seen = Vec::new();
        for (i, t) in ps.iter().take(4) {
            let n = pick(NAMES, *i);
            if seen.contains(&n) {
                continue;
            }
            if !seen.is_empty() {
                self.out.push_str(", ");
            }
            seen.push(n);
            self.out.push_str(n);
            self.ann(*t);
        }
        if vararg {
            if !seen.is_empty() {
                self.out.push_str(", ");
            }
            self.out.push_str("...");
        }
        self.out.push(')');
    }

    fn expr(&mut self, e: &Expr) {
        if self.depth >= MAX_DEPTH {
            self.out.push('1');
            return;
        }
        self.depth += 1;
        match e {
            Expr::Nil => self.out.push_str("nil"),
            Expr::True => self.out.push_str("true"),
            Expr::False => self.out.push_str("false"),
            Expr::Int(i) => {
                let _ = write!(self.out, "({i})");
            }
            Expr::BigInt(i) => {
                // `math.mininteger` has no literal: written as an expression.
                if *i == i64::MIN {
                    self.out.push_str("math.mininteger");
                } else {
                    let _ = write!(self.out, "({i})");
                }
            }
            Expr::Float(f) => {
                if f.is_finite() {
                    let _ = write!(self.out, "({:?})", f64::from(*f));
                } else {
                    self.out.push_str("(0/0)");
                }
            }
            Expr::Str(i) => {
                let _ = write!(self.out, "\"{}\"", pick(STRS, *i));
            }
            Expr::Var(i) => self.name(*i),
            // `...` only where it is valid: every generated function is variadic, as is the chunk.
            Expr::Vararg => self.out.push_str("..."),
            Expr::Bin(a, op, b) => {
                self.out.push('(');
                self.expr(a);
                let s = match op {
                    BinOp::Add => " + ",
                    BinOp::Sub => " - ",
                    BinOp::Mul => " * ",
                    BinOp::Div => " / ",
                    BinOp::IDiv => " // ",
                    BinOp::Mod => " % ",
                    BinOp::Pow => " ^ ",
                    BinOp::Concat => " .. ",
                    BinOp::Eq => " == ",
                    BinOp::Ne => " ~= ",
                    BinOp::Lt => " < ",
                    BinOp::Le => " <= ",
                    BinOp::Gt => " > ",
                    BinOp::And => " and ",
                    BinOp::Or => " or ",
                    BinOp::BAnd => " & ",
                    BinOp::BOr => " | ",
                    BinOp::BXor => " ~ ",
                    BinOp::Shl => " << ",
                    BinOp::Shr => " >> ",
                };
                self.out.push_str(s);
                self.expr(b);
                self.out.push(')');
            }
            Expr::Un(op, a) => {
                self.out.push_str(match op {
                    UnOp::Neg => "(- ",
                    UnOp::Not => "(not ",
                    UnOp::Len => "(# ",
                    UnOp::BNot => "(~ ",
                });
                self.expr(a);
                self.out.push(')');
            }
            Expr::Table(items) => {
                self.out.push('{');
                for (k, v) in items.iter().take(MAX_ITEMS) {
                    if let Some(k) = k {
                        self.out.push('[');
                        self.expr(k);
                        self.out.push_str("] = ");
                    }
                    self.expr(v);
                    self.out.push_str(", ");
                }
                self.out.push('}');
            }
            Expr::Index(t, k) => {
                self.out.push('(');
                self.expr(t);
                self.out.push_str(")[");
                self.expr(k);
                self.out.push(']');
            }
            Expr::Field(t, f) => {
                self.out.push('(');
                self.expr(t);
                let _ = write!(self.out, ").{}", pick(FIELDS, *f));
            }
            Expr::Call(f, args) => {
                self.out.push_str(pick(CALLEES, *f));
                self.out.push('(');
                self.exprs(args);
                self.out.push(')');
            }
            Expr::CallExpr(f, args) => {
                self.out.push('(');
                self.expr(f);
                self.out.push_str(")(");
                self.exprs(args);
                self.out.push(')');
            }
            Expr::Method(o, m, args) => {
                self.out.push('(');
                self.expr(o);
                let _ = write!(self.out, "):{}(", pick(METHODS, *m));
                self.exprs(args);
                self.out.push(')');
            }
            Expr::Func(ps, _, ret, body) => {
                self.out.push_str("(function ");
                self.params(ps, true);
                self.ann(*ret);
                self.out.push('\n');
                let loops = std::mem::replace(&mut self.loops, 0);
                self.block(body);
                self.loops = loops;
                self.out.push_str("end)");
            }
            Expr::Interp(pieces) => {
                if !self.rlua {
                    self.out.push_str("\"interp\"");
                } else {
                    self.out.push('`');
                    for p in pieces.iter().take(MAX_ITEMS) {
                        match p {
                            Piece::Text(i) => {
                                let t = pick(&["a", " ", "\\{", "\\}", "\\n", "x y", "%"], *i);
                                self.out.push_str(t);
                            }
                            Piece::Expr(e) => {
                                self.out.push('{');
                                self.expr(e);
                                self.out.push('}');
                            }
                        }
                    }
                    self.out.push('`');
                }
            }
            Expr::Paren(e) => {
                self.out.push('(');
                self.expr(e);
                self.out.push(')');
            }
        }
        self.depth -= 1;
    }

    fn lval(&mut self, l: &LVal) {
        match l {
            LVal::Var(i) => self.name(*i),
            LVal::Global(i) => {
                let _ = write!(self.out, "G{}", i % 4);
            }
            LVal::Field(t, f) => {
                self.out.push('(');
                self.expr(t);
                let _ = write!(self.out, ").{}", pick(FIELDS, *f));
            }
            LVal::Index(t, k) => {
                self.out.push('(');
                self.expr(t);
                self.out.push_str(")[");
                self.expr(k);
                self.out.push(']');
            }
        }
    }

    fn block(&mut self, stmts: &[Stmt]) {
        if self.depth >= MAX_DEPTH {
            return;
        }
        self.depth += 1;
        for s in stmts.iter().take(MAX_ITEMS * 2) {
            self.stmt(s);
            self.out.push('\n');
        }
        self.depth -= 1;
    }

    fn looped(&mut self, body: &[Stmt]) {
        self.loops += 1;
        self.block(body);
        self.loops -= 1;
    }

    fn stmt(&mut self, s: &Stmt) {
        match s {
            Stmt::Local(names, vals) => {
                self.out.push_str("local ");
                let names: Vec<_> = names.iter().take(4).collect();
                if names.is_empty() {
                    self.out.push('a');
                }
                for (i, (n, t)) in names.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.name(*n);
                    self.ann(*t);
                }
                if !vals.is_empty() {
                    self.out.push_str(" = ");
                    self.exprs(vals);
                }
            }
            Stmt::LocalAttr(n, close, e) => {
                self.out.push_str("local ");
                self.name(*n);
                self.out.push_str(if *close { " <close> = " } else { " <const> = " });
                self.expr(e);
            }
            Stmt::Assign(ls, vals) => {
                let ls: Vec<_> = ls.iter().take(4).collect();
                if ls.is_empty() {
                    self.out.push_str("G0");
                }
                for (i, l) in ls.iter().enumerate() {
                    if i > 0 {
                        self.out.push_str(", ");
                    }
                    self.lval(l);
                }
                self.out.push_str(" = ");
                if vals.is_empty() {
                    self.out.push_str("nil");
                }
                self.exprs(vals);
            }
            Stmt::Compound(l, op, e) => {
                self.lval(l);
                let (rl, plain) = match op {
                    CompOp::Add => (" += ", " + "),
                    CompOp::Sub => (" -= ", " - "),
                    CompOp::Mul => (" *= ", " * "),
                    CompOp::Div => (" /= ", " / "),
                    CompOp::IDiv => (" //= ", " // "),
                    CompOp::Mod => (" %= ", " % "),
                    CompOp::Concat => (" ..= ", " .. "),
                };
                if self.rlua {
                    self.out.push_str(rl);
                } else {
                    // Plain Lua: `x = x op e`.
                    self.out.push_str(" = ");
                    self.lval(l);
                    self.out.push_str(plain);
                }
                self.expr(e);
            }
            Stmt::Call(e) => {
                // A call statement must end in a call: wrap the expression in one.
                self.out.push_str("pcall(function() return ");
                self.expr(e);
                self.out.push_str(" end)");
            }
            Stmt::If(c, a, b) => {
                self.out.push_str("if ");
                self.expr(c);
                self.out.push_str(" then\n");
                self.block(a);
                if let Some(b) = b {
                    self.out.push_str("else\n");
                    self.block(b);
                }
                self.out.push_str("end");
            }
            Stmt::While(c, body) => {
                self.out.push_str("while ");
                self.expr(c);
                self.out.push_str(" do\n");
                self.looped(body);
                self.out.push_str("end");
            }
            Stmt::NumFor(v, t, a, b, step, body) => {
                self.out.push_str("for ");
                self.name(*v);
                self.ann(*t);
                self.out.push_str(" = ");
                self.expr(a);
                self.out.push_str(", ");
                self.expr(b);
                if let Some(s) = step {
                    self.out.push_str(", ");
                    self.expr(s);
                }
                self.out.push_str(" do\n");
                self.looped(body);
                self.out.push_str("end");
            }
            Stmt::GenFor(k, v, e, body) => {
                self.out.push_str("for ");
                self.name(*k);
                self.out.push_str(", ");
                let vn = if pick(NAMES, *v) == pick(NAMES, *k) { "_v" } else { pick(NAMES, *v) };
                self.out.push_str(vn);
                self.out.push_str(" in pairs(");
                self.expr(e);
                self.out.push_str(") do\n");
                self.looped(body);
                self.out.push_str("end");
            }
            Stmt::Repeat(body, c) => {
                self.out.push_str("repeat\n");
                self.looped(body);
                self.out.push_str("until ");
                self.expr(c);
            }
            Stmt::Do(body) => {
                self.out.push_str("do\n");
                self.block(body);
                self.out.push_str("end");
            }
            Stmt::LocalFunc(n, ps, ret, body) => {
                self.out.push_str("local function ");
                self.name(*n);
                self.params(ps, true);
                self.ann(*ret);
                self.out.push('\n');
                let loops = std::mem::replace(&mut self.loops, 0);
                self.block(body);
                self.loops = loops;
                self.out.push_str("end");
            }
            Stmt::Return(es) => {
                self.out.push_str("do return ");
                self.exprs(es);
                self.out.push_str(" end");
            }
            Stmt::Break => {
                if self.loops > 0 {
                    self.out.push_str("do break end");
                }
            }
            Stmt::Continue => {
                if self.loops > 0 && self.rlua {
                    // Its own block: `continue` at the end of a block is always a statement.
                    self.out.push_str("do continue end");
                }
            }
            Stmt::TypeAlias(i, t) => {
                if self.rlua {
                    let _ = write!(self.out, "type T{} = ", i % 3);
                    self.ty(*t);
                }
            }
            Stmt::Pcall(body) => {
                self.out.push_str("pcall(function(...)\n");
                let loops = std::mem::replace(&mut self.loops, 0);
                self.block(body);
                self.loops = loops;
                self.out.push_str("end)");
            }
            Stmt::Goto(back) => {
                // A self-contained label and jump (a backward one is a loop: bounded by fuel).
                self.labels += 1;
                let l = self.labels;
                if *back {
                    let _ = write!(self.out, "do ::L{l}:: if math.random(4) > 1 then goto L{l} end end");
                } else {
                    let _ = write!(self.out, "do goto L{l}; local _ = 1 ::L{l}:: end");
                }
            }
        }
    }
}
