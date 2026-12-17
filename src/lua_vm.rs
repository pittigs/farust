//! Phase 99: sandboxed, deterministic Lua 5.0-dialect bytecode VM for FA map scripts.
//!
//! Designed specifically for Forged Alliance `_script.lua` / `_save.lua` / `_scenario.lua`
//! execution inside the deterministic simulation tick:
//! - Pure Rust, zero external crates, zero `unsafe`, zero `HashMap` (tables use `BTreeMap` so
//!   `pairs`, `next`, and Lua 5.0 `for k, v in tbl` have a total, platform-independent order).
//! - Fully `Clone`-able heap and coroutine threads (`ForkThread` / `WaitSeconds` / `WaitTicks` /
//!   `KillThread`), so `Skirmish::clone` (savegames, replay seeks, snapshots) works out of the box.
//! - Hard sandbox limits: per-tick instruction budget, heap byte & table caps, call-depth limit,
//!   parser depth & source-size limits, and zero OS / filesystem / network / `loadstring` / `debug`
//!   globals. Any error or budget overrun returns `Err(VmError)` without panicking or hanging.
//! - Forged Alliance Lua 5.0 dialect support: `!=`, `continue`, `#` line comments, `+=`/`-=`/
//!   `*=`/`/=`, Lua 5.0 table-iteration `for k, v in tbl do`, Lua 5.0 `arg` varargs + `...`,
//!   `table.getn`, single-string/table calls `f "x"` / `f { ... }`, metatables, and FA
//!   `categories` set-arithmetic (`+`, `-`, `*`).

use std::collections::BTreeMap;
use std::fmt;

/// Maximum input length accepted by the parser (4 MiB; largest community `_save.lua` is ~1.1 MiB).
pub const MAX_SOURCE_BYTES: usize = 4 * 1024 * 1024;
/// Maximum parser / expression nesting depth.
pub const MAX_PARSE_DEPTH: usize = 64;
/// Maximum runtime call-stack frame depth per thread.
pub const MAX_CALL_DEPTH: usize = 128;
/// Maximum runtime value-stack size per thread.
pub const MAX_STACK_SLOTS: usize = 8_192;
/// Maximum metatable lookup chain length.
const MAX_META_DEPTH: usize = 16;
/// Maximum category expression AST depth (prevents exponential blowup in hostile scripts).
const MAX_CAT_DEPTH: usize = 48;
/// Maximum single string length allocated by concatenation / `string.rep` / `string.format`.
pub const MAX_STRING_BYTES: usize = 256 * 1024;
/// Default heap byte cap (64 MiB covers large `_save.lua` tables while bounding untrusted code).
pub const DEFAULT_MAX_HEAP_BYTES: usize = 64 * 1024 * 1024;
/// Default table count cap.
pub const DEFAULT_MAX_TABLES: usize = 250_000;
/// Default instruction budget per sim tick.
pub const DEFAULT_TICK_BUDGET: u64 = 300_000;
/// Default instruction budget for one-time script/save initialization.
pub const DEFAULT_INIT_BUDGET: u64 = 15_000_000;

pub type TableId = u32;
pub type ClosureId = u32;
pub type ProtoId = u32;
pub type UpvalueId = u32;
pub type NativeId = u16;
pub type ThreadId = u32;

/// Sandbox configuration limits.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_heap_bytes: usize,
    pub max_tables: usize,
    pub max_threads: usize,
    pub max_call_depth: usize,
    pub step_budget: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_heap_bytes: DEFAULT_MAX_HEAP_BYTES,
            max_tables: DEFAULT_MAX_TABLES,
            max_threads: 1024,
            max_call_depth: MAX_CALL_DEPTH,
            step_budget: DEFAULT_TICK_BUDGET,
        }
    }
}

/// Errors produced by lexing, compiling, or executing Lua code.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum VmError {
    Parse(String),
    Runtime(String),
    BudgetExceeded,
    MemoryLimit(String),
    StackOverflow,
}

impl fmt::Display for VmError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VmError::Parse(s) => write!(f, "lua parse error: {s}"),
            VmError::Runtime(s) => write!(f, "lua runtime error: {s}"),
            VmError::BudgetExceeded => write!(f, "lua instruction budget exceeded"),
            VmError::MemoryLimit(s) => write!(f, "lua memory limit exceeded: {s}"),
            VmError::StackOverflow => write!(f, "lua call stack overflow"),
        }
    }
}

/// Forged Alliance entity-category expression (`categories.AIR - categories.EXPERIMENTAL`).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CatExpr {
    Atom(String),
    Union(Box<CatExpr>, Box<CatExpr>),
    Diff(Box<CatExpr>, Box<CatExpr>),
    Intersect(Box<CatExpr>, Box<CatExpr>),
}

impl CatExpr {
    pub fn atom(s: &str) -> Self {
        Self::Atom(s.to_ascii_uppercase())
    }

    /// SEB-11: parses an FA blueprint category string (`TargetPriorities` entries like
    /// `'AIR MOBILE -INTELLIGENCE'`): whitespace separates ANDed atoms, a `-` prefix
    /// excludes, commas separate ORed clauses.
    pub fn parse_fa(src: &str) -> Self {
        let mut out: Option<Self> = None;
        for clause in src.split(',') {
            let mut incl: Option<Self> = None;
            let mut excl: Option<Self> = None;
            for tok in clause.split_whitespace() {
                if let Some(neg) = tok.strip_prefix('-') {
                    if neg.is_empty() {
                        continue;
                    }
                    let e = Self::atom(neg);
                    excl = Some(match excl {
                        None => e,
                        Some(p) => Self::Union(Box::new(p), Box::new(e)),
                    });
                } else {
                    let e = Self::atom(tok);
                    incl = Some(match incl {
                        None => e,
                        Some(p) => Self::Intersect(Box::new(p), Box::new(e)),
                    });
                }
            }
            let mut c = incl.unwrap_or_else(|| Self::atom("ALLUNITS"));
            if let Some(x) = excl {
                c = Self::Diff(Box::new(c), Box::new(x));
            }
            out = Some(match out {
                None => c,
                Some(p) => Self::Union(Box::new(p), Box::new(c)),
            });
        }
        out.unwrap_or_else(|| Self::atom("ALLUNITS"))
    }

    pub fn depth(&self) -> usize {
        match self {
            CatExpr::Atom(_) => 1,
            CatExpr::Union(a, b) | CatExpr::Diff(a, b) | CatExpr::Intersect(a, b) => 1 + a.depth().max(b.depth()),
        }
    }

    pub fn matches(&self, cats: &[String]) -> bool {
        match self {
            CatExpr::Atom(a) => a == "ALLUNITS" || cats.iter().any(|c| c.eq_ignore_ascii_case(a)),
            CatExpr::Union(a, b) => a.matches(cats) || b.matches(cats),
            CatExpr::Diff(a, b) => a.matches(cats) && !b.matches(cats),
            CatExpr::Intersect(a, b) => a.matches(cats) && b.matches(cats),
        }
    }

    pub fn matches_with_id(&self, cats: &[String], unit_id: &str) -> bool {
        match self {
            CatExpr::Atom(a) => {
                a == "ALLUNITS" || unit_id.eq_ignore_ascii_case(a) || cats.iter().any(|c| c.eq_ignore_ascii_case(a))
            }
            CatExpr::Union(a, b) => a.matches_with_id(cats, unit_id) || b.matches_with_id(cats, unit_id),
            CatExpr::Diff(a, b) => a.matches_with_id(cats, unit_id) && !b.matches_with_id(cats, unit_id),
            CatExpr::Intersect(a, b) => a.matches_with_id(cats, unit_id) && b.matches_with_id(cats, unit_id),
        }
    }
}

/// Runtime Lua value.
#[derive(Debug, Clone, PartialEq)]
pub enum Val {
    Nil,
    Bool(bool),
    Num(f64),
    Str(String),
    Table(TableId),
    Func(ClosureId),
    Native(NativeId),
    Thread(ThreadId),
    Category(CatExpr),
}

/// Canonical float bits for deterministic hashing and total ordering of non-integer table keys.
#[inline]
pub fn canonical_f64(n: f64) -> f64 {
    if n == 0.0 { 0.0 } else { n }
}

fn float_sort_bits(n: f64) -> u64 {
    let bits = canonical_f64(n).to_bits();
    // IEEE-754 order-preserving key transformation.
    if (bits >> 63) != 0 { !bits } else { bits ^ (1u64 << 63) }
}

impl Val {
    #[inline]
    pub fn num(n: f64) -> Self {
        Val::Num(canonical_f64(n))
    }

    #[inline]
    pub fn is_truthy(&self) -> bool {
        !matches!(self, Val::Nil | Val::Bool(false))
    }

    pub fn type_name(&self) -> &'static str {
        match self {
            Val::Nil => "nil",
            Val::Bool(_) => "boolean",
            Val::Num(_) => "number",
            Val::Str(_) => "string",
            Val::Table(_) => "table",
            Val::Func(_) | Val::Native(_) => "function",
            Val::Thread(_) => "thread",
            Val::Category(_) => "userdata",
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Val::Num(n) => Some(*n),
            Val::Str(s) => s.trim().parse::<f64>().ok(),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        self.as_f64().filter(|n| n.is_finite()).map(|n| n.trunc() as i64)
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Val::Str(s) => Some(s.as_str()),
            _ => None,
        }
    }

    pub fn as_table(&self) -> Option<TableId> {
        match self {
            Val::Table(t) => Some(*t),
            _ => None,
        }
    }

    pub fn lua_eq(&self, other: &Val) -> bool {
        match (self, other) {
            (Val::Nil, Val::Nil) => true,
            (Val::Bool(a), Val::Bool(b)) => a == b,
            (Val::Num(a), Val::Num(b)) => a == b,
            (Val::Str(a), Val::Str(b)) => a == b,
            (Val::Table(a), Val::Table(b)) => a == b,
            (Val::Func(a), Val::Func(b)) => a == b,
            (Val::Native(a), Val::Native(b)) => a == b,
            (Val::Thread(a), Val::Thread(b)) => a == b,
            (Val::Category(a), Val::Category(b)) => a == b,
            _ => false,
        }
    }

    pub fn to_lua_string(&self) -> String {
        match self {
            Val::Nil => "nil".into(),
            Val::Bool(true) => "true".into(),
            Val::Bool(false) => "false".into(),
            Val::Num(n) => fmt_lua_num(*n),
            Val::Str(s) => s.clone(),
            Val::Table(id) => format!("table:{id}"),
            Val::Func(id) => format!("function:{id}"),
            Val::Native(id) => format!("cfunction:{id}"),
            Val::Thread(id) => format!("thread:{id}"),
            Val::Category(_) => "category".into(),
        }
    }

    fn approx_bytes(&self) -> usize {
        match self {
            Val::Str(s) => 24 + s.len(),
            _ => 24,
        }
    }
}

/// Formats a Lua number matching Lua 5.0 conventions (whole numbers without `.0`).
pub fn fmt_lua_num(n: f64) -> String {
    let n = canonical_f64(n);
    if n.is_nan() {
        return "nan".into();
    }
    if n.is_infinite() {
        return if n.is_sign_positive() { "inf".into() } else { "-inf".into() };
    }
    if n.fract() == 0.0 && n.abs() < 9_007_199_254_740_992.0 { format!("{}", n as i64) } else { format!("{n}") }
}

/// Deterministic, totally-ordered Lua table key.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub enum TableKey {
    Int(i64),
    Float(u64),
    Str(String),
    Bool(bool),
    Table(TableId),
    Func(ClosureId),
    Native(NativeId),
    Thread(ThreadId),
}

impl TableKey {
    pub fn from_val(v: &Val) -> Option<Self> {
        match v {
            Val::Nil | Val::Category(_) => None,
            Val::Num(n) => {
                if n.is_nan() {
                    None
                } else if n.fract() == 0.0 && *n >= (i64::MIN as f64) && *n < (i64::MAX as f64) {
                    Some(TableKey::Int(*n as i64))
                } else {
                    Some(TableKey::Float(float_sort_bits(*n)))
                }
            }
            Val::Str(s) => Some(TableKey::Str(s.clone())),
            Val::Bool(b) => Some(TableKey::Bool(*b)),
            Val::Table(id) => Some(TableKey::Table(*id)),
            Val::Func(id) => Some(TableKey::Func(*id)),
            Val::Native(id) => Some(TableKey::Native(*id)),
            Val::Thread(id) => Some(TableKey::Thread(*id)),
        }
    }

    pub fn to_val(&self) -> Val {
        match self {
            TableKey::Int(i) => Val::Num(*i as f64),
            TableKey::Float(bits) => {
                let raw = if (bits >> 63) != 0 { bits ^ (1u64 << 63) } else { !bits };
                Val::Num(f64::from_bits(raw))
            }
            TableKey::Str(s) => Val::Str(s.clone()),
            TableKey::Bool(b) => Val::Bool(*b),
            TableKey::Table(id) => Val::Table(*id),
            TableKey::Func(id) => Val::Func(*id),
            TableKey::Native(id) => Val::Native(*id),
            TableKey::Thread(id) => Val::Thread(*id),
        }
    }

    fn approx_bytes(&self) -> usize {
        match self {
            TableKey::Str(s) => 24 + s.len(),
            _ => 16,
        }
    }
}

/// A deterministic Lua table backed by `BTreeMap`.
#[derive(Debug, Clone, Default)]
pub struct Table {
    pub map: BTreeMap<TableKey, Val>,
    pub metatable: Option<TableId>,
}

impl Table {
    pub fn get_raw(&self, key: &TableKey) -> Val {
        self.map.get(key).cloned().unwrap_or(Val::Nil)
    }

    pub fn get_str(&self, key: &str) -> Val {
        self.map.get(&TableKey::Str(key.to_string())).cloned().unwrap_or(Val::Nil)
    }

    pub fn get_int(&self, key: i64) -> Val {
        self.map.get(&TableKey::Int(key)).cloned().unwrap_or(Val::Nil)
    }

    /// Lua 5.0 `table.getn`: returns explicit numeric `n` field if present, else the count of
    /// consecutive `1..=k` keys.
    pub fn getn(&self) -> i64 {
        if let Some(Val::Num(n)) = self.map.get(&TableKey::Str("n".to_string()))
            && n.is_finite()
            && *n >= 0.0
        {
            return n.trunc() as i64;
        }
        let mut n = 0i64;
        while self.map.contains_key(&TableKey::Int(n + 1)) {
            n += 1;
        }
        n
    }
}

/// Compiled bytecode instruction.
#[derive(Debug, Clone)]
pub enum Op {
    PushNil,
    PushBool(bool),
    PushNum(f64),
    PushStr(u32), // index into Proto::strings
    Pop(u16),
    Dup,

    GetLocal(u16),
    SetLocal(u16),
    /// Allocates a fresh heap upvalue cell initialized with stack top, stored into local slot.
    BoxLocal(u16),
    GetBoxedLocal(u16),
    SetBoxedLocal(u16),
    GetUpval(u16),
    SetUpval(u16),

    GetGlobal(u32), // string constant index
    SetGlobal(u32),

    NewTable,
    GetTable,            // pops key, pops tbl -> pushes tbl[key]
    GetField(u32),       // pops tbl -> pushes tbl[const_str]
    SetTable,            // pops val, pops key, pops tbl (pushes nothing)
    SetField(u32),       // pops val, pops tbl
    InitField(u32),      // pops val, peeks tbl at top -> rawset tbl[str] = val
    InitKeyVal,          // pops val, pops key, peeks tbl at top -> rawset tbl[key] = val
    InitArray(u32),      // pops val, peeks tbl at top -> rawset tbl[idx] = val
    InitArrayMulti(u32), // pops multi results starting at multi_base, rawsets tbl[idx..]
    GetMethod(u32),      // pops obj -> pushes method, pushes obj (for `obj:method(...)`)

    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
    Concat,
    Neg,
    Not,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,

    Jump(i32),
    JumpIfFalse(i32),     // pops cond
    JumpIfFalseKeep(i32), // peeks cond: jumps if falsy (keeps value), else pops
    JumpIfTrueKeep(i32),  // peeks cond: jumps if truthy (keeps value), else pops

    Closure(ProtoId),
    Call {
        argc: u16,
        want: u16,
    }, // want = MULTI_RET means keep all results + set multi_base
    CallMulti {
        fixed: u16,
        want: u16,
    }, // args from (top - fixed) + multi tail
    GetVararg {
        want: u16,
    }, // pushes `...` values from frame.varargs
    Return(u16),      // returns fixed count values from stack top
    ReturnMulti(u16), // returns fixed + multi tail values

    /// Numeric for: slots `base` (var), `base+1` (limit), `base+2` (step).
    /// Prep validates numbers, subtracts step from var, and jumps to the loop test.
    ForNumPrep {
        base: u16,
        jump_to_step: i32,
    },
    /// Adds step to var; if still in bounds, copies var to `loop_var` (boxed or plain) and jumps back.
    ForNumStep {
        base: u16,
        loop_var: u16,
        boxed: bool,
        jump_back: i32,
    },

    /// Generic for: slots `base` (iter), `base+1` (state), `base+2` (ctrl).
    /// Lua 5.0: if `slots[base]` is a table, converts to deterministic table iterator!
    ForInPrep {
        base: u16,
    },
    /// Calls `iter(state, ctrl)` -> stores results into `vars_start..vars_start+nvars`;
    /// if first result is nil, jumps out; else copies first result into `ctrl`.
    ForInStep {
        base: u16,
        vars_start: u16,
        nvars: u16,
        boxed_mask: u32,
        jump_out: i32,
    },
}

/// Sentinel for `want` meaning "keep all returned values and record `multi_base`".
pub const MULTI_RET: u16 = u16::MAX;

/// Describes how an upvalue in a child closure is captured from its immediate parent.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpvalCapture {
    /// Local slot in the parent frame (which holds a boxed `UpvalueId` encoded in `frame.boxes`).
    ParentLocal(u16),
    /// Upvalue index in the parent closure.
    ParentUpval(u16),
}

/// Compiled function prototype.
#[derive(Debug, Clone)]
pub struct Proto {
    pub name: String,
    pub num_params: u16,
    pub is_vararg: bool,
    /// Optional local slot for Lua 5.0 implicit `arg` table (when `is_vararg` is true).
    pub arg_slot: Option<u16>,
    pub num_locals: u16,
    pub boxed_params: Vec<u16>,
    pub captures: Vec<UpvalCapture>,
    pub strings: Vec<String>,
    pub code: Vec<Op>,
}

/// Runtime closure (prototype + captured upvalue cells + module environment table).
#[derive(Debug, Clone)]
pub struct Closure {
    pub proto: ProtoId,
    pub upvalues: Vec<UpvalueId>,
    pub env: TableId,
}

/// One active call frame on a coroutine thread.
#[derive(Debug, Clone)]
pub struct CallFrame {
    pub closure: ClosureId,
    pub pc: usize,
    pub locals_base: usize,
    /// Map from local slot index (relative to frame) to heap `UpvalueId` for captured locals.
    pub boxes: Vec<Option<UpvalueId>>,
    pub varargs: Vec<Val>,
    pub want_results: u16,
    /// If true, runtime errors unwind to this frame and push `(false, msg)` to the caller!
    pub protected: bool,
    /// Pending `ForInStep` continuation when the iterator function is a Lua closure!
    pub for_in_resume: Option<ForInResume>,
}

#[derive(Debug, Clone, Copy)]
pub struct ForInResume {
    pub base: u16,
    pub vars_start: u16,
    pub nvars: u16,
    pub boxed_mask: u32,
    pub jump_out: i32,
}

/// Coroutine thread lifecycle state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThreadState {
    Ready,
    SleepingUntil(u64),
    Dead,
}

/// A resumable coroutine thread (created for `OnPopulate`, `OnStart`, and `ForkThread`).
#[derive(Debug, Clone)]
pub struct Thread {
    pub state: ThreadState,
    pub frames: Vec<CallFrame>,
    pub stack: Vec<Val>,
    /// Start index in `stack` of the most recent multi-return sequence.
    pub multi_base: usize,
    /// When a thread yields inside a native call (`WaitSeconds`/`WaitTicks`), remembers how many
    /// results the caller expects when resuming.
    pub yield_want: Option<u16>,
}

impl Thread {
    fn new() -> Self {
        Self { state: ThreadState::Ready, frames: Vec::new(), stack: Vec::new(), multi_base: 0, yield_want: None }
    }
}

/// Result returned by a native host function.
pub enum NativeResult {
    /// Normal return of 0 or more Lua values.
    Values(Vec<Val>),
    /// Yield the current thread until `sleep_ticks` have elapsed.
    SleepTicks(u64),
    /// Invoke a Lua callable (closure/native/table with `__call`) inside the current thread
    /// without re-entering Rust (used for `pcall` and native-to-Lua callbacks!).
    Call { callee: Val, args: Vec<Val>, protected: bool },
}

/// Outcome of running a thread for one burst.
#[derive(Debug, Clone, PartialEq)]
pub enum ThreadStep {
    /// Thread finished cleanly with return values.
    Finished(Vec<Val>),
    /// Thread yielded via `WaitSeconds` / `WaitTicks` for `ticks` ticks.
    Yielded(u64),
    /// Thread was killed while running.
    Killed,
}

/// Host callback interface invoked when Lua calls a registered native function.
pub trait NativeHost {
    fn call_native(&mut self, vm: &mut LuaVm, id: NativeId, args: Vec<Val>) -> Result<NativeResult, VmError>;
}

/// Built-in VM native IDs (0..64 reserved for core Lua 5.0 stdlib; host APIs start at `HOST_NATIVE_BASE`).
pub const HOST_NATIVE_BASE: NativeId = 64;

const NAT_TYPE: NativeId = 1;
const NAT_TOSTRING: NativeId = 2;
const NAT_TONUMBER: NativeId = 3;
const NAT_PAIRS: NativeId = 4;
const NAT_IPAIRS: NativeId = 5;
const NAT_NEXT: NativeId = 6;
const NAT_IPAIRS_ITER: NativeId = 7;
const NAT_UNPACK: NativeId = 8;
const NAT_SELECT: NativeId = 9;
const NAT_PCALL: NativeId = 10;
const NAT_ERROR: NativeId = 11;
const NAT_ASSERT: NativeId = 12;
const NAT_RAWGET: NativeId = 13;
const NAT_RAWSET: NativeId = 14;
const NAT_RAWEQUAL: NativeId = 15;
const NAT_GETMETATABLE: NativeId = 16;
const NAT_SETMETATABLE: NativeId = 17;
const NAT_GETFENV: NativeId = 18;
const NAT_SETFENV: NativeId = 19;

// table.*
const NAT_TABLE_INSERT: NativeId = 20;
const NAT_TABLE_REMOVE: NativeId = 21;
const NAT_TABLE_GETN: NativeId = 22;
const NAT_TABLE_SETN: NativeId = 23;
const NAT_TABLE_CONCAT: NativeId = 24;
const NAT_TABLE_COPY: NativeId = 25;
const NAT_TABLE_DEEPCOPY: NativeId = 26;
const NAT_TABLE_EMPTY: NativeId = 27;
const NAT_TABLE_GETSIZE: NativeId = 28;
const NAT_TABLE_KEYS: NativeId = 29;
const NAT_TABLE_VALUES: NativeId = 30;
const NAT_TABLE_MERGED: NativeId = 31;
const NAT_TABLE_FIND: NativeId = 32;
const NAT_TABLE_CAT: NativeId = 33;
const NAT_TABLE_MAXN: NativeId = 34;

// string.*
const NAT_STR_LEN: NativeId = 35;
const NAT_STR_SUB: NativeId = 36;
const NAT_STR_LOWER: NativeId = 37;
const NAT_STR_UPPER: NativeId = 38;
const NAT_STR_REP: NativeId = 39;
const NAT_STR_FORMAT: NativeId = 40;
const NAT_STR_FIND: NativeId = 41;
const NAT_STR_BYTE: NativeId = 42;
const NAT_STR_CHAR: NativeId = 43;
const NAT_STR_REVERSE: NativeId = 44;
const NAT_STR_GSUB: NativeId = 45;

// math.*
const NAT_MATH_FLOOR: NativeId = 46;
const NAT_MATH_CEIL: NativeId = 47;
const NAT_MATH_ABS: NativeId = 48;
const NAT_MATH_MIN: NativeId = 49;
const NAT_MATH_MAX: NativeId = 50;
const NAT_MATH_MOD: NativeId = 51;
const NAT_MATH_SQRT: NativeId = 52;
const NAT_MATH_POW: NativeId = 53;
const NAT_MATH_SIN: NativeId = 54;
const NAT_MATH_COS: NativeId = 55;
const NAT_MATH_TAN: NativeId = 56;
const NAT_MATH_RAD: NativeId = 57;
const NAT_MATH_DEG: NativeId = 58;
const NAT_MATH_ATAN: NativeId = 59;
const NAT_MATH_ATAN2: NativeId = 60;
const NAT_MATH_LOG: NativeId = 61;
const NAT_MATH_EXP: NativeId = 62;
const NAT_MATH_RANDOM: NativeId = 63;

/// Complete sandboxed, deterministic, `Clone`-able Lua 5.0 virtual machine.
#[derive(Debug, Clone)]
pub struct LuaVm {
    pub limits: Limits,
    pub globals: TableId,
    pub tables: Vec<Table>,
    pub protos: Vec<Proto>,
    pub closures: Vec<Closure>,
    pub upvalues: Vec<Val>,
    pub threads: Vec<Thread>,
    pub current_thread: Option<ThreadId>,
    pub rng: u64,
    pub heap_bytes: usize,
    pub steps_used: u64,
    pub total_steps: u64,
    free_tables: Vec<TableId>,
    free_closures: Vec<ClosureId>,
    free_upvalues: Vec<UpvalueId>,
    proto_bytes: usize,
}

impl LuaVm {
    pub fn new(seed: u64, limits: Limits) -> Self {
        let mut vm = Self {
            limits,
            globals: 0,
            tables: Vec::new(),
            protos: Vec::new(),
            closures: Vec::new(),
            upvalues: Vec::new(),
            threads: Vec::new(),
            current_thread: None,
            rng: seed ^ 0x9E37_79B9_7F4A_7C15 | 1,
            heap_bytes: 0,
            steps_used: 0,
            total_steps: 0,
            free_tables: Vec::new(),
            free_closures: Vec::new(),
            free_upvalues: Vec::new(),
            proto_bytes: 0,
        };
        let g = vm.alloc_table().expect("globals table");
        vm.globals = g;
        vm.install_stdlib();
        vm
    }

    pub fn live_table_count(&self) -> usize {
        self.tables.len().saturating_sub(self.free_tables.len())
    }

    /// Deterministic mark-and-sweep garbage collector over `tables`, `closures`, and `upvalues`.
    /// Sweeps in ascending index order so free lists and future allocations are bit-identical across runs.
    pub fn collect_garbage(&mut self, extra_roots: &[TableId]) {
        let n_tbl = self.tables.len();
        let n_cls = self.closures.len();
        let n_upv = self.upvalues.len();
        let mut m_tbl = vec![false; n_tbl];
        let mut m_cls = vec![false; n_cls];
        let mut m_upv = vec![false; n_upv];

        let mut q_tbl: Vec<TableId> = Vec::new();
        let mut q_cls: Vec<ClosureId> = Vec::new();
        let mut q_upv: Vec<UpvalueId> = Vec::new();

        let mark_val =
            |v: &Val, m_tbl: &mut [bool], m_cls: &mut [bool], q_tbl: &mut Vec<TableId>, q_cls: &mut Vec<ClosureId>| {
                match v {
                    Val::Table(t) => {
                        let i = *t as usize;
                        if i < m_tbl.len() && !m_tbl[i] {
                            m_tbl[i] = true;
                            q_tbl.push(*t);
                        }
                    }
                    Val::Func(c) => {
                        let i = *c as usize;
                        if i < m_cls.len() && !m_cls[i] {
                            m_cls[i] = true;
                            q_cls.push(*c);
                        }
                    }
                    _ => {}
                }
            };

        // 1. Seed roots: globals, host root tables, and all non-dead coroutine threads.
        if (self.globals as usize) < n_tbl {
            m_tbl[self.globals as usize] = true;
            q_tbl.push(self.globals);
        }
        for &rt in extra_roots {
            let i = rt as usize;
            if i < n_tbl && !m_tbl[i] {
                m_tbl[i] = true;
                q_tbl.push(rt);
            }
        }
        for th in &self.threads {
            if th.state == ThreadState::Dead {
                continue;
            }
            for v in &th.stack {
                mark_val(v, &mut m_tbl, &mut m_cls, &mut q_tbl, &mut q_cls);
            }
            for fr in &th.frames {
                let ci = fr.closure as usize;
                if ci < n_cls && !m_cls[ci] {
                    m_cls[ci] = true;
                    q_cls.push(fr.closure);
                }
                for v in &fr.varargs {
                    mark_val(v, &mut m_tbl, &mut m_cls, &mut q_tbl, &mut q_cls);
                }
                for b in &fr.boxes {
                    if let Some(uv) = *b {
                        let ui = uv as usize;
                        if ui < n_upv && !m_upv[ui] {
                            m_upv[ui] = true;
                            q_upv.push(uv);
                        }
                    }
                }
            }
        }

        // 2. Transitively mark reachable tables, closures, and upvalues.
        while !q_tbl.is_empty() || !q_cls.is_empty() || !q_upv.is_empty() {
            while let Some(tid) = q_tbl.pop() {
                let tbl = &self.tables[tid as usize];
                if let Some(mt) = tbl.metatable {
                    let mi = mt as usize;
                    if mi < n_tbl && !m_tbl[mi] {
                        m_tbl[mi] = true;
                        q_tbl.push(mt);
                    }
                }
                for (k, v) in &tbl.map {
                    if let TableKey::Table(kt) = k {
                        let ki = *kt as usize;
                        if ki < n_tbl && !m_tbl[ki] {
                            m_tbl[ki] = true;
                            q_tbl.push(*kt);
                        }
                    }
                    mark_val(v, &mut m_tbl, &mut m_cls, &mut q_tbl, &mut q_cls);
                }
            }
            while let Some(cid) = q_cls.pop() {
                let cl = &self.closures[cid as usize];
                let ei = cl.env as usize;
                if ei < n_tbl && !m_tbl[ei] {
                    m_tbl[ei] = true;
                    q_tbl.push(cl.env);
                }
                for &uv in &cl.upvalues {
                    let ui = uv as usize;
                    if ui < n_upv && !m_upv[ui] {
                        m_upv[ui] = true;
                        q_upv.push(uv);
                    }
                }
            }
            while let Some(uv) = q_upv.pop() {
                mark_val(&self.upvalues[uv as usize], &mut m_tbl, &mut m_cls, &mut q_tbl, &mut q_cls);
            }
        }

        // 3. Deterministic sweep + exact live heap byte recomputation.
        self.free_tables.clear();
        self.free_closures.clear();
        self.free_upvalues.clear();
        let mut live_bytes = self.proto_bytes;

        for i in (0..n_tbl).rev() {
            if m_tbl[i] {
                let tbl = &self.tables[i];
                live_bytes = live_bytes.saturating_add(64);
                for (k, v) in &tbl.map {
                    live_bytes = live_bytes.saturating_add(k.approx_bytes() + v.approx_bytes());
                }
            } else {
                self.tables[i].map.clear();
                self.tables[i].metatable = None;
                self.free_tables.push(i as TableId);
            }
        }
        for i in (0..n_cls).rev() {
            if m_cls[i] {
                live_bytes = live_bytes.saturating_add(32 + self.closures[i].upvalues.len() * 4);
            } else {
                self.closures[i].upvalues.clear();
                self.free_closures.push(i as ClosureId);
            }
        }
        for i in (0..n_upv).rev() {
            if m_upv[i] {
                live_bytes = live_bytes.saturating_add(self.upvalues[i].approx_bytes());
            } else {
                self.upvalues[i] = Val::Nil;
                self.free_upvalues.push(i as UpvalueId);
            }
        }
        self.heap_bytes = live_bytes;
    }

    /// Deterministic xorshift64* PRNG (never touches OS entropy).
    pub fn next_rng(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x >> 12;
        x ^= x << 25;
        x ^= x >> 27;
        self.rng = x;
        x.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }

    /// Uniform deterministic float in `[0.0, 1.0)`.
    pub fn next_rng_f64(&mut self) -> f64 {
        let bits = self.next_rng() >> 11;
        (bits as f64) * (1.0 / ((1u64 << 53) as f64))
    }

    /// Deterministic integer in `[lo, hi]` inclusive.
    pub fn next_rng_range(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        let span = (hi as i128 - lo as i128 + 1) as u64;
        lo + (self.next_rng() % span) as i64
    }

    fn charge_bytes(&mut self, bytes: usize) -> Result<(), VmError> {
        self.heap_bytes = self.heap_bytes.saturating_add(bytes);
        if self.heap_bytes > self.limits.max_heap_bytes {
            return Err(VmError::MemoryLimit(format!("heap {} > cap {}", self.heap_bytes, self.limits.max_heap_bytes)));
        }
        Ok(())
    }

    pub fn alloc_table(&mut self) -> Result<TableId, VmError> {
        if self.live_table_count() >= self.limits.max_tables {
            return Err(VmError::MemoryLimit(format!("table count exceeded {}", self.limits.max_tables)));
        }
        self.charge_bytes(64)?;
        if let Some(id) = self.free_tables.pop() {
            self.tables[id as usize] = Table::default();
            return Ok(id);
        }
        let id = self.tables.len() as TableId;
        self.tables.push(Table::default());
        Ok(id)
    }

    pub fn alloc_upvalue(&mut self, val: Val) -> Result<UpvalueId, VmError> {
        self.charge_bytes(val.approx_bytes())?;
        if let Some(id) = self.free_upvalues.pop() {
            self.upvalues[id as usize] = val;
            return Ok(id);
        }
        let id = self.upvalues.len() as UpvalueId;
        self.upvalues.push(val);
        Ok(id)
    }

    pub fn alloc_closure(
        &mut self,
        proto: ProtoId,
        upvalues: Vec<UpvalueId>,
        env: TableId,
    ) -> Result<ClosureId, VmError> {
        self.charge_bytes(32 + upvalues.len() * 4)?;
        if let Some(id) = self.free_closures.pop() {
            self.closures[id as usize] = Closure { proto, upvalues, env };
            return Ok(id);
        }
        let id = self.closures.len() as ClosureId;
        self.closures.push(Closure { proto, upvalues, env });
        Ok(id)
    }

    #[allow(dead_code)]
    pub fn set_global(&mut self, name: &str, val: Val) -> Result<(), VmError> {
        self.rawset(self.globals, Val::Str(name.to_string()), val)
    }

    pub fn get_global(&self, name: &str) -> Val {
        self.tables.get(self.globals as usize).map(|t| t.get_str(name)).unwrap_or(Val::Nil)
    }

    pub fn rawget(&self, tid: TableId, key: &Val) -> Val {
        let Some(k) = TableKey::from_val(key) else {
            return Val::Nil;
        };
        self.tables.get(tid as usize).map(|t| t.get_raw(&k)).unwrap_or(Val::Nil)
    }

    pub fn rawset(&mut self, tid: TableId, key: Val, val: Val) -> Result<(), VmError> {
        let Some(k) = TableKey::from_val(&key) else {
            return Ok(());
        };
        let extra = k.approx_bytes() + val.approx_bytes();
        let inserted = if let Some(tbl) = self.tables.get_mut(tid as usize) {
            if matches!(val, Val::Nil) {
                tbl.map.remove(&k);
                false
            } else {
                tbl.map.insert(k, val).is_none()
            }
        } else {
            false
        };
        if inserted {
            self.charge_bytes(extra)?;
        }
        Ok(())
    }

    pub fn rawset_str(&mut self, tid: TableId, key: &str, val: Val) -> Result<(), VmError> {
        self.rawset(tid, Val::Str(key.to_string()), val)
    }

    pub fn rawset_int(&mut self, tid: TableId, key: i64, val: Val) -> Result<(), VmError> {
        self.rawset(tid, Val::Num(key as f64), val)
    }

    pub fn set_metatable(&mut self, tid: TableId, mt: Option<TableId>) {
        if let Some(t) = self.tables.get_mut(tid as usize) {
            t.metatable = mt;
        }
    }

    pub fn get_metatable(&self, tid: TableId) -> Option<TableId> {
        self.tables.get(tid as usize).and_then(|t| t.metatable)
    }

    /// Creates a new module environment table whose `__index` falls back to `_G`.
    pub fn alloc_module_env(&mut self) -> Result<TableId, VmError> {
        let env = self.alloc_table()?;
        let mt = self.alloc_table()?;
        self.rawset_str(mt, "__index", Val::Table(self.globals))?;
        self.set_metatable(env, Some(mt));
        Ok(env)
    }

    /// Table lookup following `__index` table chains (non-function `__index` only; function
    /// `__index` is handled inside the VM dispatch loop so it can call Lua closures).
    pub fn table_get_simple(&self, mut tid: TableId, key: &Val) -> Val {
        let Some(k) = TableKey::from_val(key) else {
            return Val::Nil;
        };
        for _ in 0..MAX_META_DEPTH {
            let Some(tbl) = self.tables.get(tid as usize) else {
                return Val::Nil;
            };
            if let Some(v) = tbl.map.get(&k) {
                return v.clone();
            }
            let Some(mt) = tbl.metatable else {
                return Val::Nil;
            };
            let idx = self.tables.get(mt as usize).map(|m| m.get_str("__index")).unwrap_or(Val::Nil);
            match idx {
                Val::Table(next) => tid = next,
                _ => return Val::Nil,
            }
        }
        Val::Nil
    }

    fn install_stdlib(&mut self) {
        let g = self.globals;
        let _ = self.rawset_str(g, "_G", Val::Table(g));
        let _ = self.rawset_str(g, "_VERSION", Val::Str("Lua 5.0".into()));
        let builtins: &[(&str, NativeId)] = &[
            ("type", NAT_TYPE),
            ("tostring", NAT_TOSTRING),
            ("tonumber", NAT_TONUMBER),
            ("pairs", NAT_PAIRS),
            ("ipairs", NAT_IPAIRS),
            ("next", NAT_NEXT),
            ("unpack", NAT_UNPACK),
            ("select", NAT_SELECT),
            ("pcall", NAT_PCALL),
            ("error", NAT_ERROR),
            ("assert", NAT_ASSERT),
            ("rawget", NAT_RAWGET),
            ("rawset", NAT_RAWSET),
            ("rawequal", NAT_RAWEQUAL),
            ("getmetatable", NAT_GETMETATABLE),
            ("setmetatable", NAT_SETMETATABLE),
            ("getfenv", NAT_GETFENV),
            ("setfenv", NAT_SETFENV),
            ("getn", NAT_TABLE_GETN),
        ];
        for &(name, id) in builtins {
            let _ = self.rawset_str(g, name, Val::Native(id));
        }

        // table library
        let tbl = self.alloc_table().expect("table lib");
        let tbl_fns: &[(&str, NativeId)] = &[
            ("insert", NAT_TABLE_INSERT),
            ("remove", NAT_TABLE_REMOVE),
            ("getn", NAT_TABLE_GETN),
            ("setn", NAT_TABLE_SETN),
            ("maxn", NAT_TABLE_MAXN),
            ("concat", NAT_TABLE_CONCAT),
            ("copy", NAT_TABLE_COPY),
            ("deepcopy", NAT_TABLE_DEEPCOPY),
            ("empty", NAT_TABLE_EMPTY),
            ("getsize", NAT_TABLE_GETSIZE),
            ("keys", NAT_TABLE_KEYS),
            ("values", NAT_TABLE_VALUES),
            ("merged", NAT_TABLE_MERGED),
            ("find", NAT_TABLE_FIND),
            ("cat", NAT_TABLE_CAT),
        ];
        for &(name, id) in tbl_fns {
            let _ = self.rawset_str(tbl, name, Val::Native(id));
        }
        let _ = self.rawset_str(g, "table", Val::Table(tbl));

        // string library
        let st = self.alloc_table().expect("string lib");
        let str_fns: &[(&str, NativeId)] = &[
            ("len", NAT_STR_LEN),
            ("sub", NAT_STR_SUB),
            ("lower", NAT_STR_LOWER),
            ("upper", NAT_STR_UPPER),
            ("rep", NAT_STR_REP),
            ("format", NAT_STR_FORMAT),
            ("find", NAT_STR_FIND),
            ("byte", NAT_STR_BYTE),
            ("char", NAT_STR_CHAR),
            ("reverse", NAT_STR_REVERSE),
            ("gsub", NAT_STR_GSUB),
        ];
        for &(name, id) in str_fns {
            let _ = self.rawset_str(st, name, Val::Native(id));
        }
        let _ = self.rawset_str(g, "string", Val::Table(st));

        // math library
        let mt = self.alloc_table().expect("math lib");
        let math_fns: &[(&str, NativeId)] = &[
            ("floor", NAT_MATH_FLOOR),
            ("ceil", NAT_MATH_CEIL),
            ("abs", NAT_MATH_ABS),
            ("min", NAT_MATH_MIN),
            ("max", NAT_MATH_MAX),
            ("mod", NAT_MATH_MOD),
            ("fmod", NAT_MATH_MOD),
            ("sqrt", NAT_MATH_SQRT),
            ("pow", NAT_MATH_POW),
            ("sin", NAT_MATH_SIN),
            ("cos", NAT_MATH_COS),
            ("tan", NAT_MATH_TAN),
            ("rad", NAT_MATH_RAD),
            ("deg", NAT_MATH_DEG),
            ("atan", NAT_MATH_ATAN),
            ("atan2", NAT_MATH_ATAN2),
            ("log", NAT_MATH_LOG),
            ("exp", NAT_MATH_EXP),
            ("random", NAT_MATH_RANDOM),
        ];
        for &(name, id) in math_fns {
            let _ = self.rawset_str(mt, name, Val::Native(id));
        }
        let _ = self.rawset_str(mt, "pi", Val::Num(std::f64::consts::PI));
        let _ = self.rawset_str(mt, "huge", Val::Num(f64::INFINITY));
        let _ = self.rawset_str(g, "math", Val::Table(mt));

        // Deterministic Lua helpers: `table.sort`, `table.foreach`, `table.foreachi`, `math.randomseed`, `xpcall`.
        let helper_src = r#"
            function math.randomseed(s) end
            function xpcall(f, err)
                local ok, r1, r2, r3, r4 = pcall(f)
                if ok then return true, r1, r2, r3, r4 end
                if err then return false, err(r1) end
                return false, r1
            end
            function table.foreach(t, f)
                for k, v in pairs(t) do
                    local r = f(k, v)
                    if r ~= nil then return r end
                end
            end
            function table.foreachi(t, f)
                for i = 1, table.getn(t) do
                    local r = f(i, t[i])
                    if r ~= nil then return r end
                end
            end
            function table.sort(t, cmp)
                local n = table.getn(t)
                if n <= 1 then return end
                local function less(a, b)
                    if cmp then return cmp(a, b) end
                    return a < b
                end
                -- Deterministic insertion / shell sort (stable enough, O(n log^2 n), zero extra tables)
                local gap = 1
                while gap < n do gap = gap * 3 + 1 end
                while gap > 1 do
                    gap = math.floor(gap / 3)
                    for i = gap + 1, n do
                        local v = t[i]
                        local j = i
                        while j > gap and less(v, t[j - gap]) do
                            t[j] = t[j - gap]
                            j = j - gap
                        end
                        t[j] = v
                    end
                end
            end
        "#;
        let mut noop = NoopHost;
        if let Ok(cl) = self.compile(helper_src, "<stdlib>", g) {
            let _ = self.call_sync(Val::Func(cl), Vec::new(), &mut noop);
        }
    }

    /// Compiles Lua 5.0 source into a top-level closure bound to `env`.
    pub fn compile(&mut self, src: &str, name: &str, env: TableId) -> Result<ClosureId, VmError> {
        if src.len() > MAX_SOURCE_BYTES {
            return Err(VmError::MemoryLimit(format!("script '{}' exceeds {} bytes", name, MAX_SOURCE_BYTES)));
        }
        let tokens = lex(src)?;
        let mut parser = Parser::new(&tokens, &mut self.protos, name);
        let root_proto = parser.parse_chunk()?;
        // Charge memory for compiled protos.
        let mut proto_bytes = 0usize;
        for p in &self.protos[root_proto as usize..] {
            proto_bytes += p.code.len() * 16 + p.strings.iter().map(|s| s.len() + 24).sum::<usize>();
        }
        self.proto_bytes = self.proto_bytes.saturating_add(proto_bytes);
        self.charge_bytes(proto_bytes)?;
        self.alloc_closure(root_proto, Vec::new(), env)
    }

    /// Spawns a new coroutine thread that will call `callee(args...)` when stepped.
    pub fn spawn_thread(&mut self, callee: Val, args: Vec<Val>) -> Result<ThreadId, VmError> {
        let alive = self.threads.iter().filter(|t| t.state != ThreadState::Dead).count();
        if alive >= self.limits.max_threads {
            return Err(VmError::MemoryLimit(format!("live thread limit {} exceeded", self.limits.max_threads)));
        }
        let tid = self.threads.len() as ThreadId;
        let mut th = Thread::new();
        self.push_entry_call(&mut th, callee, args, MULTI_RET, false)?;
        self.threads.push(th);
        Ok(tid)
    }

    /// Kills a coroutine thread by id.
    pub fn kill_thread(&mut self, tid: ThreadId) {
        if let Some(t) = self.threads.get_mut(tid as usize) {
            t.state = ThreadState::Dead;
            t.frames.clear();
            t.stack.clear();
        }
    }

    /// Runs a function synchronously on a temporary thread (returns error if it yields).
    pub fn call_sync(&mut self, callee: Val, args: Vec<Val>, host: &mut dyn NativeHost) -> Result<Vec<Val>, VmError> {
        let tid = self.spawn_thread(callee, args)?;
        match self.step_thread(tid, host)? {
            ThreadStep::Finished(v) => Ok(v),
            ThreadStep::Yielded(_) => {
                self.kill_thread(tid);
                Ok(Vec::new())
            }
            ThreadStep::Killed => Ok(Vec::new()),
        }
    }

    fn push_entry_call(
        &mut self,
        th: &mut Thread,
        callee: Val,
        args: Vec<Val>,
        want_results: u16,
        protected: bool,
    ) -> Result<(), VmError> {
        let cid = match callee {
            Val::Func(c) => c,
            Val::Table(tid) => {
                let call_mm = self
                    .get_metatable(tid)
                    .and_then(|mt| self.tables.get(mt as usize))
                    .map(|m| m.get_str("__call"))
                    .unwrap_or(Val::Nil);
                match call_mm {
                    Val::Func(c) => {
                        let mut new_args = Vec::with_capacity(args.len() + 1);
                        new_args.push(Val::Table(tid));
                        new_args.extend(args);
                        return self.push_entry_call(th, Val::Func(c), new_args, want_results, protected);
                    }
                    _ => return Err(VmError::Runtime("attempt to call a table value".into())),
                }
            }
            Val::Native(_) => {
                // Wrap native call in a tiny 2-op trampoline proto or evaluate directly when stepped:
                // Easier: compile a tiny synthetic closure calling the native directly on stack.
                let proto_id = self.protos.len() as ProtoId;
                let argc = args.len().min(u16::MAX as usize) as u16;
                let mut code = Vec::with_capacity(argc as usize + 3);
                code.push(Op::GetLocal(0));
                for i in 0..argc {
                    code.push(Op::GetLocal(1 + i));
                }
                code.push(Op::Call { argc, want: MULTI_RET });
                code.push(Op::ReturnMulti(0));
                self.protos.push(Proto {
                    name: "<native-entry>".into(),
                    num_params: 1 + argc,
                    is_vararg: false,
                    arg_slot: None,
                    num_locals: 1 + argc,
                    boxed_params: Vec::new(),
                    captures: Vec::new(),
                    strings: Vec::new(),
                    code,
                });
                let cl = self.alloc_closure(proto_id, Vec::new(), self.globals)?;
                let mut all = Vec::with_capacity(args.len() + 1);
                all.push(callee);
                all.extend(args);
                return self.push_entry_call(th, Val::Func(cl), all, want_results, protected);
            }
            other => return Err(VmError::Runtime(format!("attempt to call a {} value", other.type_name()))),
        };
        self.push_closure_frame(th, cid, args, want_results, protected)
    }

    fn push_closure_frame(
        &mut self,
        th: &mut Thread,
        cid: ClosureId,
        args: Vec<Val>,
        want_results: u16,
        protected: bool,
    ) -> Result<(), VmError> {
        if th.frames.len() >= self.limits.max_call_depth {
            return Err(VmError::StackOverflow);
        }
        let proto_id = self.closures.get(cid as usize).ok_or_else(|| VmError::Runtime("invalid closure".into()))?.proto;
        let (num_params, is_vararg, arg_slot, num_locals, boxed_params) = {
            let p = self.protos.get(proto_id as usize).ok_or_else(|| VmError::Runtime("invalid proto".into()))?;
            (p.num_params as usize, p.is_vararg, p.arg_slot, p.num_locals as usize, p.boxed_params.clone())
        };
        let locals_base = th.stack.len();
        if locals_base + num_locals + 64 > MAX_STACK_SLOTS {
            return Err(VmError::StackOverflow);
        }
        // Populate fixed params, padding missing with Nil.
        for i in 0..num_params {
            th.stack.push(args.get(i).cloned().unwrap_or(Val::Nil));
        }
        for _ in num_params..num_locals {
            th.stack.push(Val::Nil);
        }
        let varargs = if is_vararg && args.len() > num_params { args[num_params..].to_vec() } else { Vec::new() };
        // Lua 5.0 implicit `arg` table for vararg functions.
        if let Some(slot) = arg_slot {
            let arg_tbl = self.alloc_table()?;
            for (idx, v) in varargs.iter().enumerate() {
                self.rawset_int(arg_tbl, (idx + 1) as i64, v.clone())?;
            }
            self.rawset_str(arg_tbl, "n", Val::Num(varargs.len() as f64))?;
            th.stack[locals_base + slot as usize] = Val::Table(arg_tbl);
        }
        let mut boxes = vec![None; num_locals];
        for slot in boxed_params {
            let idx = slot as usize;
            if idx < num_locals {
                let v = std::mem::replace(&mut th.stack[locals_base + idx], Val::Nil);
                let uv = self.alloc_upvalue(v)?;
                boxes[idx] = Some(uv);
            }
        }
        th.frames.push(CallFrame {
            closure: cid,
            pc: 0,
            locals_base,
            boxes,
            varargs,
            want_results,
            protected,
            for_in_resume: None,
        });
        Ok(())
    }

    /// Runs `tid` until it finishes, yields (`WaitSeconds`/`WaitTicks`), is killed, or errors.
    pub fn step_thread(&mut self, tid: ThreadId, host: &mut dyn NativeHost) -> Result<ThreadStep, VmError> {
        let Some(th) = self.threads.get_mut(tid as usize) else {
            return Ok(ThreadStep::Killed);
        };
        if th.state == ThreadState::Dead {
            return Ok(ThreadStep::Killed);
        }
        th.state = ThreadState::Ready;
        // Take thread temporarily out of `self.threads` so native calls can inspect/mutate `self`.
        let mut th = std::mem::replace(th, Thread::new());
        let prev_cur = self.current_thread.replace(tid);

        // If resuming from a yield (`WaitSeconds`/`WaitTicks`), push the expected Nil results.
        if let Some(want) = th.yield_want.take() {
            if want == MULTI_RET {
                th.multi_base = th.stack.len();
            } else {
                for _ in 0..want {
                    th.stack.push(Val::Nil);
                }
            }
        }

        let res = self.run_thread_loop(&mut th, host);
        self.current_thread = prev_cur;
        // Check if a native call killed `tid` while running.
        let killed_externally = self.threads.get(tid as usize).is_some_and(|t| t.state == ThreadState::Dead);
        if killed_externally {
            th.state = ThreadState::Dead;
            th.frames.clear();
            th.stack.clear();
            self.threads[tid as usize] = th;
            return Ok(ThreadStep::Killed);
        }
        match &res {
            Ok(ThreadStep::Finished(_)) | Ok(ThreadStep::Killed) | Err(_) => {
                th.state = ThreadState::Dead;
                th.frames.clear();
                th.stack.clear();
            }
            Ok(ThreadStep::Yielded(_)) => {}
        }
        self.threads[tid as usize] = th;
        res
    }

    fn run_thread_loop(&mut self, th: &mut Thread, host: &mut dyn NativeHost) -> Result<ThreadStep, VmError> {
        loop {
            if self.steps_used >= self.limits.step_budget {
                return Err(VmError::BudgetExceeded);
            }
            let Some(frame) = th.frames.last_mut() else {
                return Ok(ThreadStep::Finished(Vec::new()));
            };
            let cid = frame.closure;
            let pc = frame.pc;
            let proto_id = self.closures[cid as usize].proto;
            let op = {
                let code = &self.protos[proto_id as usize].code;
                if pc >= code.len() {
                    Op::Return(0)
                } else {
                    frame.pc += 1;
                    code[pc].clone()
                }
            };
            self.steps_used += 1;
            self.total_steps += 1;

            let step_res = self.exec_op(th, cid, proto_id, op, host);
            match step_res {
                Ok(OpFlow::Continue) => {}
                Ok(OpFlow::Finished(vals)) => return Ok(ThreadStep::Finished(vals)),
                Ok(OpFlow::Yielded(ticks)) => return Ok(ThreadStep::Yielded(ticks)),
                Err(err) => {
                    // Never catch sandbox budget/memory limits inside `pcall`!
                    if matches!(err, VmError::BudgetExceeded | VmError::MemoryLimit(_)) {
                        return Err(err);
                    }
                    // Unwind to nearest `protected` frame (`pcall`).
                    if let Some(pidx) = th.frames.iter().rposition(|f| f.protected) {
                        let pframe = th.frames[pidx].clone();
                        th.frames.truncate(pidx);
                        th.stack.truncate(pframe.locals_base);
                        let msg = match err {
                            VmError::Runtime(s) => s,
                            other => other.to_string(),
                        };
                        self.deliver_results(th, vec![Val::Bool(false), Val::Str(msg)], pframe.want_results);
                    } else {
                        let annotated = match err {
                            VmError::Runtime(msg) => {
                                let proto = &self.protos[proto_id as usize];
                                if !msg.contains("(pc=") {
                                    VmError::Runtime(format!("{}(pc={pc}): {msg}", proto.name))
                                } else {
                                    VmError::Runtime(msg)
                                }
                            }
                            other => other,
                        };
                        return Err(annotated);
                    }
                }
            }
        }
    }

    fn deliver_results(&self, th: &mut Thread, results: Vec<Val>, want: u16) {
        if want == MULTI_RET {
            th.multi_base = th.stack.len();
            th.stack.extend(results);
        } else {
            let w = want as usize;
            for i in 0..w {
                th.stack.push(results.get(i).cloned().unwrap_or(Val::Nil));
            }
        }
    }

    fn exec_op(
        &mut self,
        th: &mut Thread,
        cid: ClosureId,
        proto_id: ProtoId,
        op: Op,
        host: &mut dyn NativeHost,
    ) -> Result<OpFlow, VmError> {
        if th.stack.len() > MAX_STACK_SLOTS {
            return Err(VmError::StackOverflow);
        }
        match op {
            Op::PushNil => th.stack.push(Val::Nil),
            Op::PushBool(b) => th.stack.push(Val::Bool(b)),
            Op::PushNum(n) => th.stack.push(Val::num(n)),
            Op::PushStr(idx) => {
                let s = self.protos[proto_id as usize].strings[idx as usize].clone();
                th.stack.push(Val::Str(s));
            }
            Op::Pop(n) => {
                let new_len = th.stack.len().saturating_sub(n as usize);
                th.stack.truncate(new_len);
            }
            Op::Dup => {
                let v = th.stack.last().cloned().unwrap_or(Val::Nil);
                th.stack.push(v);
            }
            Op::GetLocal(slot) => {
                let idx = th.frames.last().unwrap().locals_base + slot as usize;
                let v = th.stack.get(idx).cloned().unwrap_or(Val::Nil);
                th.stack.push(v);
            }
            Op::SetLocal(slot) => {
                let v = th.stack.pop().unwrap_or(Val::Nil);
                let idx = th.frames.last().unwrap().locals_base + slot as usize;
                if idx < th.stack.len() {
                    th.stack[idx] = v;
                }
            }
            Op::BoxLocal(slot) => {
                let v = th.stack.pop().unwrap_or(Val::Nil);
                let uv = self.alloc_upvalue(v)?;
                let f = th.frames.last_mut().unwrap();
                if (slot as usize) < f.boxes.len() {
                    f.boxes[slot as usize] = Some(uv);
                }
            }
            Op::GetBoxedLocal(slot) => {
                let uv = th.frames.last().unwrap().boxes.get(slot as usize).copied().flatten();
                let v = uv.and_then(|u| self.upvalues.get(u as usize)).cloned().unwrap_or(Val::Nil);
                th.stack.push(v);
            }
            Op::SetBoxedLocal(slot) => {
                let v = th.stack.pop().unwrap_or(Val::Nil);
                let uv = th.frames.last().unwrap().boxes.get(slot as usize).copied().flatten();
                if let Some(u) = uv {
                    self.charge_bytes(v.approx_bytes().saturating_sub(24))?;
                    if let Some(cell) = self.upvalues.get_mut(u as usize) {
                        *cell = v;
                    }
                } else {
                    let uv = self.alloc_upvalue(v)?;
                    let f = th.frames.last_mut().unwrap();
                    if (slot as usize) < f.boxes.len() {
                        f.boxes[slot as usize] = Some(uv);
                    }
                }
            }
            Op::GetUpval(idx) => {
                let uv = self.closures[cid as usize].upvalues.get(idx as usize).copied();
                let v = uv.and_then(|u| self.upvalues.get(u as usize)).cloned().unwrap_or(Val::Nil);
                th.stack.push(v);
            }
            Op::SetUpval(idx) => {
                let v = th.stack.pop().unwrap_or(Val::Nil);
                if let Some(&u) = self.closures[cid as usize].upvalues.get(idx as usize) {
                    self.charge_bytes(v.approx_bytes().saturating_sub(24))?;
                    if let Some(cell) = self.upvalues.get_mut(u as usize) {
                        *cell = v;
                    }
                }
            }
            Op::GetGlobal(sidx) => {
                let name = self.protos[proto_id as usize].strings[sidx as usize].clone();
                let env = self.closures[cid as usize].env;
                return self.index_table_op(th, Val::Table(env), Val::Str(name), host);
            }
            Op::SetGlobal(sidx) => {
                let name = self.protos[proto_id as usize].strings[sidx as usize].clone();
                let val = th.stack.pop().unwrap_or(Val::Nil);
                let env = self.closures[cid as usize].env;
                self.rawset(env, Val::Str(name), val)?;
            }
            Op::NewTable => {
                let tid = self.alloc_table()?;
                th.stack.push(Val::Table(tid));
            }
            Op::GetTable => {
                let key = th.stack.pop().unwrap_or(Val::Nil);
                let tbl = th.stack.pop().unwrap_or(Val::Nil);
                return self.index_table_op(th, tbl, key, host);
            }
            Op::GetField(sidx) => {
                let name = self.protos[proto_id as usize].strings[sidx as usize].clone();
                let tbl = th.stack.pop().unwrap_or(Val::Nil);
                return self.index_table_op(th, tbl, Val::Str(name), host);
            }
            Op::SetTable => {
                let val = th.stack.pop().unwrap_or(Val::Nil);
                let key = th.stack.pop().unwrap_or(Val::Nil);
                let tbl = th.stack.pop().unwrap_or(Val::Nil);
                return self.newindex_table_op(th, tbl, key, val, host);
            }
            Op::SetField(sidx) => {
                let name = self.protos[proto_id as usize].strings[sidx as usize].clone();
                let val = th.stack.pop().unwrap_or(Val::Nil);
                let tbl = th.stack.pop().unwrap_or(Val::Nil);
                return self.newindex_table_op(th, tbl, Val::Str(name), val, host);
            }
            Op::InitField(sidx) => {
                let name = self.protos[proto_id as usize].strings[sidx as usize].clone();
                let val = th.stack.pop().unwrap_or(Val::Nil);
                if let Some(&Val::Table(tid)) = th.stack.last() {
                    self.rawset(tid, Val::Str(name), val)?;
                }
            }
            Op::InitKeyVal => {
                let val = th.stack.pop().unwrap_or(Val::Nil);
                let key = th.stack.pop().unwrap_or(Val::Nil);
                if let Some(&Val::Table(tid)) = th.stack.last() {
                    self.rawset(tid, key, val)?;
                }
            }
            Op::InitArray(idx) => {
                let val = th.stack.pop().unwrap_or(Val::Nil);
                if let Some(&Val::Table(tid)) = th.stack.last() {
                    self.rawset_int(tid, idx as i64, val)?;
                }
            }
            Op::InitArrayMulti(start_idx) => {
                let mb = th.multi_base.min(th.stack.len());
                let vals: Vec<Val> = th.stack.drain(mb..).collect();
                if let Some(&Val::Table(tid)) = th.stack.last() {
                    for (i, v) in vals.into_iter().enumerate() {
                        self.rawset_int(tid, start_idx as i64 + i as i64, v)?;
                    }
                }
            }
            Op::GetMethod(sidx) => {
                let name = self.protos[proto_id as usize].strings[sidx as usize].clone();
                let obj = th.stack.pop().unwrap_or(Val::Nil);
                // Look up method on obj; push (method, obj) for Call.
                let meth = self.lookup_method(&obj, &name)?;
                th.stack.push(meth);
                th.stack.push(obj);
            }
            Op::Add => self.arith_op(th, ArithOp::Add)?,
            Op::Sub => self.arith_op(th, ArithOp::Sub)?,
            Op::Mul => self.arith_op(th, ArithOp::Mul)?,
            Op::Div => self.arith_op(th, ArithOp::Div)?,
            Op::Mod => self.arith_op(th, ArithOp::Mod)?,
            Op::Pow => self.arith_op(th, ArithOp::Pow)?,
            Op::Concat => {
                let b = th.stack.pop().unwrap_or(Val::Nil);
                let a = th.stack.pop().unwrap_or(Val::Nil);
                let sa = match &a {
                    Val::Str(s) => s.clone(),
                    Val::Num(n) => fmt_lua_num(*n),
                    _ => return Err(VmError::Runtime(format!("attempt to concatenate a {} value", a.type_name()))),
                };
                let sb = match &b {
                    Val::Str(s) => s.clone(),
                    Val::Num(n) => fmt_lua_num(*n),
                    _ => return Err(VmError::Runtime(format!("attempt to concatenate a {} value", b.type_name()))),
                };
                if sa.len() + sb.len() > MAX_STRING_BYTES {
                    return Err(VmError::MemoryLimit("string concatenation limit exceeded".into()));
                }
                let mut out = String::with_capacity(sa.len() + sb.len());
                out.push_str(&sa);
                out.push_str(&sb);
                self.charge_bytes(out.len())?;
                th.stack.push(Val::Str(out));
            }
            Op::Neg => {
                let a = th.stack.pop().unwrap_or(Val::Nil);
                let n = a
                    .as_f64()
                    .ok_or_else(|| VmError::Runtime(format!("attempt to negate a {} value", a.type_name())))?;
                th.stack.push(Val::num(-n));
            }
            Op::Not => {
                let a = th.stack.pop().unwrap_or(Val::Nil);
                th.stack.push(Val::Bool(!a.is_truthy()));
            }
            Op::Eq => {
                let b = th.stack.pop().unwrap_or(Val::Nil);
                let a = th.stack.pop().unwrap_or(Val::Nil);
                th.stack.push(Val::Bool(a.lua_eq(&b)));
            }
            Op::Ne => {
                let b = th.stack.pop().unwrap_or(Val::Nil);
                let a = th.stack.pop().unwrap_or(Val::Nil);
                th.stack.push(Val::Bool(!a.lua_eq(&b)));
            }
            Op::Lt => self.cmp_op(th, |a, b| a < b, |a, b| a < b)?,
            Op::Le => self.cmp_op(th, |a, b| a <= b, |a, b| a <= b)?,
            Op::Gt => self.cmp_op(th, |a, b| a > b, |a, b| a > b)?,
            Op::Ge => self.cmp_op(th, |a, b| a >= b, |a, b| a >= b)?,
            Op::Jump(off) => {
                let f = th.frames.last_mut().unwrap();
                f.pc = (f.pc as isize + off as isize) as usize;
            }
            Op::JumpIfFalse(off) => {
                let cond = th.stack.pop().unwrap_or(Val::Nil);
                if !cond.is_truthy() {
                    let f = th.frames.last_mut().unwrap();
                    f.pc = (f.pc as isize + off as isize) as usize;
                }
            }
            Op::JumpIfFalseKeep(off) => {
                let truthy = th.stack.last().is_some_and(Val::is_truthy);
                if !truthy {
                    let f = th.frames.last_mut().unwrap();
                    f.pc = (f.pc as isize + off as isize) as usize;
                } else {
                    th.stack.pop();
                }
            }
            Op::JumpIfTrueKeep(off) => {
                let truthy = th.stack.last().is_some_and(Val::is_truthy);
                if truthy {
                    let f = th.frames.last_mut().unwrap();
                    f.pc = (f.pc as isize + off as isize) as usize;
                } else {
                    th.stack.pop();
                }
            }
            Op::Closure(child_proto) => {
                let captures = self.protos[child_proto as usize].captures.clone();
                let mut uvs = Vec::with_capacity(captures.len());
                for cap in captures {
                    match cap {
                        UpvalCapture::ParentLocal(slot) => {
                            let f = th.frames.last_mut().unwrap();
                            let uv = if let Some(existing) = f.boxes.get(slot as usize).copied().flatten() {
                                existing
                            } else {
                                let idx = f.locals_base + slot as usize;
                                let v = th.stack.get(idx).cloned().unwrap_or(Val::Nil);
                                let new_uv = self.alloc_upvalue(v)?;
                                if (slot as usize) < f.boxes.len() {
                                    f.boxes[slot as usize] = Some(new_uv);
                                }
                                new_uv
                            };
                            uvs.push(uv);
                        }
                        UpvalCapture::ParentUpval(uidx) => {
                            let u = self.closures[cid as usize].upvalues[uidx as usize];
                            uvs.push(u);
                        }
                    }
                }
                let env = self.closures[cid as usize].env;
                let new_cl = self.alloc_closure(child_proto, uvs, env)?;
                th.stack.push(Val::Func(new_cl));
            }
            Op::Call { argc, want } => {
                let n = argc as usize;
                let start = th.stack.len().saturating_sub(n);
                let args: Vec<Val> = th.stack.drain(start..).collect();
                let callee = th.stack.pop().unwrap_or(Val::Nil);
                return self.invoke_value(th, callee, args, want, false, host);
            }
            Op::CallMulti { fixed, want } => {
                let mb = th.multi_base.min(th.stack.len());
                let tail: Vec<Val> = th.stack.drain(mb..).collect();
                let f = fixed as usize;
                let start = th.stack.len().saturating_sub(f);
                let mut args: Vec<Val> = th.stack.drain(start..).collect();
                args.extend(tail);
                let callee = th.stack.pop().unwrap_or(Val::Nil);
                return self.invoke_value(th, callee, args, want, false, host);
            }
            Op::GetVararg { want } => {
                let va = th.frames.last().unwrap().varargs.clone();
                self.deliver_results(th, va, want);
            }
            Op::Return(count) => {
                let n = count as usize;
                let start = th.stack.len().saturating_sub(n);
                let vals: Vec<Val> = th.stack.drain(start..).collect();
                return self.finish_frame(th, vals);
            }
            Op::ReturnMulti(fixed) => {
                let mb = th.multi_base.min(th.stack.len());
                let tail: Vec<Val> = th.stack.drain(mb..).collect();
                let f = fixed as usize;
                let start = th.stack.len().saturating_sub(f);
                let mut vals: Vec<Val> = th.stack.drain(start..).collect();
                vals.extend(tail);
                return self.finish_frame(th, vals);
            }
            Op::ForNumPrep { base, jump_to_step } => {
                let lb = th.frames.last().unwrap().locals_base + base as usize;
                let init = th.stack[lb]
                    .as_f64()
                    .ok_or_else(|| VmError::Runtime("'for' initial value must be a number".into()))?;
                let limit =
                    th.stack[lb + 1].as_f64().ok_or_else(|| VmError::Runtime("'for' limit must be a number".into()))?;
                let step =
                    th.stack[lb + 2].as_f64().ok_or_else(|| VmError::Runtime("'for' step must be a number".into()))?;
                th.stack[lb] = Val::num(init - step);
                th.stack[lb + 1] = Val::num(limit);
                th.stack[lb + 2] = Val::num(step);
                let f = th.frames.last_mut().unwrap();
                f.pc = (f.pc as isize + jump_to_step as isize) as usize;
            }
            Op::ForNumStep { base, loop_var, boxed, jump_back } => {
                let lb = th.frames.last().unwrap().locals_base + base as usize;
                let (Val::Num(cur), Val::Num(limit), Val::Num(step)) =
                    (&th.stack[lb], &th.stack[lb + 1], &th.stack[lb + 2])
                else {
                    return Err(VmError::Runtime("corrupted numeric for state".into()));
                };
                let next = canonical_f64(*cur + *step);
                let cont = if *step >= 0.0 { next <= *limit } else { next >= *limit };
                if cont {
                    th.stack[lb] = Val::Num(next);
                    if boxed {
                        // Fresh upvalue cell per iteration (exact Lua closure-in-loop semantics).
                        let uv = self.alloc_upvalue(Val::Num(next))?;
                        let f = th.frames.last_mut().unwrap();
                        f.boxes[loop_var as usize] = Some(uv);
                    } else {
                        let lv = th.frames.last().unwrap().locals_base + loop_var as usize;
                        th.stack[lv] = Val::Num(next);
                    }
                    let f = th.frames.last_mut().unwrap();
                    f.pc = (f.pc as isize + jump_back as isize) as usize;
                }
            }
            Op::ForInPrep { base } => {
                let lb = th.frames.last().unwrap().locals_base + base as usize;
                // Lua 5.0: `for k, v in table do` implicitly iterates the table deterministically!
                if let Val::Table(tid) = th.stack[lb] {
                    th.stack[lb] = Val::Native(NAT_NEXT);
                    th.stack[lb + 1] = Val::Table(tid);
                    th.stack[lb + 2] = Val::Nil;
                }
            }
            Op::ForInStep { base, vars_start, nvars, boxed_mask, jump_out } => {
                let lb = th.frames.last().unwrap().locals_base + base as usize;
                let iter = th.stack[lb].clone();
                let state = th.stack[lb + 1].clone();
                let ctrl = th.stack[lb + 2].clone();
                match iter {
                    Val::Native(nid) => {
                        let vals = match self.call_native_dispatch(nid, vec![state, ctrl], host)? {
                            NativeResult::Values(v) => v,
                            NativeResult::SleepTicks(_) | NativeResult::Call { .. } => {
                                return Err(VmError::Runtime("iterator cannot yield".into()));
                            }
                        };
                        self.apply_for_in_results(th, base, vars_start, nvars, boxed_mask, jump_out, vals)?;
                    }
                    Val::Func(fcid) => {
                        // Push a Lua call frame; when it finishes, `finish_frame` applies the for-in step!
                        th.frames.last_mut().unwrap().for_in_resume =
                            Some(ForInResume { base, vars_start, nvars, boxed_mask, jump_out });
                        self.push_closure_frame(th, fcid, vec![state, ctrl], nvars, false)?;
                    }
                    Val::Nil => {
                        // Nil iterator: zero iterations (defensive for FA scripts iterating nil tables? Wait:
                        // standard Lua errors on nil iterator, which `pcall` catches).
                        return Err(VmError::Runtime("attempt to iterate over a nil value".into()));
                    }
                    other => {
                        return Err(VmError::Runtime(format!("attempt to iterate over a {} value", other.type_name())));
                    }
                }
            }
        }
        Ok(OpFlow::Continue)
    }

    #[allow(clippy::too_many_arguments)]
    fn apply_for_in_results(
        &mut self,
        th: &mut Thread,
        base: u16,
        vars_start: u16,
        nvars: u16,
        boxed_mask: u32,
        jump_out: i32,
        vals: Vec<Val>,
    ) -> Result<(), VmError> {
        let first = vals.first().cloned().unwrap_or(Val::Nil);
        if matches!(first, Val::Nil) {
            let f = th.frames.last_mut().unwrap();
            f.pc = (f.pc as isize + jump_out as isize) as usize;
        } else {
            let lb = th.frames.last().unwrap().locals_base;
            th.stack[lb + base as usize + 2] = first;
            for i in 0..nvars {
                let v = vals.get(i as usize).cloned().unwrap_or(Val::Nil);
                let slot = vars_start + i;
                if (boxed_mask & (1u32.checked_shl(i as u32).unwrap_or(0))) != 0 {
                    let uv = self.alloc_upvalue(v)?;
                    th.frames.last_mut().unwrap().boxes[slot as usize] = Some(uv);
                } else {
                    th.stack[lb + slot as usize] = v;
                }
            }
        }
        Ok(())
    }

    fn finish_frame(&mut self, th: &mut Thread, vals: Vec<Val>) -> Result<OpFlow, VmError> {
        let frame = th.frames.pop().unwrap();
        th.stack.truncate(frame.locals_base);
        if th.frames.is_empty() {
            return Ok(OpFlow::Finished(vals));
        }
        // Check if parent frame was waiting on a Lua `for ... in` iterator call.
        if let Some(fi) = th.frames.last_mut().unwrap().for_in_resume.take() {
            self.apply_for_in_results(th, fi.base, fi.vars_start, fi.nvars, fi.boxed_mask, fi.jump_out, vals)?;
            return Ok(OpFlow::Continue);
        }
        if frame.protected {
            let mut out = Vec::with_capacity(vals.len() + 1);
            out.push(Val::Bool(true));
            out.extend(vals);
            self.deliver_results(th, out, frame.want_results);
        } else {
            self.deliver_results(th, vals, frame.want_results);
        }
        Ok(OpFlow::Continue)
    }

    fn invoke_value(
        &mut self,
        th: &mut Thread,
        callee: Val,
        args: Vec<Val>,
        want: u16,
        protected: bool,
        host: &mut dyn NativeHost,
    ) -> Result<OpFlow, VmError> {
        match callee {
            Val::Func(fcid) => {
                self.push_closure_frame(th, fcid, args, want, protected)?;
                Ok(OpFlow::Continue)
            }
            Val::Native(nid) => {
                let res = self.call_native_dispatch(nid, args, host);
                match res {
                    Ok(NativeResult::Values(vals)) => {
                        if protected {
                            let mut out = Vec::with_capacity(vals.len() + 1);
                            out.push(Val::Bool(true));
                            out.extend(vals);
                            self.deliver_results(th, out, want);
                        } else {
                            self.deliver_results(th, vals, want);
                        }
                        Ok(OpFlow::Continue)
                    }
                    Ok(NativeResult::SleepTicks(ticks)) => {
                        th.yield_want = Some(want);
                        Ok(OpFlow::Yielded(ticks.max(1)))
                    }
                    Ok(NativeResult::Call { callee: inner, args: iargs, protected: iprot }) => {
                        self.invoke_value(th, inner, iargs, want, protected || iprot, host)
                    }
                    Err(err) if protected && !matches!(err, VmError::BudgetExceeded | VmError::MemoryLimit(_)) => {
                        let msg = match err {
                            VmError::Runtime(s) => s,
                            other => other.to_string(),
                        };
                        self.deliver_results(th, vec![Val::Bool(false), Val::Str(msg)], want);
                        Ok(OpFlow::Continue)
                    }
                    Err(err) => Err(err),
                }
            }
            Val::Table(tid) => {
                let mm = self
                    .get_metatable(tid)
                    .and_then(|mt| self.tables.get(mt as usize))
                    .map(|m| m.get_str("__call"))
                    .unwrap_or(Val::Nil);
                if matches!(mm, Val::Nil) {
                    if protected {
                        self.deliver_results(
                            th,
                            vec![Val::Bool(false), Val::Str("attempt to call a table value".into())],
                            want,
                        );
                        return Ok(OpFlow::Continue);
                    }
                    return Err(VmError::Runtime("attempt to call a table value".into()));
                }
                let mut call_args = Vec::with_capacity(args.len() + 1);
                call_args.push(Val::Table(tid));
                call_args.extend(args);
                self.invoke_value(th, mm, call_args, want, protected, host)
            }
            other => {
                let msg = format!("attempt to call a {} value", other.type_name());
                if protected {
                    self.deliver_results(th, vec![Val::Bool(false), Val::Str(msg)], want);
                    Ok(OpFlow::Continue)
                } else {
                    Err(VmError::Runtime(msg))
                }
            }
        }
    }

    fn lookup_method(&self, obj: &Val, name: &str) -> Result<Val, VmError> {
        match obj {
            Val::Table(tid) => Ok(self.table_get_simple(*tid, &Val::Str(name.to_string()))),
            Val::Str(_) => {
                // Support `str:lower()`, `str:sub(...)`, etc. via global `string` table.
                if let Val::Table(st) = self.get_global("string") {
                    Ok(self.table_get_simple(st, &Val::Str(name.to_string())))
                } else {
                    Ok(Val::Nil)
                }
            }
            other => Err(VmError::Runtime(format!("attempt to index a {} value (method '{name}')", other.type_name()))),
        }
    }

    fn index_table_op(
        &mut self,
        th: &mut Thread,
        obj: Val,
        key: Val,
        host: &mut dyn NativeHost,
    ) -> Result<OpFlow, VmError> {
        match obj {
            Val::Table(mut tid) => {
                let Some(k) = TableKey::from_val(&key) else {
                    th.stack.push(Val::Nil);
                    return Ok(OpFlow::Continue);
                };
                for _ in 0..MAX_META_DEPTH {
                    let Some(tbl) = self.tables.get(tid as usize) else {
                        th.stack.push(Val::Nil);
                        return Ok(OpFlow::Continue);
                    };
                    if let Some(v) = tbl.map.get(&k) {
                        th.stack.push(v.clone());
                        return Ok(OpFlow::Continue);
                    }
                    let Some(mt) = tbl.metatable else {
                        th.stack.push(Val::Nil);
                        return Ok(OpFlow::Continue);
                    };
                    let idx = self.tables.get(mt as usize).map(|m| m.get_str("__index")).unwrap_or(Val::Nil);
                    match idx {
                        Val::Nil => {
                            th.stack.push(Val::Nil);
                            return Ok(OpFlow::Continue);
                        }
                        Val::Table(next) => tid = next,
                        callable @ (Val::Func(_) | Val::Native(_)) => {
                            return self.invoke_value(th, callable, vec![Val::Table(tid), key], 1, false, host);
                        }
                        _ => {
                            th.stack.push(Val::Nil);
                            return Ok(OpFlow::Continue);
                        }
                    }
                }
                Err(VmError::Runtime("loop in __index metatable chain".into()))
            }
            Val::Str(_) => {
                if let Val::Table(st) = self.get_global("string") {
                    th.stack.push(self.table_get_simple(st, &key));
                } else {
                    th.stack.push(Val::Nil);
                }
                Ok(OpFlow::Continue)
            }
            other => Err(VmError::Runtime(format!(
                "attempt to index a {} value (key '{}')",
                other.type_name(),
                key.to_lua_string()
            ))),
        }
    }

    fn newindex_table_op(
        &mut self,
        th: &mut Thread,
        obj: Val,
        key: Val,
        val: Val,
        host: &mut dyn NativeHost,
    ) -> Result<OpFlow, VmError> {
        let Val::Table(mut tid) = obj else {
            return Err(VmError::Runtime(format!("attempt to index a {} value for assignment", obj.type_name())));
        };
        let Some(k) = TableKey::from_val(&key) else {
            return Err(VmError::Runtime("table index is nil or NaN".into()));
        };
        for _ in 0..MAX_META_DEPTH {
            let exists = self.tables.get(tid as usize).is_some_and(|t| t.map.contains_key(&k));
            if exists {
                self.rawset(tid, key, val)?;
                return Ok(OpFlow::Continue);
            }
            let mt = self.get_metatable(tid);
            let ni = mt.and_then(|m| self.tables.get(m as usize)).map(|m| m.get_str("__newindex")).unwrap_or(Val::Nil);
            match ni {
                Val::Nil => {
                    self.rawset(tid, key, val)?;
                    return Ok(OpFlow::Continue);
                }
                Val::Table(next) => tid = next,
                callable @ (Val::Func(_) | Val::Native(_)) => {
                    return self.invoke_value(th, callable, vec![Val::Table(tid), key, val], 0, false, host);
                }
                _ => {
                    self.rawset(tid, key, val)?;
                    return Ok(OpFlow::Continue);
                }
            }
        }
        Err(VmError::Runtime("loop in __newindex metatable chain".into()))
    }

    fn arith_op(&mut self, th: &mut Thread, kind: ArithOp) -> Result<(), VmError> {
        let b = th.stack.pop().unwrap_or(Val::Nil);
        let a = th.stack.pop().unwrap_or(Val::Nil);
        // FA category arithmetic: `categories.AIR + categories.LAND - categories.EXPERIMENTAL`.
        if let (Val::Category(ca), Val::Category(cb)) = (&a, &b) {
            let combined = match kind {
                ArithOp::Add => CatExpr::Union(Box::new(ca.clone()), Box::new(cb.clone())),
                ArithOp::Sub => CatExpr::Diff(Box::new(ca.clone()), Box::new(cb.clone())),
                ArithOp::Mul => CatExpr::Intersect(Box::new(ca.clone()), Box::new(cb.clone())),
                _ => return Err(VmError::Runtime("unsupported arithmetic on category".into())),
            };
            if combined.depth() > MAX_CAT_DEPTH {
                return Err(VmError::MemoryLimit("category expression too deep".into()));
            }
            th.stack.push(Val::Category(combined));
            return Ok(());
        }
        let na = a
            .as_f64()
            .ok_or_else(|| VmError::Runtime(format!("attempt to perform arithmetic on a {} value", a.type_name())))?;
        let nb = b
            .as_f64()
            .ok_or_else(|| VmError::Runtime(format!("attempt to perform arithmetic on a {} value", b.type_name())))?;
        let out = match kind {
            ArithOp::Add => na + nb,
            ArithOp::Sub => na - nb,
            ArithOp::Mul => na * nb,
            ArithOp::Div => na / nb,
            ArithOp::Mod => {
                if nb == 0.0 {
                    f64::NAN
                } else {
                    na - (na / nb).floor() * nb
                }
            }
            // Phase 182: platform-independent maths (`det_math`), never the host libm.
            ArithOp::Pow => crate::det_math::pow(na, nb),
        };
        th.stack.push(Val::num(out));
        Ok(())
    }

    fn cmp_op(
        &self,
        th: &mut Thread,
        f_num: impl FnOnce(f64, f64) -> bool,
        f_str: impl FnOnce(&str, &str) -> bool,
    ) -> Result<(), VmError> {
        let b = th.stack.pop().unwrap_or(Val::Nil);
        let a = th.stack.pop().unwrap_or(Val::Nil);
        let res = match (&a, &b) {
            (Val::Num(x), Val::Num(y)) => f_num(*x, *y),
            (Val::Str(x), Val::Str(y)) => f_str(x, y),
            _ => {
                return Err(VmError::Runtime(format!("attempt to compare {} with {}", a.type_name(), b.type_name())));
            }
        };
        th.stack.push(Val::Bool(res));
        Ok(())
    }

    fn call_native_dispatch(
        &mut self,
        id: NativeId,
        args: Vec<Val>,
        host: &mut dyn NativeHost,
    ) -> Result<NativeResult, VmError> {
        if id >= HOST_NATIVE_BASE {
            return host.call_native(self, id, args);
        }
        let a0 = args.first().cloned().unwrap_or(Val::Nil);
        let a1 = args.get(1).cloned().unwrap_or(Val::Nil);
        let a2 = args.get(2).cloned().unwrap_or(Val::Nil);
        match id {
            NAT_TYPE => Ok(NativeResult::Values(vec![Val::Str(a0.type_name().into())])),
            NAT_TOSTRING => Ok(NativeResult::Values(vec![Val::Str(a0.to_lua_string())])),
            NAT_TONUMBER => {
                let out = if let Some(base) = a1.as_i64() {
                    if let Val::Str(s) = &a0 {
                        if (2..=36).contains(&base) {
                            i64::from_str_radix(s.trim(), base as u32).map(|v| Val::num(v as f64)).unwrap_or(Val::Nil)
                        } else {
                            Val::Nil
                        }
                    } else {
                        Val::Nil
                    }
                } else {
                    match &a0 {
                        Val::Num(n) => Val::num(*n),
                        Val::Str(s) => {
                            let st = s.trim();
                            if let Some(hex) = st.strip_prefix("0x").or_else(|| st.strip_prefix("0X")) {
                                u64::from_str_radix(hex, 16).map(|v| Val::num(v as f64)).unwrap_or(Val::Nil)
                            } else {
                                st.parse::<f64>().map(Val::num).unwrap_or(Val::Nil)
                            }
                        }
                        _ => Val::Nil,
                    }
                };
                Ok(NativeResult::Values(vec![out]))
            }
            NAT_PAIRS => Ok(NativeResult::Values(vec![Val::Native(NAT_NEXT), a0, Val::Nil])),
            NAT_IPAIRS => Ok(NativeResult::Values(vec![Val::Native(NAT_IPAIRS_ITER), a0, Val::num(0.0)])),
            NAT_NEXT => {
                let Val::Table(tid) = a0 else {
                    return Err(VmError::Runtime("bad argument #1 to 'next' (table expected)".into()));
                };
                let Some(tbl) = self.tables.get(tid as usize) else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let next_pair = if matches!(a1, Val::Nil) {
                    tbl.map.iter().next()
                } else if let Some(k) = TableKey::from_val(&a1) {
                    use std::ops::Bound;
                    tbl.map.range((Bound::Excluded(k), Bound::Unbounded)).next()
                } else {
                    None
                };
                match next_pair {
                    Some((k, v)) => Ok(NativeResult::Values(vec![k.to_val(), v.clone()])),
                    None => Ok(NativeResult::Values(vec![Val::Nil])),
                }
            }
            NAT_IPAIRS_ITER => {
                let Val::Table(tid) = a0 else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let i = a1.as_i64().unwrap_or(0) + 1;
                let v = self.tables.get(tid as usize).map(|t| t.get_int(i)).unwrap_or(Val::Nil);
                if matches!(v, Val::Nil) {
                    Ok(NativeResult::Values(vec![Val::Nil]))
                } else {
                    Ok(NativeResult::Values(vec![Val::num(i as f64), v]))
                }
            }
            NAT_UNPACK => {
                let Val::Table(tid) = a0 else {
                    return Ok(NativeResult::Values(Vec::new()));
                };
                let start = a1.as_i64().unwrap_or(1);
                let end = a2.as_i64().unwrap_or_else(|| self.tables.get(tid as usize).map_or(0, Table::getn));
                if end < start {
                    return Ok(NativeResult::Values(Vec::new()));
                }
                let count = (end - start + 1).min(1024) as usize;
                let mut out = Vec::with_capacity(count);
                if let Some(tbl) = self.tables.get(tid as usize) {
                    for i in 0..count {
                        out.push(tbl.get_int(start + i as i64));
                    }
                }
                Ok(NativeResult::Values(out))
            }
            NAT_SELECT => {
                if matches!(&a0, Val::Str(s) if s == "#") {
                    Ok(NativeResult::Values(vec![Val::num((args.len().saturating_sub(1)) as f64)]))
                } else {
                    let idx = a0.as_i64().unwrap_or(1);
                    let rest = &args[1.min(args.len())..];
                    let pos =
                        if idx < 0 { (rest.len() as i64 + idx).max(0) as usize } else { (idx - 1).max(0) as usize };
                    Ok(NativeResult::Values(rest.get(pos..).unwrap_or(&[]).to_vec()))
                }
            }
            NAT_PCALL => {
                let callee = args.first().cloned().unwrap_or(Val::Nil);
                let rest = if args.len() > 1 { args[1..].to_vec() } else { Vec::new() };
                Ok(NativeResult::Call { callee, args: rest, protected: true })
            }
            NAT_ERROR => Err(VmError::Runtime(a0.to_lua_string())),
            NAT_ASSERT => {
                if a0.is_truthy() {
                    Ok(NativeResult::Values(args))
                } else {
                    let msg = if matches!(a1, Val::Nil) { "assertion failed!".into() } else { a1.to_lua_string() };
                    Err(VmError::Runtime(msg))
                }
            }
            NAT_RAWGET => {
                let out = a0.as_table().map(|t| self.rawget(t, &a1)).unwrap_or(Val::Nil);
                Ok(NativeResult::Values(vec![out]))
            }
            NAT_RAWSET => {
                if let Some(t) = a0.as_table() {
                    self.rawset(t, a1, a2)?;
                }
                Ok(NativeResult::Values(vec![a0]))
            }
            NAT_RAWEQUAL => Ok(NativeResult::Values(vec![Val::Bool(a0.lua_eq(&a1))])),
            NAT_GETMETATABLE => {
                let out = a0.as_table().and_then(|t| self.get_metatable(t)).map(Val::Table).unwrap_or(Val::Nil);
                Ok(NativeResult::Values(vec![out]))
            }
            NAT_SETMETATABLE => {
                if let Some(t) = a0.as_table() {
                    self.set_metatable(t, a1.as_table());
                }
                Ok(NativeResult::Values(vec![a0]))
            }
            NAT_GETFENV => {
                let out = match a0 {
                    Val::Func(c) => {
                        self.closures.get(c as usize).map(|cl| Val::Table(cl.env)).unwrap_or(Val::Table(self.globals))
                    }
                    _ => Val::Table(self.globals),
                };
                Ok(NativeResult::Values(vec![out]))
            }
            NAT_SETFENV => {
                if let (Val::Func(c), Val::Table(env)) = (&a0, &a1)
                    && let Some(cl) = self.closures.get_mut(*c as usize)
                {
                    cl.env = *env;
                }
                Ok(NativeResult::Values(vec![a0]))
            }
            // table.*
            NAT_TABLE_INSERT => {
                let Some(tid) = a0.as_table() else {
                    return Err(VmError::Runtime("table.insert expects a table".into()));
                };
                let n = self.tables[tid as usize].getn();
                let (pos, val) = if args.len() >= 3 { (a1.as_i64().unwrap_or(n + 1), a2) } else { (n + 1, a1) };
                if pos <= n {
                    for i in (pos..=n).rev() {
                        let v = self.tables[tid as usize].get_int(i);
                        self.rawset_int(tid, i + 1, v)?;
                    }
                }
                self.rawset_int(tid, pos, val)?;
                // Update explicit `n` only if it was already set.
                if self.tables[tid as usize].map.contains_key(&TableKey::Str("n".to_string())) {
                    self.rawset_str(tid, "n", Val::num((n + 1) as f64))?;
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            NAT_TABLE_REMOVE => {
                let Some(tid) = a0.as_table() else {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                };
                let n = self.tables[tid as usize].getn();
                if n == 0 {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                }
                let pos = a1.as_i64().unwrap_or(n);
                if pos < 1 || pos > n {
                    return Ok(NativeResult::Values(vec![Val::Nil]));
                }
                let removed = self.tables[tid as usize].get_int(pos);
                for i in pos..n {
                    let v = self.tables[tid as usize].get_int(i + 1);
                    self.rawset_int(tid, i, v)?;
                }
                self.rawset_int(tid, n, Val::Nil)?;
                if self.tables[tid as usize].map.contains_key(&TableKey::Str("n".to_string())) {
                    self.rawset_str(tid, "n", Val::num((n - 1) as f64))?;
                }
                Ok(NativeResult::Values(vec![removed]))
            }
            NAT_TABLE_GETN => {
                let n = a0.as_table().and_then(|t| self.tables.get(t as usize)).map_or(0, Table::getn);
                Ok(NativeResult::Values(vec![Val::num(n as f64)]))
            }
            NAT_TABLE_SETN => {
                if let (Some(t), Some(n)) = (a0.as_table(), a1.as_i64()) {
                    self.rawset_str(t, "n", Val::num(n as f64))?;
                }
                Ok(NativeResult::Values(Vec::new()))
            }
            NAT_TABLE_MAXN => {
                let max = a0
                    .as_table()
                    .and_then(|t| self.tables.get(t as usize))
                    .map(|tbl| {
                        tbl.map
                            .keys()
                            .filter_map(|k| match k {
                                TableKey::Int(i) if *i > 0 => Some(*i),
                                _ => None,
                            })
                            .max()
                            .unwrap_or(0)
                    })
                    .unwrap_or(0);
                Ok(NativeResult::Values(vec![Val::num(max as f64)]))
            }
            NAT_TABLE_CONCAT => {
                let Some(tid) = a0.as_table() else {
                    return Ok(NativeResult::Values(vec![Val::Str(String::new())]));
                };
                let sep = a1.as_str().unwrap_or("");
                let start = a2.as_i64().unwrap_or(1);
                let end = args.get(3).and_then(Val::as_i64).unwrap_or_else(|| self.tables[tid as usize].getn());
                let mut out = String::new();
                for i in start..=end {
                    if i > start {
                        out.push_str(sep);
                    }
                    let v = self.tables[tid as usize].get_int(i);
                    out.push_str(&v.to_lua_string());
                    if out.len() > MAX_STRING_BYTES {
                        return Err(VmError::MemoryLimit("table.concat limit exceeded".into()));
                    }
                }
                self.charge_bytes(out.len())?;
                Ok(NativeResult::Values(vec![Val::Str(out)]))
            }
            NAT_TABLE_COPY => {
                let out = self.copy_table_val(&a0, false, 0)?;
                Ok(NativeResult::Values(vec![out]))
            }
            NAT_TABLE_DEEPCOPY => {
                let out = self.copy_table_val(&a0, true, 0)?;
                Ok(NativeResult::Values(vec![out]))
            }
            NAT_TABLE_EMPTY => {
                let empty = a0.as_table().and_then(|t| self.tables.get(t as usize)).is_none_or(|t| t.map.is_empty());
                Ok(NativeResult::Values(vec![Val::Bool(empty)]))
            }
            NAT_TABLE_GETSIZE => {
                let sz = a0.as_table().and_then(|t| self.tables.get(t as usize)).map_or(0, |t| t.map.len());
                Ok(NativeResult::Values(vec![Val::num(sz as f64)]))
            }
            NAT_TABLE_KEYS => {
                let out = self.alloc_table()?;
                if let Some(tid) = a0.as_table() {
                    let keys: Vec<Val> = self.tables[tid as usize].map.keys().map(TableKey::to_val).collect();
                    for (i, k) in keys.into_iter().enumerate() {
                        self.rawset_int(out, (i + 1) as i64, k)?;
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            NAT_TABLE_VALUES => {
                let out = self.alloc_table()?;
                if let Some(tid) = a0.as_table() {
                    let vals: Vec<Val> = self.tables[tid as usize].map.values().cloned().collect();
                    for (i, v) in vals.into_iter().enumerate() {
                        self.rawset_int(out, (i + 1) as i64, v)?;
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            NAT_TABLE_MERGED => {
                let out = self.alloc_table()?;
                for arg in [&a0, &a1] {
                    if let Some(tid) = arg.as_table() {
                        let pairs: Vec<(Val, Val)> =
                            self.tables[tid as usize].map.iter().map(|(k, v)| (k.to_val(), v.clone())).collect();
                        for (k, v) in pairs {
                            self.rawset(out, k, v)?;
                        }
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            NAT_TABLE_FIND => {
                let mut found = Val::Nil;
                if let Some(tid) = a0.as_table() {
                    for (k, v) in &self.tables[tid as usize].map {
                        if v.lua_eq(&a1) {
                            found = k.to_val();
                            break;
                        }
                    }
                }
                Ok(NativeResult::Values(vec![found]))
            }
            NAT_TABLE_CAT => {
                let out = self.alloc_table()?;
                let mut idx = 1i64;
                for arg in &args {
                    if let Some(tid) = arg.as_table() {
                        let vals: Vec<Val> = self.tables[tid as usize].map.values().cloned().collect();
                        for v in vals {
                            self.rawset_int(out, idx, v)?;
                            idx += 1;
                        }
                    }
                }
                Ok(NativeResult::Values(vec![Val::Table(out)]))
            }
            // string.*
            NAT_STR_LEN => {
                let s = a0.to_lua_string();
                Ok(NativeResult::Values(vec![Val::num(s.len() as f64)]))
            }
            NAT_STR_SUB => {
                let s = a0.to_lua_string();
                let bytes = s.as_bytes();
                let len = bytes.len() as i64;
                let mut i = a1.as_i64().unwrap_or(1);
                let mut j = a2.as_i64().unwrap_or(len);
                if i < 0 {
                    i += len + 1;
                }
                if j < 0 {
                    j += len + 1;
                }
                let start = (i - 1).max(0) as usize;
                let end = j.min(len).max(0) as usize;
                let out = if start >= end || start >= bytes.len() {
                    String::new()
                } else {
                    String::from_utf8_lossy(&bytes[start..end]).into_owned()
                };
                Ok(NativeResult::Values(vec![Val::Str(out)]))
            }
            NAT_STR_LOWER => Ok(NativeResult::Values(vec![Val::Str(a0.to_lua_string().to_ascii_lowercase())])),
            NAT_STR_UPPER => Ok(NativeResult::Values(vec![Val::Str(a0.to_lua_string().to_ascii_uppercase())])),
            NAT_STR_REP => {
                let s = a0.to_lua_string();
                let n = a1.as_i64().unwrap_or(0).max(0) as usize;
                if s.len().saturating_mul(n) > MAX_STRING_BYTES {
                    return Err(VmError::MemoryLimit("string.rep limit exceeded".into()));
                }
                let out = s.repeat(n);
                self.charge_bytes(out.len())?;
                Ok(NativeResult::Values(vec![Val::Str(out)]))
            }
            NAT_STR_FORMAT => {
                let fmt_str = a0.to_lua_string();
                let out = lua_string_format(&fmt_str, &args[1.min(args.len())..])?;
                self.charge_bytes(out.len())?;
                Ok(NativeResult::Values(vec![Val::Str(out)]))
            }
            NAT_STR_FIND => {
                let s = a0.to_lua_string();
                let pat = a1.to_lua_string();
                let init = a2.as_i64().unwrap_or(1);
                let plain = args.get(3).is_some_and(Val::is_truthy);
                let res = lua_string_find(&s, &pat, init, plain);
                Ok(NativeResult::Values(res))
            }
            NAT_STR_BYTE => {
                let s = a0.to_lua_string();
                let bytes = s.as_bytes();
                let len = bytes.len() as i64;
                let mut i = a1.as_i64().unwrap_or(1);
                let mut j = a2.as_i64().unwrap_or(i);
                if i < 0 {
                    i += len + 1;
                }
                if j < 0 {
                    j += len + 1;
                }
                let start = (i - 1).max(0) as usize;
                let end = j.min(len).max(0) as usize;
                let mut out = Vec::new();
                if start < end && start < bytes.len() {
                    for &b in &bytes[start..end.min(start + 256)] {
                        out.push(Val::num(b as f64));
                    }
                }
                Ok(NativeResult::Values(out))
            }
            NAT_STR_CHAR => {
                let mut out = Vec::with_capacity(args.len());
                for v in &args {
                    out.push((v.as_i64().unwrap_or(0) & 0xFF) as u8);
                }
                Ok(NativeResult::Values(vec![Val::Str(String::from_utf8_lossy(&out).into_owned())]))
            }
            NAT_STR_REVERSE => {
                let s = a0.to_lua_string();
                let rev: String = s.chars().rev().collect();
                Ok(NativeResult::Values(vec![Val::Str(rev)]))
            }
            NAT_STR_GSUB => {
                let s = a0.to_lua_string();
                let pat = a1.to_lua_string();
                let repl = a2.to_lua_string();
                let limit = args.get(3).and_then(Val::as_i64).map(|n| n.max(0) as usize);
                let (out, count) = lua_string_gsub(&s, &pat, &repl, limit)?;
                self.charge_bytes(out.len())?;
                Ok(NativeResult::Values(vec![Val::Str(out), Val::num(count as f64)]))
            }
            // math.*
            NAT_MATH_FLOOR => Ok(NativeResult::Values(vec![Val::num(a0.as_f64().unwrap_or(0.0).floor())])),
            NAT_MATH_CEIL => Ok(NativeResult::Values(vec![Val::num(a0.as_f64().unwrap_or(0.0).ceil())])),
            NAT_MATH_ABS => Ok(NativeResult::Values(vec![Val::num(a0.as_f64().unwrap_or(0.0).abs())])),
            NAT_MATH_MIN => {
                let mut m = a0.as_f64().unwrap_or(0.0);
                for v in args.iter().skip(1) {
                    if let Some(n) = v.as_f64()
                        && n < m
                    {
                        m = n;
                    }
                }
                Ok(NativeResult::Values(vec![Val::num(m)]))
            }
            NAT_MATH_MAX => {
                let mut m = a0.as_f64().unwrap_or(0.0);
                for v in args.iter().skip(1) {
                    if let Some(n) = v.as_f64()
                        && n > m
                    {
                        m = n;
                    }
                }
                Ok(NativeResult::Values(vec![Val::num(m)]))
            }
            NAT_MATH_MOD => {
                let x = a0.as_f64().unwrap_or(0.0);
                let y = a1.as_f64().unwrap_or(1.0);
                let r = if y == 0.0 { f64::NAN } else { x % y };
                Ok(NativeResult::Values(vec![Val::num(r)]))
            }
            NAT_MATH_SQRT => Ok(NativeResult::Values(vec![Val::num(a0.as_f64().unwrap_or(0.0).sqrt())])),
            NAT_MATH_POW => {
                let (x, y) = (a0.as_f64().unwrap_or(0.0), a1.as_f64().unwrap_or(1.0));
                Ok(NativeResult::Values(vec![Val::num(crate::det_math::pow(x, y))]))
            }
            // Phase 182: sim-side maths must not depend on the platform C library (`det_math`).
            NAT_MATH_SIN => Ok(NativeResult::Values(vec![Val::num(crate::det_math::sin(a0.as_f64().unwrap_or(0.0)))])),
            NAT_MATH_COS => Ok(NativeResult::Values(vec![Val::num(crate::det_math::cos(a0.as_f64().unwrap_or(0.0)))])),
            NAT_MATH_TAN => Ok(NativeResult::Values(vec![Val::num(crate::det_math::tan(a0.as_f64().unwrap_or(0.0)))])),
            NAT_MATH_RAD => Ok(NativeResult::Values(vec![Val::num(a0.as_f64().unwrap_or(0.0).to_radians())])),
            NAT_MATH_DEG => Ok(NativeResult::Values(vec![Val::num(a0.as_f64().unwrap_or(0.0).to_degrees())])),
            NAT_MATH_ATAN => {
                Ok(NativeResult::Values(vec![Val::num(crate::det_math::atan(a0.as_f64().unwrap_or(0.0)))]))
            }
            NAT_MATH_ATAN2 => {
                let (y, x) = (a0.as_f64().unwrap_or(0.0), a1.as_f64().unwrap_or(1.0));
                Ok(NativeResult::Values(vec![Val::num(crate::det_math::atan2(y, x))]))
            }
            NAT_MATH_LOG => Ok(NativeResult::Values(vec![Val::num(crate::det_math::ln(a0.as_f64().unwrap_or(1.0)))])),
            NAT_MATH_EXP => Ok(NativeResult::Values(vec![Val::num(crate::det_math::exp(a0.as_f64().unwrap_or(0.0)))])),
            NAT_MATH_RANDOM => {
                let v = match args.len() {
                    0 => Val::num(self.next_rng_f64()),
                    1 => {
                        let hi = a0.as_i64().unwrap_or(1).max(1);
                        Val::num(self.next_rng_range(1, hi) as f64)
                    }
                    _ => {
                        let lo = a0.as_i64().unwrap_or(1);
                        let hi = a1.as_i64().unwrap_or(lo);
                        Val::num(self.next_rng_range(lo, hi) as f64)
                    }
                };
                Ok(NativeResult::Values(vec![v]))
            }
            _ => Ok(NativeResult::Values(vec![Val::Nil])),
        }
    }

    fn copy_table_val(&mut self, v: &Val, deep: bool, depth: usize) -> Result<Val, VmError> {
        let Val::Table(tid) = *v else {
            return Ok(v.clone());
        };
        if depth > 32 {
            return Ok(Val::Table(tid));
        }
        let pairs: Vec<(Val, Val)> =
            self.tables[tid as usize].map.iter().map(|(k, v)| (k.to_val(), v.clone())).collect();
        let mt = self.tables[tid as usize].metatable;
        let out = self.alloc_table()?;
        self.set_metatable(out, mt);
        for (k, val) in pairs {
            let val2 = if deep { self.copy_table_val(&val, true, depth + 1)? } else { val };
            self.rawset(out, k, val2)?;
        }
        Ok(Val::Table(out))
    }

    /// Deterministic FNV-1a 64 digest of the VM runtime state (RNG, threads, live step count).
    pub fn digest(&self) -> u64 {
        let mut h: u64 = 0xCBF2_9CE4_8422_2325;
        let mix = |h: &mut u64, bytes: &[u8]| {
            for &b in bytes {
                *h ^= u64::from(b);
                *h = h.wrapping_mul(0x0000_0100_0000_01B3);
            }
        };
        mix(&mut h, b"LUA50VM1");
        mix(&mut h, &self.rng.to_le_bytes());
        mix(&mut h, &self.total_steps.to_le_bytes());
        mix(&mut h, &(self.tables.len() as u64).to_le_bytes());
        mix(&mut h, &(self.threads.len() as u64).to_le_bytes());
        for t in &self.threads {
            let tag = match t.state {
                ThreadState::Ready => 1u8,
                ThreadState::SleepingUntil(_) => 2u8,
                ThreadState::Dead => 0u8,
            };
            mix(&mut h, &[tag]);
            if let ThreadState::SleepingUntil(w) = t.state {
                mix(&mut h, &w.to_le_bytes());
            }
            mix(&mut h, &(t.frames.len() as u32).to_le_bytes());
            if let Some(f) = t.frames.last() {
                mix(&mut h, &(f.pc as u64).to_le_bytes());
            }
        }
        h
    }
}

enum ArithOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Pow,
}

enum OpFlow {
    Continue,
    Finished(Vec<Val>),
    Yielded(u64),
}

struct NoopHost;
impl NativeHost for NoopHost {
    fn call_native(&mut self, _vm: &mut LuaVm, _id: NativeId, _args: Vec<Val>) -> Result<NativeResult, VmError> {
        Ok(NativeResult::Values(vec![Val::Nil]))
    }
}

// ---------------------------------------------------------------------------
// String formatting & basic Lua pattern helpers
// ---------------------------------------------------------------------------

fn lua_string_format(fmt: &str, args: &[Val]) -> Result<String, VmError> {
    let bytes = fmt.as_bytes();
    let mut out = String::with_capacity(fmt.len());
    let mut i = 0usize;
    let mut ai = 0usize;
    while i < bytes.len() {
        if bytes[i] != b'%' {
            let ch = fmt[i..].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
            continue;
        }
        i += 1;
        if i >= bytes.len() {
            break;
        }
        if bytes[i] == b'%' {
            out.push('%');
            i += 1;
            continue;
        }
        let mut zero_pad = false;
        let mut left_align = false;
        let mut plus_sign = false;
        while i < bytes.len() {
            match bytes[i] {
                b'0' => zero_pad = true,
                b'-' => left_align = true,
                b'+' => plus_sign = true,
                b' ' | b'#' => {}
                _ => break,
            }
            i += 1;
        }
        let mut width: usize = 0;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            width = width.saturating_mul(10).saturating_add((bytes[i] - b'0') as usize).min(256);
            i += 1;
        }
        let mut prec: Option<usize> = None;
        if i < bytes.len() && bytes[i] == b'.' {
            i += 1;
            let mut p = 0usize;
            while i < bytes.len() && bytes[i].is_ascii_digit() {
                p = p.saturating_mul(10).saturating_add((bytes[i] - b'0') as usize).min(64);
                i += 1;
            }
            prec = Some(p);
        }
        if i >= bytes.len() {
            break;
        }
        let spec = fmt[i..].chars().next().unwrap();
        i += spec.len_utf8();
        let arg = args.get(ai).cloned().unwrap_or(Val::Nil);
        ai += 1;
        let formatted = match spec {
            'd' | 'i' => {
                let n = arg.as_i64().unwrap_or(0);
                if plus_sign && n >= 0 { format!("+{n}") } else { format!("{n}") }
            }
            'u' => format!("{}", arg.as_i64().unwrap_or(0) as u64),
            'x' => format!("{:x}", arg.as_i64().unwrap_or(0) as u64),
            'X' => format!("{:X}", arg.as_i64().unwrap_or(0) as u64),
            'f' => {
                let n = arg.as_f64().unwrap_or(0.0);
                let p = prec.unwrap_or(6);
                format!("{n:.p$}")
            }
            'g' | 'G' => fmt_lua_num(arg.as_f64().unwrap_or(0.0)),
            's' => {
                let s = arg.to_lua_string();
                if let Some(p) = prec { s.chars().take(p).collect() } else { s }
            }
            'q' => format!("{:?}", arg.to_lua_string()),
            'c' => ((arg.as_i64().unwrap_or(0) & 0xFF) as u8 as char).to_string(),
            _ => arg.to_lua_string(),
        };
        if formatted.len() < width {
            let pad = width - formatted.len();
            if left_align {
                out.push_str(&formatted);
                for _ in 0..pad {
                    out.push(' ');
                }
            } else if zero_pad && formatted.starts_with('-') {
                out.push('-');
                for _ in 0..pad {
                    out.push('0');
                }
                out.push_str(&formatted[1..]);
            } else {
                let ch = if zero_pad { '0' } else { ' ' };
                for _ in 0..pad {
                    out.push(ch);
                }
                out.push_str(&formatted);
            }
        } else {
            out.push_str(&formatted);
        }
        if out.len() > MAX_STRING_BYTES {
            return Err(VmError::MemoryLimit("string.format limit exceeded".into()));
        }
    }
    Ok(out)
}

fn lua_string_find(s: &str, pat: &str, init: i64, plain: bool) -> Vec<Val> {
    let bytes = s.as_bytes();
    let len = bytes.len() as i64;
    let mut start = if init < 0 { len + init } else { init - 1 };
    if start < 0 {
        start = 0;
    }
    let start = start as usize;
    if start > bytes.len() {
        return vec![Val::Nil];
    }
    if plain || !pat.bytes().any(|b| matches!(b, b'^' | b'$' | b'%' | b'.' | b'[' | b'(' | b'*' | b'+' | b'-' | b'?')) {
        let pb = pat.as_bytes();
        if pb.is_empty() {
            return vec![Val::num((start + 1) as f64), Val::num(start as f64)];
        }
        if let Some(pos) = bytes[start..].windows(pb.len()).position(|w| w == pb) {
            let s1 = start + pos + 1;
            let e1 = start + pos + pb.len();
            return vec![Val::num(s1 as f64), Val::num(e1 as f64)];
        }
        return vec![Val::Nil];
    }
    // Simple Lua pattern matcher (supports `^`, `$`, `.`, `%a`/`%d`/`%s`/`%w`/`%l`/`%u`/`%p`/escaped, `*`/`+`/`?`, `(...)`).
    let anchored = pat.starts_with('^');
    let p = if anchored { &pat[1..] } else { pat };
    let end_pos = if anchored { start } else { bytes.len() };
    for pos in start..=end_pos {
        let mut caps = Vec::new();
        if let Some(m_end) = pat_match(bytes, pos, p.as_bytes(), 0, &mut caps, 0) {
            let mut res = vec![Val::num((pos + 1) as f64), Val::num(m_end as f64)];
            for (cs, ce) in caps {
                res.push(Val::Str(String::from_utf8_lossy(&bytes[cs..ce]).into_owned()));
            }
            return res;
        }
    }
    vec![Val::Nil]
}

fn lua_string_gsub(s: &str, pat: &str, repl: &str, limit: Option<usize>) -> Result<(String, usize), VmError> {
    let max_n = limit.unwrap_or(usize::MAX);
    if !pat.bytes().any(|b| matches!(b, b'^' | b'$' | b'%' | b'.' | b'[' | b'(' | b'*' | b'+' | b'-' | b'?')) {
        let mut out = String::new();
        let mut count = 0usize;
        let mut rest = s;
        if pat.is_empty() {
            if max_n > 0 {
                out.push_str(repl);
                count += 1;
            }
            out.push_str(s);
            return Ok((out, count));
        }
        while count < max_n {
            if let Some(pos) = rest.find(pat) {
                out.push_str(&rest[..pos]);
                out.push_str(repl);
                count += 1;
                rest = &rest[pos + pat.len()..];
            } else {
                break;
            }
            if out.len() > MAX_STRING_BYTES {
                return Err(VmError::MemoryLimit("string.gsub limit exceeded".into()));
            }
        }
        out.push_str(rest);
        return Ok((out, count));
    }
    // Pattern-based replacement.
    let bytes = s.as_bytes();
    let mut out = Vec::new();
    let mut count = 0usize;
    let mut pos = 0usize;
    let anchored = pat.starts_with('^');
    let p = if anchored { &pat.as_bytes()[1..] } else { pat.as_bytes() };
    while pos <= bytes.len() && count < max_n {
        let mut caps = Vec::new();
        if let Some(m_end) = pat_match(bytes, pos, p, 0, &mut caps, 0) {
            out.extend_from_slice(repl.as_bytes());
            count += 1;
            if m_end > pos {
                pos = m_end;
            } else if pos < bytes.len() {
                out.push(bytes[pos]);
                pos += 1;
            } else {
                break;
            }
        } else if pos < bytes.len() {
            out.push(bytes[pos]);
            pos += 1;
        } else {
            break;
        }
        if anchored || out.len() > MAX_STRING_BYTES {
            break;
        }
    }
    if pos < bytes.len() {
        out.extend_from_slice(&bytes[pos..]);
    }
    Ok((String::from_utf8_lossy(&out).into_owned(), count))
}

fn match_class(ch: u8, cls: u8) -> bool {
    let m = match cls.to_ascii_lowercase() {
        b'a' => ch.is_ascii_alphabetic(),
        b'c' => ch.is_ascii_control(),
        b'd' => ch.is_ascii_digit(),
        b'l' => ch.is_ascii_lowercase(),
        b'p' => ch.is_ascii_punctuation(),
        b's' => ch.is_ascii_whitespace(),
        b'u' => ch.is_ascii_uppercase(),
        b'w' => ch.is_ascii_alphanumeric(),
        b'x' => ch.is_ascii_hexdigit(),
        _ => return ch == cls,
    };
    if cls.is_ascii_uppercase() { !m } else { m }
}

fn match_single(ch: u8, p: &[u8], pi: usize) -> (bool, usize) {
    match p[pi] {
        b'.' => (true, pi + 1),
        b'%' if pi + 1 < p.len() => (match_class(ch, p[pi + 1]), pi + 2),
        b'[' => {
            let mut j = pi + 1;
            let neg = p.get(j) == Some(&b'^');
            if neg {
                j += 1;
            }
            let mut matched = false;
            while j < p.len() && p[j] != b']' {
                if p[j] == b'%' && j + 1 < p.len() {
                    matched |= match_class(ch, p[j + 1]);
                    j += 2;
                } else if j + 2 < p.len() && p[j + 1] == b'-' && p[j + 2] != b']' {
                    matched |= ch >= p[j] && ch <= p[j + 2];
                    j += 3;
                } else {
                    matched |= ch == p[j];
                    j += 1;
                }
            }
            let end = if j < p.len() { j + 1 } else { j };
            (if neg { !matched } else { matched }, end)
        }
        other => (ch == other, pi + 1),
    }
}

fn pat_match(s: &[u8], si: usize, p: &[u8], pi: usize, caps: &mut Vec<(usize, usize)>, depth: usize) -> Option<usize> {
    if depth > 64 {
        return None;
    }
    if pi >= p.len() {
        return Some(si);
    }
    if p[pi] == b'$' && pi + 1 == p.len() {
        return (si == s.len()).then_some(si);
    }
    if p[pi] == b'(' {
        let idx = caps.len();
        caps.push((si, si));
        if let Some(end) = pat_match(s, si, p, pi + 1, caps, depth + 1) {
            return Some(end);
        }
        caps.truncate(idx);
        return None;
    }
    if p[pi] == b')' {
        if let Some(last) = caps.iter_mut().rev().find(|(a, b)| a == b) {
            last.1 = si;
        }
        return pat_match(s, si, p, pi + 1, caps, depth + 1);
    }
    let (_, next_pi) = match_single(0, p, pi);
    let quant = p.get(next_pi).copied();
    match quant {
        Some(b'*' | b'+') => {
            let min_n = usize::from(quant == Some(b'+'));
            let mut max_si = si;
            while max_si < s.len() && match_single(s[max_si], p, pi).0 {
                max_si += 1;
            }
            if max_si - si < min_n {
                return None;
            }
            for try_si in (si + min_n..=max_si).rev() {
                if let Some(end) = pat_match(s, try_si, p, next_pi + 1, caps, depth + 1) {
                    return Some(end);
                }
            }
            None
        }
        Some(b'-') => {
            let mut cur = si;
            loop {
                if let Some(end) = pat_match(s, cur, p, next_pi + 1, caps, depth + 1) {
                    return Some(end);
                }
                if cur < s.len() && match_single(s[cur], p, pi).0 {
                    cur += 1;
                } else {
                    return None;
                }
            }
        }
        Some(b'?') => {
            if si < s.len()
                && match_single(s[si], p, pi).0
                && let Some(end) = pat_match(s, si + 1, p, next_pi + 1, caps, depth + 1)
            {
                return Some(end);
            }
            pat_match(s, si, p, next_pi + 1, caps, depth + 1)
        }
        _ => {
            if si < s.len() && match_single(s[si], p, pi).0 {
                pat_match(s, si + 1, p, next_pi, caps, depth + 1)
            } else {
                None
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Lexer (Lua 5.0 + Forged Alliance dialect: `!=`, `continue`, `#` comments, `+=` etc.)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
enum TokKind {
    Ident(String),
    Num(f64),
    Str(String),
    // Keywords
    And,
    Break,
    Continue,
    Do,
    Else,
    Elseif,
    End,
    False,
    For,
    Function,
    If,
    In,
    Local,
    Nil,
    Not,
    Or,
    Repeat,
    Return,
    Then,
    True,
    Until,
    While,
    // Operators & punctuation
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Caret,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    EqEq,
    NotEq,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Semi,
    Colon,
    Comma,
    Dot,
    DotDot,
    DotDotDot,
    Eof,
}

#[derive(Debug, Clone)]
struct Tok {
    kind: TokKind,
    line: u32,
}

fn scan_long_bracket_open(bytes: &[u8], pos: usize) -> Option<(usize, usize)> {
    if bytes.get(pos) != Some(&b'[') {
        return None;
    }
    let mut i = pos + 1;
    while bytes.get(i) == Some(&b'=') {
        i += 1;
    }
    if bytes.get(i) == Some(&b'[') { Some((i - pos - 1, i + 1)) } else { None }
}

fn scan_long_bracket_close(bytes: &[u8], start: usize, eq: usize) -> Option<(usize, usize)> {
    let mut i = start;
    while i < bytes.len() {
        if bytes[i] == b']' {
            let mut j = i + 1;
            let mut c = 0;
            while c < eq && bytes.get(j) == Some(&b'=') {
                j += 1;
                c += 1;
            }
            if c == eq && bytes.get(j) == Some(&b']') {
                return Some((i, j + 1));
            }
        }
        i += 1;
    }
    None
}

fn lex(src: &str) -> Result<Vec<Tok>, VmError> {
    let src = src.strip_prefix('\u{FEFF}').unwrap_or(src);
    let bytes = src.as_bytes();
    let mut pos = 0usize;
    let mut line = 1u32;
    let mut out = Vec::new();

    while pos < bytes.len() {
        // Skip whitespace and comments (`--`, `--[[...]]`, and FA `#` line comments).
        let b = bytes[pos];
        if b.is_ascii_whitespace() {
            if b == b'\n' {
                line += 1;
            }
            pos += 1;
            continue;
        }
        if b == b'#' {
            while pos < bytes.len() && bytes[pos] != b'\n' {
                pos += 1;
            }
            continue;
        }
        if b == b'-' && bytes.get(pos + 1) == Some(&b'-') {
            pos += 2;
            if let Some((eq, content_start)) = scan_long_bracket_open(bytes, pos) {
                let (_, after) = scan_long_bracket_close(bytes, content_start, eq)
                    .ok_or_else(|| VmError::Parse(format!("line {line}: unterminated block comment")))?;
                line += bytes[content_start..after].iter().filter(|&&c| c == b'\n').count() as u32;
                pos = after;
            } else {
                while pos < bytes.len() && bytes[pos] != b'\n' {
                    pos += 1;
                }
            }
            continue;
        }

        let tok_line = line;
        // Strings
        if b == b'\'' || b == b'"' {
            let quote = b;
            pos += 1;
            let mut s = Vec::new();
            let mut closed = false;
            while pos < bytes.len() {
                let c = bytes[pos];
                pos += 1;
                if c == quote {
                    closed = true;
                    break;
                }
                if c == b'\n' {
                    return Err(VmError::Parse(format!("line {tok_line}: unterminated string")));
                }
                if c == b'\\' {
                    if pos >= bytes.len() {
                        return Err(VmError::Parse(format!("line {tok_line}: unterminated escape")));
                    }
                    let e = bytes[pos];
                    pos += 1;
                    match e {
                        b'n' => s.push(b'\n'),
                        b'r' => s.push(b'\r'),
                        b't' => s.push(b'\t'),
                        b'a' => s.push(0x07),
                        b'b' => s.push(0x08),
                        b'f' => s.push(0x0C),
                        b'v' => s.push(0x0B),
                        b'\\' => s.push(b'\\'),
                        b'\'' => s.push(b'\''),
                        b'"' => s.push(b'"'),
                        b'\n' => {
                            line += 1;
                            s.push(b'\n');
                        }
                        b'\r' => {
                            if bytes.get(pos) == Some(&b'\n') {
                                pos += 1;
                            }
                            line += 1;
                            s.push(b'\n');
                        }
                        b'0'..=b'9' => {
                            let mut v = (e - b'0') as u32;
                            for _ in 0..2 {
                                if let Some(&d) = bytes.get(pos)
                                    && d.is_ascii_digit()
                                {
                                    let nv = v * 10 + (d - b'0') as u32;
                                    if nv <= 255 {
                                        v = nv;
                                        pos += 1;
                                        continue;
                                    }
                                }
                                break;
                            }
                            s.push(v as u8);
                        }
                        other => s.push(other),
                    }
                } else {
                    s.push(c);
                }
            }
            if !closed {
                return Err(VmError::Parse(format!("line {tok_line}: unterminated string")));
            }
            out.push(Tok { kind: TokKind::Str(String::from_utf8_lossy(&s).into_owned()), line: tok_line });
            continue;
        }
        // Long string `[[...]]` / `[=[...]=]`
        if b == b'['
            && let Some((eq, content_start)) = scan_long_bracket_open(bytes, pos)
        {
            let (content_end, after) = scan_long_bracket_close(bytes, content_start, eq)
                .ok_or_else(|| VmError::Parse(format!("line {tok_line}: unterminated long string")))?;
            line += bytes[content_start..after].iter().filter(|&&c| c == b'\n').count() as u32;
            let mut slice = &bytes[content_start..content_end];
            if slice.starts_with(b"\r\n") {
                slice = &slice[2..];
            } else if slice.starts_with(b"\n") {
                slice = &slice[1..];
            }
            pos = after;
            out.push(Tok { kind: TokKind::Str(String::from_utf8_lossy(slice).into_owned()), line: tok_line });
            continue;
        }

        // Numbers
        if b.is_ascii_digit() || (b == b'.' && bytes.get(pos + 1).is_some_and(u8::is_ascii_digit)) {
            let start = pos;
            if b == b'0' && matches!(bytes.get(pos + 1), Some(b'x' | b'X')) {
                pos += 2;
                let hs = pos;
                while pos < bytes.len() && bytes[pos].is_ascii_hexdigit() {
                    pos += 1;
                }
                let hex = &src[hs..pos];
                let val = u64::from_str_radix(hex, 16)
                    .map_err(|_| VmError::Parse(format!("line {tok_line}: bad hex number '0x{hex}'")))?;
                out.push(Tok { kind: TokKind::Num(val as f64), line: tok_line });
            } else {
                while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                    pos += 1;
                }
                if bytes.get(pos) == Some(&b'.') && bytes.get(pos + 1) != Some(&b'.') {
                    pos += 1;
                    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                        pos += 1;
                    }
                }
                if matches!(bytes.get(pos), Some(b'e' | b'E')) {
                    pos += 1;
                    if matches!(bytes.get(pos), Some(b'+' | b'-')) {
                        pos += 1;
                    }
                    let es = pos;
                    while pos < bytes.len() && bytes[pos].is_ascii_digit() {
                        pos += 1;
                    }
                    if pos == es {
                        return Err(VmError::Parse(format!("line {tok_line}: malformed exponent")));
                    }
                }
                let ns = &src[start..pos];
                let val =
                    ns.parse::<f64>().map_err(|_| VmError::Parse(format!("line {tok_line}: bad number '{ns}'")))?;
                out.push(Tok { kind: TokKind::Num(val), line: tok_line });
            }
            continue;
        }

        // Identifiers & keywords
        if b.is_ascii_alphabetic() || b == b'_' {
            let start = pos;
            pos += 1;
            while pos < bytes.len() && (bytes[pos].is_ascii_alphanumeric() || bytes[pos] == b'_') {
                pos += 1;
            }
            let ident = &src[start..pos];
            let kind = match ident {
                "and" => TokKind::And,
                "break" => TokKind::Break,
                "continue" => TokKind::Continue,
                "do" => TokKind::Do,
                "else" => TokKind::Else,
                "elseif" => TokKind::Elseif,
                "end" => TokKind::End,
                "false" => TokKind::False,
                "for" => TokKind::For,
                "function" => TokKind::Function,
                "if" => TokKind::If,
                "in" => TokKind::In,
                "local" => TokKind::Local,
                "nil" => TokKind::Nil,
                "not" => TokKind::Not,
                "or" => TokKind::Or,
                "repeat" => TokKind::Repeat,
                "return" => TokKind::Return,
                "then" => TokKind::Then,
                "true" => TokKind::True,
                "until" => TokKind::Until,
                "while" => TokKind::While,
                _ => TokKind::Ident(ident.to_string()),
            };
            out.push(Tok { kind, line: tok_line });
            continue;
        }

        // Multi-char and single-char operators
        let next = bytes.get(pos + 1).copied();
        let kind = match (b, next) {
            (b'=', Some(b'=')) => {
                pos += 2;
                TokKind::EqEq
            }
            (b'~', Some(b'=')) | (b'!', Some(b'=')) => {
                pos += 2;
                TokKind::NotEq
            }
            (b'<', Some(b'=')) => {
                pos += 2;
                TokKind::Le
            }
            (b'>', Some(b'=')) => {
                pos += 2;
                TokKind::Ge
            }
            (b'+', Some(b'=')) => {
                pos += 2;
                TokKind::PlusEq
            }
            (b'-', Some(b'=')) => {
                pos += 2;
                TokKind::MinusEq
            }
            (b'*', Some(b'=')) => {
                pos += 2;
                TokKind::StarEq
            }
            (b'/', Some(b'=')) => {
                pos += 2;
                TokKind::SlashEq
            }
            (b'.', Some(b'.')) => {
                if bytes.get(pos + 2) == Some(&b'.') {
                    pos += 3;
                    TokKind::DotDotDot
                } else {
                    pos += 2;
                    TokKind::DotDot
                }
            }
            (b'+', _) => {
                pos += 1;
                TokKind::Plus
            }
            (b'-', _) => {
                pos += 1;
                TokKind::Minus
            }
            (b'*', _) => {
                pos += 1;
                TokKind::Star
            }
            (b'/', _) => {
                pos += 1;
                TokKind::Slash
            }
            (b'%', _) => {
                pos += 1;
                TokKind::Percent
            }
            (b'^', _) => {
                pos += 1;
                TokKind::Caret
            }
            (b'<', _) => {
                pos += 1;
                TokKind::Lt
            }
            (b'>', _) => {
                pos += 1;
                TokKind::Gt
            }
            (b'=', _) => {
                pos += 1;
                TokKind::Eq
            }
            (b'(', _) => {
                pos += 1;
                TokKind::LParen
            }
            (b')', _) => {
                pos += 1;
                TokKind::RParen
            }
            (b'{', _) => {
                pos += 1;
                TokKind::LBrace
            }
            (b'}', _) => {
                pos += 1;
                TokKind::RBrace
            }
            (b'[', _) => {
                pos += 1;
                TokKind::LBracket
            }
            (b']', _) => {
                pos += 1;
                TokKind::RBracket
            }
            (b';', _) => {
                pos += 1;
                TokKind::Semi
            }
            (b':', _) => {
                pos += 1;
                TokKind::Colon
            }
            (b',', _) => {
                pos += 1;
                TokKind::Comma
            }
            (b'.', _) => {
                pos += 1;
                TokKind::Dot
            }
            _ => {
                return Err(VmError::Parse(format!("line {tok_line}: unexpected byte 0x{b:02x}")));
            }
        };
        out.push(Tok { kind, line: tok_line });
    }
    out.push(Tok { kind: TokKind::Eof, line });
    Ok(out)
}

// ---------------------------------------------------------------------------
// Single-pass Parser & Bytecode Compiler (with deferred capture patching)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct LocalVar {
    name: String,
    slot: u16,
    is_captured: bool,
    /// Instruction indices where this local was accessed as plain `GetLocal`/`SetLocal`, patched
    /// to `GetBoxedLocal`/`SetBoxedLocal` if a nested closure later captures it.
    get_sites: Vec<usize>,
    set_sites: Vec<usize>,
    /// Instruction index of the `SetLocal` that first initialized this local (if not a param),
    /// patched to `BoxLocal` if captured.
    init_site: Option<usize>,
    is_param: bool,
    /// If this local is a `for` loop variable, points to the `ForNumStep` or `ForInStep` instruction
    /// so its boxed flag can be turned on if captured!
    for_num_step_site: Option<usize>,
    for_in_step_site: Option<(usize, u32)>,
}

#[derive(Debug, Clone)]
struct LoopCtx {
    break_jumps: Vec<usize>,
    continue_jumps: Vec<usize>,
}

#[derive(Debug, Clone)]
struct FuncCompiler {
    name: String,
    num_params: u16,
    is_vararg: bool,
    arg_slot: Option<u16>,
    next_slot: u16,
    scope_depth: u32,
    locals: Vec<LocalVar>,
    upvalues: Vec<(String, UpvalCapture)>,
    strings: Vec<String>,
    string_map: BTreeMap<String, u32>,
    code: Vec<Op>,
    loops: Vec<LoopCtx>,
}

impl FuncCompiler {
    fn new(name: String) -> Self {
        Self {
            name,
            num_params: 0,
            is_vararg: false,
            arg_slot: None,
            next_slot: 0,
            scope_depth: 0,
            locals: Vec::new(),
            upvalues: Vec::new(),
            strings: Vec::new(),
            string_map: BTreeMap::new(),
            code: Vec::new(),
            loops: Vec::new(),
        }
    }

    fn intern_str(&mut self, s: &str) -> u32 {
        if let Some(&id) = self.string_map.get(s) {
            return id;
        }
        let id = self.strings.len() as u32;
        self.strings.push(s.to_string());
        self.string_map.insert(s.to_string(), id);
        id
    }

    fn emit(&mut self, op: Op) -> usize {
        let idx = self.code.len();
        self.code.push(op);
        idx
    }

    fn emit_jump(&mut self, op: Op) -> usize {
        self.emit(op)
    }

    fn patch_jump(&mut self, at: usize) {
        let target = self.code.len();
        let off = (target as isize - at as isize - 1) as i32;
        match &mut self.code[at] {
            Op::Jump(o) | Op::JumpIfFalse(o) | Op::JumpIfFalseKeep(o) | Op::JumpIfTrueKeep(o) => *o = off,
            Op::ForNumPrep { jump_to_step, .. } => *jump_to_step = off,
            Op::ForInStep { jump_out, .. } => *jump_out = off,
            _ => {}
        }
    }

    fn patch_jump_to(&mut self, at: usize, target: usize) {
        let off = (target as isize - at as isize - 1) as i32;
        match &mut self.code[at] {
            Op::Jump(o) | Op::JumpIfFalse(o) | Op::JumpIfFalseKeep(o) | Op::JumpIfTrueKeep(o) => *o = off,
            Op::ForNumPrep { jump_to_step, .. } => *jump_to_step = off,
            Op::ForInStep { jump_out, .. } => *jump_out = off,
            _ => {}
        }
    }

    fn alloc_slot(&mut self) -> Result<u16, VmError> {
        if self.next_slot >= 512 {
            return Err(VmError::Parse("too many local variables in function".into()));
        }
        let s = self.next_slot;
        self.next_slot += 1;
        Ok(s)
    }

    fn add_local(&mut self, name: String, is_param: bool) -> Result<u16, VmError> {
        let slot = self.alloc_slot()?;
        self.locals.push(LocalVar {
            name,
            slot,
            is_captured: false,
            get_sites: Vec::new(),
            set_sites: Vec::new(),
            init_site: None,
            is_param,
            for_num_step_site: None,
            for_in_step_site: None,
        });
        Ok(slot)
    }

    fn mark_captured(&mut self, local_idx: usize) {
        let lv = &mut self.locals[local_idx];
        if lv.is_captured {
            return;
        }
        lv.is_captured = true;
        let slot = lv.slot;
        let get_sites = lv.get_sites.clone();
        let set_sites = lv.set_sites.clone();
        let init_site = lv.init_site;
        let for_num = lv.for_num_step_site;
        let for_in = lv.for_in_step_site;
        for idx in get_sites {
            self.code[idx] = Op::GetBoxedLocal(slot);
        }
        for idx in set_sites {
            self.code[idx] = Op::SetBoxedLocal(slot);
        }
        if let Some(idx) = init_site {
            self.code[idx] = Op::BoxLocal(slot);
        }
        if let Some(idx) = for_num
            && let Op::ForNumStep { boxed, .. } = &mut self.code[idx]
        {
            *boxed = true;
        }
        if let Some((idx, bit)) = for_in
            && let Op::ForInStep { boxed_mask, .. } = &mut self.code[idx]
        {
            *boxed_mask |= 1u32.checked_shl(bit).unwrap_or(0);
        }
    }

    fn finish(self) -> Proto {
        let boxed_params = self.locals.iter().filter(|l| l.is_param && l.is_captured).map(|l| l.slot).collect();
        let captures = self.upvalues.into_iter().map(|(_, c)| c).collect();
        Proto {
            name: self.name,
            num_params: self.num_params,
            is_vararg: self.is_vararg,
            arg_slot: self.arg_slot,
            num_locals: self.next_slot,
            boxed_params,
            captures,
            strings: self.strings,
            code: self.code,
        }
    }
}

#[derive(Debug, Clone)]
enum LValue {
    Local(usize), // index into current FuncCompiler::locals
    Upval(u16),
    Global(u32),
    Field { sidx: u32 }, // table already on stack
    Index,               // table, key already on stack
}

struct Parser<'a> {
    toks: &'a [Tok],
    pos: usize,
    protos: &'a mut Vec<Proto>,
    funcs: Vec<FuncCompiler>,
    depth: usize,
    chunk_name: String,
}

impl<'a> Parser<'a> {
    fn new(toks: &'a [Tok], protos: &'a mut Vec<Proto>, name: &str) -> Self {
        Self { toks, pos: 0, protos, funcs: Vec::new(), depth: 0, chunk_name: name.to_string() }
    }

    fn cur(&self) -> &Tok {
        self.toks.get(self.pos).unwrap_or(self.toks.last().unwrap())
    }

    fn peek(&self) -> &TokKind {
        &self.cur().kind
    }

    fn peek_at(&self, offset: usize) -> &TokKind {
        self.toks.get(self.pos + offset).map(|t| &t.kind).unwrap_or(&TokKind::Eof)
    }

    fn line(&self) -> u32 {
        self.cur().line
    }

    fn advance(&mut self) -> &Tok {
        let t = self.toks.get(self.pos).unwrap_or(self.toks.last().unwrap());
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }

    fn expect(&mut self, want: &TokKind) -> Result<(), VmError> {
        if self.peek() == want {
            self.advance();
            Ok(())
        } else {
            Err(VmError::Parse(format!("line {}: expected {:?}, got {:?}", self.line(), want, self.peek())))
        }
    }

    fn expect_ident(&mut self) -> Result<String, VmError> {
        match self.peek().clone() {
            TokKind::Ident(s) => {
                self.advance();
                Ok(s)
            }
            other => Err(VmError::Parse(format!("line {}: expected identifier, got {:?}", self.line(), other))),
        }
    }

    fn f(&mut self) -> &mut FuncCompiler {
        self.funcs.last_mut().unwrap()
    }

    fn enter_depth(&mut self) -> Result<(), VmError> {
        self.depth += 1;
        if self.depth > MAX_PARSE_DEPTH {
            return Err(VmError::Parse(format!("line {}: nesting depth exceeded", self.line())));
        }
        Ok(())
    }

    fn leave_depth(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn parse_chunk(&mut self) -> Result<ProtoId, VmError> {
        let mut fc = FuncCompiler::new(self.chunk_name.clone());
        fc.is_vararg = true;
        self.funcs.push(fc);
        self.parse_block()?;
        if *self.peek() != TokKind::Eof {
            return Err(VmError::Parse(format!("line {}: unexpected token {:?}", self.line(), self.peek())));
        }
        self.f().emit(Op::Return(0));
        let finished = self.funcs.pop().unwrap().finish();
        let id = self.protos.len() as ProtoId;
        self.protos.push(finished);
        Ok(id)
    }

    fn is_block_end(k: &TokKind) -> bool {
        matches!(k, TokKind::End | TokKind::Else | TokKind::Elseif | TokKind::Until | TokKind::Eof)
    }

    fn parse_block(&mut self) -> Result<(), VmError> {
        self.enter_depth()?;
        self.f().scope_depth += 1;
        let local_mark = self.f().locals.len();
        while !Self::is_block_end(self.peek()) {
            if *self.peek() == TokKind::Semi {
                self.advance();
                continue;
            }
            let is_ret = *self.peek() == TokKind::Return;
            self.parse_stmt()?;
            if *self.peek() == TokKind::Semi {
                self.advance();
            }
            if is_ret {
                break;
            }
        }
        let fc = self.f();
        fc.scope_depth -= 1;
        // Keep locals that were captured in `fc.locals`? No: `boxes` is indexed by slot,
        // and we only need `boxed_params` at function end — so keep params (`scope_depth == 0`)
        // and drop inner locals from name lookup only (slot indices stay reserved).
        fc.locals.truncate(local_mark);
        self.leave_depth();
        Ok(())
    }

    fn resolve_var(&mut self, func_idx: usize, name: &str) -> VarRes {
        // Search locals of `func_idx` innermost-first.
        if let Some(lidx) = self.funcs[func_idx].locals.iter().rposition(|l| l.name == name) {
            return VarRes::Local(lidx);
        }
        if func_idx == 0 {
            return VarRes::Global;
        }
        // Check already-captured upvalues in `func_idx`.
        if let Some(uidx) = self.funcs[func_idx].upvalues.iter().position(|(n, _)| n == name) {
            return VarRes::Upval(uidx as u16);
        }
        // Resolve recursively in parent function.
        match self.resolve_var(func_idx - 1, name) {
            VarRes::Local(parent_lidx) => {
                self.funcs[func_idx - 1].mark_captured(parent_lidx);
                let slot = self.funcs[func_idx - 1].locals[parent_lidx].slot;
                let uidx = self.funcs[func_idx].upvalues.len() as u16;
                self.funcs[func_idx].upvalues.push((name.to_string(), UpvalCapture::ParentLocal(slot)));
                VarRes::Upval(uidx)
            }
            VarRes::Upval(parent_uidx) => {
                let uidx = self.funcs[func_idx].upvalues.len() as u16;
                self.funcs[func_idx].upvalues.push((name.to_string(), UpvalCapture::ParentUpval(parent_uidx)));
                VarRes::Upval(uidx)
            }
            VarRes::Global => VarRes::Global,
        }
    }

    fn emit_get_var(&mut self, name: &str) {
        let fidx = self.funcs.len() - 1;
        match self.resolve_var(fidx, name) {
            VarRes::Local(lidx) => {
                let (slot, captured) = {
                    let l = &self.funcs[fidx].locals[lidx];
                    (l.slot, l.is_captured)
                };
                if captured {
                    self.f().emit(Op::GetBoxedLocal(slot));
                } else {
                    let site = self.f().emit(Op::GetLocal(slot));
                    self.funcs[fidx].locals[lidx].get_sites.push(site);
                }
            }
            VarRes::Upval(uidx) => {
                self.f().emit(Op::GetUpval(uidx));
            }
            VarRes::Global => {
                let sidx = self.f().intern_str(name);
                self.f().emit(Op::GetGlobal(sidx));
            }
        }
    }

    fn emit_set_var_lval(&mut self, lv: &LValue) {
        let fidx = self.funcs.len() - 1;
        match *lv {
            LValue::Local(lidx) => {
                let (slot, captured) = {
                    let l = &self.funcs[fidx].locals[lidx];
                    (l.slot, l.is_captured)
                };
                if captured {
                    self.f().emit(Op::SetBoxedLocal(slot));
                } else {
                    let site = self.f().emit(Op::SetLocal(slot));
                    self.funcs[fidx].locals[lidx].set_sites.push(site);
                }
            }
            LValue::Upval(uidx) => {
                self.f().emit(Op::SetUpval(uidx));
            }
            LValue::Global(sidx) => {
                self.f().emit(Op::SetGlobal(sidx));
            }
            LValue::Field { sidx } => {
                self.f().emit(Op::SetField(sidx));
            }
            LValue::Index => {
                self.f().emit(Op::SetTable);
            }
        }
    }

    fn parse_stmt(&mut self) -> Result<(), VmError> {
        match self.peek().clone() {
            TokKind::Local => self.parse_local_stmt(),
            TokKind::If => self.parse_if_stmt(),
            TokKind::While => self.parse_while_stmt(),
            TokKind::Repeat => self.parse_repeat_stmt(),
            TokKind::For => self.parse_for_stmt(),
            TokKind::Do => {
                self.advance();
                self.parse_block()?;
                self.expect(&TokKind::End)
            }
            TokKind::Function => self.parse_func_stmt(),
            TokKind::Return => self.parse_return_stmt(),
            TokKind::Break => {
                self.advance();
                if self.f().loops.is_empty() {
                    return Err(VmError::Parse(format!("line {}: 'break' outside loop", self.line())));
                }
                let j = self.f().emit_jump(Op::Jump(0));
                self.f().loops.last_mut().unwrap().break_jumps.push(j);
                Ok(())
            }
            TokKind::Continue => {
                self.advance();
                if self.f().loops.is_empty() {
                    return Err(VmError::Parse(format!("line {}: 'continue' outside loop", self.line())));
                }
                let j = self.f().emit_jump(Op::Jump(0));
                self.f().loops.last_mut().unwrap().continue_jumps.push(j);
                Ok(())
            }
            _ => self.parse_expr_or_assign_stmt(),
        }
    }

    fn parse_local_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'local'
        if *self.peek() == TokKind::Function {
            self.advance();
            let name = self.expect_ident()?;
            let slot = self.f().add_local(name.clone(), false)?;
            let lidx = self.f().locals.len() - 1;
            let pid = self.parse_func_body(name, false)?;
            self.f().emit(Op::Closure(pid));
            let site = self.f().emit(Op::SetLocal(slot));
            if self.f().locals[lidx].is_captured {
                // `Op::Closure(pid)` already allocated and captured `boxes[slot]`; store into that cell!
                self.f().code[site] = Op::SetBoxedLocal(slot);
            } else {
                self.f().locals[lidx].init_site = Some(site);
            }
            return Ok(());
        }
        let mut names = vec![self.expect_ident()?];
        while *self.peek() == TokKind::Comma {
            self.advance();
            names.push(self.expect_ident()?);
        }
        let count = names.len();
        if *self.peek() == TokKind::Eq {
            self.advance();
            self.parse_expr_list_adjusted(count)?;
        } else {
            for _ in 0..count {
                self.f().emit(Op::PushNil);
            }
        }
        // Register locals AFTER evaluating RHS (so `local x = x` reads outer `x`), then pop RHS in reverse.
        let mut slots = Vec::with_capacity(count);
        for name in names {
            let slot = self.f().add_local(name, false)?;
            let lidx = self.f().locals.len() - 1;
            slots.push((slot, lidx));
        }
        for &(slot, lidx) in slots.iter().rev() {
            let site = self.f().emit(Op::SetLocal(slot));
            self.f().locals[lidx].init_site = Some(site);
        }
        Ok(())
    }

    fn parse_if_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'if'
        self.parse_expr(1)?;
        self.expect(&TokKind::Then)?;
        let mut false_jump = self.f().emit_jump(Op::JumpIfFalse(0));
        self.parse_block()?;
        let mut end_jumps = Vec::new();
        while *self.peek() == TokKind::Elseif {
            end_jumps.push(self.f().emit_jump(Op::Jump(0)));
            self.f().patch_jump(false_jump);
            self.advance();
            self.parse_expr(1)?;
            self.expect(&TokKind::Then)?;
            false_jump = self.f().emit_jump(Op::JumpIfFalse(0));
            self.parse_block()?;
        }
        if *self.peek() == TokKind::Else {
            end_jumps.push(self.f().emit_jump(Op::Jump(0)));
            self.f().patch_jump(false_jump);
            self.advance();
            self.parse_block()?;
        } else {
            self.f().patch_jump(false_jump);
        }
        self.expect(&TokKind::End)?;
        for j in end_jumps {
            self.f().patch_jump(j);
        }
        Ok(())
    }

    fn parse_while_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'while'
        let loop_start = self.f().code.len();
        self.parse_expr(1)?;
        self.expect(&TokKind::Do)?;
        let exit_jump = self.f().emit_jump(Op::JumpIfFalse(0));
        self.f().loops.push(LoopCtx { break_jumps: Vec::new(), continue_jumps: Vec::new() });
        self.parse_block()?;
        self.expect(&TokKind::End)?;
        let ctx = self.f().loops.pop().unwrap();
        for cj in ctx.continue_jumps {
            self.f().patch_jump_to(cj, loop_start);
        }
        let back_off = (loop_start as isize - self.f().code.len() as isize - 1) as i32;
        self.f().emit(Op::Jump(back_off));
        self.f().patch_jump(exit_jump);
        for bj in ctx.break_jumps {
            self.f().patch_jump(bj);
        }
        Ok(())
    }

    fn parse_repeat_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'repeat'
        let loop_start = self.f().code.len();
        self.f().loops.push(LoopCtx { break_jumps: Vec::new(), continue_jumps: Vec::new() });
        self.enter_depth()?;
        self.f().scope_depth += 1;
        let local_mark = self.f().locals.len();
        while !Self::is_block_end(self.peek()) {
            if *self.peek() == TokKind::Semi {
                self.advance();
                continue;
            }
            let is_ret = *self.peek() == TokKind::Return;
            self.parse_stmt()?;
            if *self.peek() == TokKind::Semi {
                self.advance();
            }
            if is_ret {
                break;
            }
        }
        self.expect(&TokKind::Until)?;
        let cond_start = self.f().code.len();
        let ctx = self.f().loops.pop().unwrap();
        for cj in ctx.continue_jumps {
            self.f().patch_jump_to(cj, cond_start);
        }
        // `until` condition sees locals declared inside the `repeat` body!
        self.parse_expr(1)?;
        let fc = self.f();
        fc.scope_depth -= 1;
        fc.locals.truncate(local_mark);
        self.leave_depth();
        let back_off = (loop_start as isize - self.f().code.len() as isize - 1) as i32;
        self.f().emit(Op::JumpIfFalse(back_off));
        for bj in ctx.break_jumps {
            self.f().patch_jump(bj);
        }
        Ok(())
    }

    fn parse_for_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'for'
        let first_var = self.expect_ident()?;
        if *self.peek() == TokKind::Eq {
            // Numeric for: `for var = init, limit [, step] do ... end`
            self.advance();
            let base = self.f().alloc_slot()?;
            let _lim = self.f().alloc_slot()?;
            let _stp = self.f().alloc_slot()?;
            self.parse_expr(1)?;
            self.f().emit(Op::SetLocal(base));
            self.expect(&TokKind::Comma)?;
            self.parse_expr(1)?;
            self.f().emit(Op::SetLocal(base + 1));
            if *self.peek() == TokKind::Comma {
                self.advance();
                self.parse_expr(1)?;
            } else {
                self.f().emit(Op::PushNum(1.0));
            }
            self.f().emit(Op::SetLocal(base + 2));
            self.expect(&TokKind::Do)?;

            let prep_site = self.f().emit_jump(Op::ForNumPrep { base, jump_to_step: 0 });
            let body_start = self.f().code.len();
            self.f().scope_depth += 1;
            let local_mark = self.f().locals.len();
            let loop_var = self.f().add_local(first_var, false)?;
            let lv_idx = self.f().locals.len() - 1;
            self.f().loops.push(LoopCtx { break_jumps: Vec::new(), continue_jumps: Vec::new() });
            self.parse_block()?;
            self.expect(&TokKind::End)?;
            let ctx = self.f().loops.pop().unwrap();
            let step_pc = self.f().code.len();
            self.f().patch_jump(prep_site);
            for cj in ctx.continue_jumps {
                self.f().patch_jump_to(cj, step_pc);
            }
            let back_off = (body_start as isize - step_pc as isize - 1) as i32;
            let boxed = self.f().locals[lv_idx].is_captured;
            let step_site = self.f().emit(Op::ForNumStep { base, loop_var, boxed, jump_back: back_off });
            self.f().locals[lv_idx].for_num_step_site = Some(step_site);
            let fc = self.f();
            fc.scope_depth -= 1;
            fc.locals.truncate(local_mark);
            for bj in ctx.break_jumps {
                self.f().patch_jump(bj);
            }
            Ok(())
        } else {
            // Generic for: `for v1 [, v2, ...] in explist do ... end`
            let mut vars = vec![first_var];
            while *self.peek() == TokKind::Comma {
                self.advance();
                vars.push(self.expect_ident()?);
            }
            self.expect(&TokKind::In)?;
            let base = self.f().alloc_slot()?;
            let _st = self.f().alloc_slot()?;
            let _ct = self.f().alloc_slot()?;
            self.parse_expr_list_adjusted(3)?;
            self.f().emit(Op::SetLocal(base + 2));
            self.f().emit(Op::SetLocal(base + 1));
            self.f().emit(Op::SetLocal(base));
            self.f().emit(Op::ForInPrep { base });
            self.expect(&TokKind::Do)?;

            self.f().scope_depth += 1;
            let local_mark = self.f().locals.len();
            let vars_start = self.f().next_slot;
            let mut lv_indices = Vec::with_capacity(vars.len());
            for v in &vars {
                self.f().add_local(v.clone(), false)?;
                lv_indices.push(self.f().locals.len() - 1);
            }
            let step_pc = self.f().code.len();
            let step_site = self.f().emit_jump(Op::ForInStep {
                base,
                vars_start,
                nvars: vars.len() as u16,
                boxed_mask: 0,
                jump_out: 0,
            });
            for (bit, &lidx) in lv_indices.iter().enumerate() {
                self.f().locals[lidx].for_in_step_site = Some((step_site, bit as u32));
            }
            self.f().loops.push(LoopCtx { break_jumps: Vec::new(), continue_jumps: Vec::new() });
            self.parse_block()?;
            self.expect(&TokKind::End)?;
            let ctx = self.f().loops.pop().unwrap();
            for cj in ctx.continue_jumps {
                self.f().patch_jump_to(cj, step_pc);
            }
            let back_off = (step_pc as isize - self.f().code.len() as isize - 1) as i32;
            self.f().emit(Op::Jump(back_off));
            self.f().patch_jump(step_site);
            let fc = self.f();
            fc.scope_depth -= 1;
            fc.locals.truncate(local_mark);
            for bj in ctx.break_jumps {
                self.f().patch_jump(bj);
            }
            Ok(())
        }
    }

    fn parse_func_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'function'
        let base_name = self.expect_ident()?;
        let mut fields = Vec::new();
        while *self.peek() == TokKind::Dot {
            self.advance();
            fields.push(self.expect_ident()?);
        }
        let method = if *self.peek() == TokKind::Colon {
            self.advance();
            Some(self.expect_ident()?)
        } else {
            None
        };
        let mut full_name = base_name.clone();
        for f in &fields {
            full_name.push('.');
            full_name.push_str(f);
        }
        if let Some(m) = &method {
            full_name.push(':');
            full_name.push_str(m);
        }
        if fields.is_empty() && method.is_none() {
            let pid = self.parse_func_body(full_name, false)?;
            self.f().emit(Op::Closure(pid));
            let fidx = self.funcs.len() - 1;
            let lv = match self.resolve_var(fidx, &base_name) {
                VarRes::Local(lidx) => LValue::Local(lidx),
                VarRes::Upval(u) => LValue::Upval(u),
                VarRes::Global => LValue::Global(self.f().intern_str(&base_name)),
            };
            self.emit_set_var_lval(&lv);
        } else {
            self.emit_get_var(&base_name);
            let last_key = if let Some(m) = method.clone() {
                for f in &fields {
                    let sidx = self.f().intern_str(f);
                    self.f().emit(Op::GetField(sidx));
                }
                m
            } else {
                for f in &fields[..fields.len() - 1] {
                    let sidx = self.f().intern_str(f);
                    self.f().emit(Op::GetField(sidx));
                }
                fields.last().unwrap().clone()
            };
            let pid = self.parse_func_body(full_name, method.is_some())?;
            self.f().emit(Op::Closure(pid));
            let sidx = self.f().intern_str(&last_key);
            self.f().emit(Op::SetField(sidx));
        }
        Ok(())
    }

    fn parse_func_body(&mut self, name: String, has_self: bool) -> Result<ProtoId, VmError> {
        self.enter_depth()?;
        self.expect(&TokKind::LParen)?;
        let mut fc = FuncCompiler::new(name);
        if has_self {
            fc.add_local("self".to_string(), true)?;
            fc.num_params += 1;
        }
        if *self.peek() != TokKind::RParen {
            loop {
                if *self.peek() == TokKind::DotDotDot {
                    self.advance();
                    fc.is_vararg = true;
                    break;
                }
                let p = self.expect_ident()?;
                fc.add_local(p, true)?;
                fc.num_params += 1;
                if *self.peek() == TokKind::Comma {
                    self.advance();
                } else {
                    break;
                }
            }
        }
        self.expect(&TokKind::RParen)?;
        if fc.is_vararg {
            // Lua 5.0 implicit `arg` local table!
            let slot = fc.add_local("arg".to_string(), true)?;
            fc.arg_slot = Some(slot);
        }
        self.funcs.push(fc);
        self.parse_block()?;
        self.expect(&TokKind::End)?;
        self.f().emit(Op::Return(0));
        let finished = self.funcs.pop().unwrap().finish();
        let id = self.protos.len() as ProtoId;
        self.protos.push(finished);
        self.leave_depth();
        Ok(id)
    }

    fn parse_return_stmt(&mut self) -> Result<(), VmError> {
        self.advance(); // 'return'
        if Self::is_block_end(self.peek()) || *self.peek() == TokKind::Semi {
            self.f().emit(Op::Return(0));
            return Ok(());
        }
        let mut count = 0u16;
        loop {
            let is_last = self.peek_after_expr_not_comma();
            let _ = is_last;
            // Parse expression; if it's followed by no comma and is a multi-ret call/vararg, emit ReturnMulti!
            let was_multi = self.parse_expr_maybe_multi()?;
            if *self.peek() == TokKind::Comma {
                if was_multi {
                    // Fixup: previous expr wasn't last, adjust its `want` to 1.
                    self.fix_last_multi_to_one();
                }
                count += 1;
                self.advance();
            } else {
                if was_multi {
                    self.f().emit(Op::ReturnMulti(count));
                } else {
                    self.f().emit(Op::Return(count + 1));
                }
                return Ok(());
            }
        }
    }

    fn peek_after_expr_not_comma(&self) -> bool {
        false
    }

    /// Parses either a function call statement or an assignment (`a, b[i] = ...` or `a += b`).
    fn parse_expr_or_assign_stmt(&mut self) -> Result<(), VmError> {
        let mut lvals = Vec::new();
        let (first_lv, first_was_call) = self.parse_suffixed_lval()?;
        if first_was_call {
            // Standalone call statement: discard return value (set `want = 0`).
            self.set_last_call_want(0);
            return Ok(());
        }
        let Some(lv0) = first_lv else {
            return Err(VmError::Parse(format!("line {}: expected statement", self.line())));
        };

        // FA Lua compound assignments: `x += y`, `x -= y`, `x *= y`, `x /= y`.
        let compound = match self.peek() {
            TokKind::PlusEq => Some(Op::Add),
            TokKind::MinusEq => Some(Op::Sub),
            TokKind::StarEq => Some(Op::Mul),
            TokKind::SlashEq => Some(Op::Div),
            _ => None,
        };
        if let Some(arith) = compound {
            self.advance();
            match &lv0 {
                LValue::Local(lidx) => {
                    let (slot, cap) = {
                        let l = &self.funcs.last().unwrap().locals[*lidx];
                        (l.slot, l.is_captured)
                    };
                    if cap {
                        self.f().emit(Op::GetBoxedLocal(slot));
                    } else {
                        let s = self.f().emit(Op::GetLocal(slot));
                        self.f().locals[*lidx].get_sites.push(s);
                    }
                    self.parse_expr(1)?;
                    self.f().emit(arith);
                    self.emit_set_var_lval(&lv0);
                }
                LValue::Upval(u) => {
                    self.f().emit(Op::GetUpval(*u));
                    self.parse_expr(1)?;
                    self.f().emit(arith);
                    self.f().emit(Op::SetUpval(*u));
                }
                LValue::Global(sidx) => {
                    self.f().emit(Op::GetGlobal(*sidx));
                    self.parse_expr(1)?;
                    self.f().emit(arith);
                    self.f().emit(Op::SetGlobal(*sidx));
                }
                LValue::Field { sidx } => {
                    // Stack has: tbl
                    self.f().emit(Op::Dup);
                    self.f().emit(Op::GetField(*sidx));
                    self.parse_expr(1)?;
                    self.f().emit(arith);
                    self.f().emit(Op::SetField(*sidx));
                }
                LValue::Index => {
                    // Stack has: tbl, key -> stash in 2 temp slots to read + write without re-evaluating.
                    let t_slot = self.f().alloc_slot()?;
                    let k_slot = self.f().alloc_slot()?;
                    self.f().emit(Op::SetLocal(k_slot));
                    self.f().emit(Op::SetLocal(t_slot));
                    self.f().emit(Op::GetLocal(t_slot));
                    self.f().emit(Op::GetLocal(k_slot));
                    self.f().emit(Op::GetLocal(t_slot));
                    self.f().emit(Op::GetLocal(k_slot));
                    self.f().emit(Op::GetTable);
                    self.parse_expr(1)?;
                    self.f().emit(arith);
                    self.f().emit(Op::SetTable);
                }
            }
            return Ok(());
        }

        lvals.push(lv0);
        while *self.peek() == TokKind::Comma {
            self.advance();
            let (lv, was_call) = self.parse_suffixed_lval()?;
            if was_call || lv.is_none() {
                return Err(VmError::Parse(format!("line {}: invalid assignment target", self.line())));
            }
            lvals.push(lv.unwrap());
        }
        self.expect(&TokKind::Eq)?;
        let n = lvals.len();
        self.parse_expr_list_adjusted(n)?;
        // Values are on top of stack; targets' table/key operands sit underneath in forward order.
        // Pop values into temp slots if multiple targets have table/key on stack, or directly when simple.
        let any_indexed = lvals.iter().any(|l| matches!(l, LValue::Field { .. } | LValue::Index));
        if n == 1 || !any_indexed {
            for lv in lvals.iter().rev() {
                self.emit_set_var_lval(lv);
            }
        } else {
            let mut temps = Vec::with_capacity(n);
            for _ in 0..n {
                temps.push(self.f().alloc_slot()?);
            }
            for &ts in temps.iter().rev() {
                self.f().emit(Op::SetLocal(ts));
            }
            for (lv, &ts) in lvals.iter().zip(temps.iter()).rev() {
                self.f().emit(Op::GetLocal(ts));
                self.emit_set_var_lval(lv);
            }
        }
        Ok(())
    }

    /// Parses a prefix expression suitable as a statement (call or lvalue target).
    fn parse_suffixed_lval(&mut self) -> Result<(Option<LValue>, bool), VmError> {
        let mut lval: Option<LValue> = None;
        let mut was_call = false;
        match self.peek().clone() {
            TokKind::Ident(name) => {
                self.advance();
                let fidx = self.funcs.len() - 1;
                lval = Some(match self.resolve_var(fidx, &name) {
                    VarRes::Local(lidx) => LValue::Local(lidx),
                    VarRes::Upval(u) => LValue::Upval(u),
                    VarRes::Global => LValue::Global(self.f().intern_str(&name)),
                });
            }
            TokKind::LParen => {
                self.advance();
                self.parse_expr(1)?;
                self.expect(&TokKind::RParen)?;
            }
            other => {
                return Err(VmError::Parse(format!("line {}: unexpected token {:?} in statement", self.line(), other)));
            }
        }

        loop {
            match self.peek().clone() {
                TokKind::Dot => {
                    self.materialize_lval(&mut lval);
                    self.advance();
                    let field = self.expect_ident()?;
                    let sidx = self.f().intern_str(&field);
                    lval = Some(LValue::Field { sidx });
                    was_call = false;
                }
                TokKind::LBracket => {
                    self.materialize_lval(&mut lval);
                    self.advance();
                    self.parse_expr(1)?;
                    self.expect(&TokKind::RBracket)?;
                    lval = Some(LValue::Index);
                    was_call = false;
                }
                TokKind::Colon => {
                    self.materialize_lval(&mut lval);
                    self.advance();
                    let m = self.expect_ident()?;
                    let sidx = self.f().intern_str(&m);
                    self.f().emit(Op::GetMethod(sidx));
                    self.parse_call_args(1, 1)?;
                    lval = None;
                    was_call = true;
                }
                TokKind::LParen | TokKind::Str(_) | TokKind::LBrace => {
                    self.materialize_lval(&mut lval);
                    self.parse_call_args(0, 1)?;
                    lval = None;
                    was_call = true;
                }
                _ => break,
            }
        }
        Ok((lval, was_call))
    }

    fn materialize_lval(&mut self, lval: &mut Option<LValue>) {
        let Some(lv) = lval.take() else {
            return;
        };
        let fidx = self.funcs.len() - 1;
        match lv {
            LValue::Local(lidx) => {
                let (slot, cap) = {
                    let l = &self.funcs[fidx].locals[lidx];
                    (l.slot, l.is_captured)
                };
                if cap {
                    self.f().emit(Op::GetBoxedLocal(slot));
                } else {
                    let site = self.f().emit(Op::GetLocal(slot));
                    self.funcs[fidx].locals[lidx].get_sites.push(site);
                }
            }
            LValue::Upval(u) => {
                self.f().emit(Op::GetUpval(u));
            }
            LValue::Global(sidx) => {
                self.f().emit(Op::GetGlobal(sidx));
            }
            LValue::Field { sidx } => {
                self.f().emit(Op::GetField(sidx));
            }
            LValue::Index => {
                self.f().emit(Op::GetTable);
            }
        }
    }

    fn set_last_call_want(&mut self, new_want: u16) {
        if let Some(Op::Call { want, .. } | Op::CallMulti { want, .. } | Op::GetVararg { want }) =
            self.f().code.last_mut()
        {
            *want = new_want;
        }
    }

    fn fix_last_multi_to_one(&mut self) {
        self.set_last_call_want(1);
    }

    /// Parses comma-separated expressions and adjusts the stack to hold exactly `want_count` values.
    fn parse_expr_list_adjusted(&mut self, want_count: usize) -> Result<(), VmError> {
        let mut exprs = 0usize;
        let mut last_was_multi;
        loop {
            last_was_multi = self.parse_expr_maybe_multi()?;
            exprs += 1;
            if *self.peek() == TokKind::Comma {
                if last_was_multi {
                    self.fix_last_multi_to_one();
                }
                self.advance();
            } else {
                break;
            }
        }
        if exprs < want_count {
            let need = (want_count - exprs + 1) as u16;
            if last_was_multi {
                self.set_last_call_want(need);
            } else {
                for _ in exprs..want_count {
                    self.f().emit(Op::PushNil);
                }
            }
        } else {
            if last_was_multi {
                self.fix_last_multi_to_one();
            }
            if exprs > want_count {
                self.f().emit(Op::Pop((exprs - want_count) as u16));
            }
        }
        Ok(())
    }

    /// Parses an expression; returns `true` if the emitted top-level op leaves multi-return results (`MULTI_RET`).
    fn parse_expr_maybe_multi(&mut self) -> Result<bool, VmError> {
        let start_len = self.f().code.len();
        let is_multi = self.parse_subexpr(1, true)?;
        let _ = start_len;
        Ok(is_multi)
    }

    fn parse_expr(&mut self, min_prec: u8) -> Result<(), VmError> {
        let m = self.parse_subexpr(min_prec, false)?;
        if m {
            self.fix_last_multi_to_one();
        }
        Ok(())
    }

    fn bin_prec(k: &TokKind) -> Option<(u8, u8)> {
        // (left_prec, right_prec) — right_prec < left_prec means right-associative.
        match k {
            TokKind::Or => Some((1, 2)),
            TokKind::And => Some((3, 4)),
            TokKind::Lt | TokKind::Gt | TokKind::Le | TokKind::Ge | TokKind::NotEq | TokKind::EqEq => Some((5, 6)),
            TokKind::DotDot => Some((8, 7)), // right-associative
            TokKind::Plus | TokKind::Minus => Some((9, 10)),
            TokKind::Star | TokKind::Slash | TokKind::Percent => Some((11, 12)),
            TokKind::Caret => Some((15, 14)), // right-associative
            _ => None,
        }
    }

    fn parse_subexpr(&mut self, min_prec: u8, allow_multi: bool) -> Result<bool, VmError> {
        self.enter_depth()?;
        let mut is_multi = match self.peek().clone() {
            TokKind::Minus => {
                self.advance();
                self.parse_expr(13)?;
                self.f().emit(Op::Neg);
                false
            }
            TokKind::Not => {
                self.advance();
                self.parse_expr(13)?;
                self.f().emit(Op::Not);
                false
            }
            _ => self.parse_primary_and_suffixes(allow_multi)?,
        };

        while let Some((lprec, rprec)) = Self::bin_prec(self.peek()) {
            if lprec < min_prec {
                break;
            }
            if is_multi {
                self.fix_last_multi_to_one();
                is_multi = false;
            }
            let op = self.peek().clone();
            self.advance();
            match op {
                TokKind::And => {
                    let j = self.f().emit_jump(Op::JumpIfFalseKeep(0));
                    self.parse_expr(rprec)?;
                    self.f().patch_jump(j);
                }
                TokKind::Or => {
                    let j = self.f().emit_jump(Op::JumpIfTrueKeep(0));
                    self.parse_expr(rprec)?;
                    self.f().patch_jump(j);
                }
                _ => {
                    self.parse_expr(rprec)?;
                    let inst = match op {
                        TokKind::Plus => Op::Add,
                        TokKind::Minus => Op::Sub,
                        TokKind::Star => Op::Mul,
                        TokKind::Slash => Op::Div,
                        TokKind::Percent => Op::Mod,
                        TokKind::Caret => Op::Pow,
                        TokKind::DotDot => Op::Concat,
                        TokKind::EqEq => Op::Eq,
                        TokKind::NotEq => Op::Ne,
                        TokKind::Lt => Op::Lt,
                        TokKind::Le => Op::Le,
                        TokKind::Gt => Op::Gt,
                        TokKind::Ge => Op::Ge,
                        _ => unreachable!(),
                    };
                    self.f().emit(inst);
                }
            }
        }
        self.leave_depth();
        Ok(is_multi)
    }

    fn parse_primary_and_suffixes(&mut self, allow_multi: bool) -> Result<bool, VmError> {
        let mut is_multi = false;
        match self.peek().clone() {
            TokKind::Nil => {
                self.advance();
                self.f().emit(Op::PushNil);
                return Ok(false);
            }
            TokKind::True => {
                self.advance();
                self.f().emit(Op::PushBool(true));
                return Ok(false);
            }
            TokKind::False => {
                self.advance();
                self.f().emit(Op::PushBool(false));
                return Ok(false);
            }
            TokKind::Num(n) => {
                self.advance();
                self.f().emit(Op::PushNum(n));
                return Ok(false);
            }
            TokKind::Str(s) => {
                self.advance();
                let sidx = self.f().intern_str(&s);
                self.f().emit(Op::PushStr(sidx));
                // Allow string method syntax like `("foo"):lower()`? Only parenthesized in Lua, return false.
                return Ok(false);
            }
            TokKind::DotDotDot => {
                self.advance();
                let want = if allow_multi { MULTI_RET } else { 1 };
                self.f().emit(Op::GetVararg { want });
                return Ok(allow_multi);
            }
            TokKind::Function => {
                self.advance();
                let pid = self.parse_func_body(format!("<anon:{}>", self.line()), false)?;
                self.f().emit(Op::Closure(pid));
                return Ok(false);
            }
            TokKind::LBrace => {
                self.parse_table_ctor()?;
                return Ok(false);
            }
            TokKind::Ident(name) => {
                self.advance();
                self.emit_get_var(&name);
            }
            TokKind::LParen => {
                self.advance();
                self.parse_expr(1)?;
                self.expect(&TokKind::RParen)?;
            }
            other => {
                return Err(VmError::Parse(format!(
                    "line {}: unexpected token {:?} in expression",
                    self.line(),
                    other
                )));
            }
        }

        // Suffix chain: `.field`, `[expr]`, `:method(args)`, `(args)`, `"str"`, `{tbl}`
        loop {
            match self.peek().clone() {
                TokKind::Dot => {
                    if is_multi {
                        self.fix_last_multi_to_one();
                        is_multi = false;
                    }
                    self.advance();
                    let field = self.expect_ident()?;
                    let sidx = self.f().intern_str(&field);
                    self.f().emit(Op::GetField(sidx));
                }
                TokKind::LBracket => {
                    if is_multi {
                        self.fix_last_multi_to_one();
                        is_multi = false;
                    }
                    self.advance();
                    self.parse_expr(1)?;
                    self.expect(&TokKind::RBracket)?;
                    self.f().emit(Op::GetTable);
                }
                TokKind::Colon => {
                    if is_multi {
                        self.fix_last_multi_to_one();
                    }
                    self.advance();
                    let m = self.expect_ident()?;
                    let sidx = self.f().intern_str(&m);
                    self.f().emit(Op::GetMethod(sidx));
                    let want = if allow_multi { MULTI_RET } else { 1 };
                    self.parse_call_args(1, want)?;
                    is_multi = allow_multi;
                }
                TokKind::LParen | TokKind::Str(_) | TokKind::LBrace => {
                    if is_multi {
                        self.fix_last_multi_to_one();
                    }
                    let want = if allow_multi { MULTI_RET } else { 1 };
                    self.parse_call_args(0, want)?;
                    is_multi = allow_multi;
                }
                _ => break,
            }
        }
        Ok(is_multi)
    }

    fn parse_call_args(&mut self, extra_self: u16, want: u16) -> Result<(), VmError> {
        match self.peek().clone() {
            TokKind::LParen => {
                self.advance();
                if *self.peek() == TokKind::RParen {
                    self.advance();
                    self.f().emit(Op::Call { argc: extra_self, want });
                    return Ok(());
                }
                let mut count = extra_self;
                loop {
                    let was_multi = self.parse_expr_maybe_multi()?;
                    if *self.peek() == TokKind::Comma {
                        if was_multi {
                            self.fix_last_multi_to_one();
                        }
                        count += 1;
                        self.advance();
                    } else {
                        self.expect(&TokKind::RParen)?;
                        if was_multi {
                            self.f().emit(Op::CallMulti { fixed: count, want });
                        } else {
                            self.f().emit(Op::Call { argc: count + 1, want });
                        }
                        return Ok(());
                    }
                }
            }
            TokKind::Str(s) => {
                self.advance();
                let sidx = self.f().intern_str(&s);
                self.f().emit(Op::PushStr(sidx));
                self.f().emit(Op::Call { argc: extra_self + 1, want });
                Ok(())
            }
            TokKind::LBrace => {
                self.parse_table_ctor()?;
                self.f().emit(Op::Call { argc: extra_self + 1, want });
                Ok(())
            }
            other => Err(VmError::Parse(format!("line {}: expected call arguments, got {:?}", self.line(), other))),
        }
    }

    fn parse_table_ctor(&mut self) -> Result<(), VmError> {
        self.enter_depth()?;
        self.expect(&TokKind::LBrace)?;
        self.f().emit(Op::NewTable);
        let mut array_idx = 1u32;
        while *self.peek() != TokKind::RBrace {
            if *self.peek() == TokKind::LBracket {
                self.advance();
                self.parse_expr(1)?;
                self.expect(&TokKind::RBracket)?;
                self.expect(&TokKind::Eq)?;
                self.parse_expr(1)?;
                self.f().emit(Op::InitKeyVal);
            } else if matches!(self.peek(), TokKind::Ident(_)) && *self.peek_at(1) == TokKind::Eq {
                let k = self.expect_ident()?;
                self.advance(); // '='
                self.parse_expr(1)?;
                let sidx = self.f().intern_str(&k);
                self.f().emit(Op::InitField(sidx));
            } else {
                let was_multi = self.parse_expr_maybe_multi()?;
                let has_more = matches!(self.peek(), TokKind::Comma | TokKind::Semi);
                if has_more {
                    // Check if trailing separator before `}`!
                    let next_is_close = *self.peek_at(1) == TokKind::RBrace;
                    if was_multi && !next_is_close {
                        self.fix_last_multi_to_one();
                        self.f().emit(Op::InitArray(array_idx));
                        array_idx += 1;
                    } else if was_multi {
                        self.f().emit(Op::InitArrayMulti(array_idx));
                    } else {
                        self.f().emit(Op::InitArray(array_idx));
                        array_idx += 1;
                    }
                } else if was_multi {
                    self.f().emit(Op::InitArrayMulti(array_idx));
                } else {
                    self.f().emit(Op::InitArray(array_idx));
                    array_idx += 1;
                }
            }
            if matches!(self.peek(), TokKind::Comma | TokKind::Semi) {
                self.advance();
            } else {
                break;
            }
        }
        self.expect(&TokKind::RBrace)?;
        self.leave_depth();
        Ok(())
    }
}

enum VarRes {
    Local(usize),
    Upval(u16),
    Global,
}

/// Phase 182: a script that calls every transcendental maths entry point a map script can reach
/// (`math.sin/cos/tan/atan/atan2/log/exp/pow` and the `^` operator) on edge cases (zeros,
/// subnormals, infinities, NaN, huge arguments, multiples of pi/2) and on a seeded sweep over
/// many magnitudes, and returns every result as text. `tostring` prints the shortest form that
/// reads back to the same number, so the text fixes every result bit. `platform-proof` hashes it
/// on each platform (`math.lua_maths`) and a test pins the hash.
pub const MATHS_PROBE_SCRIPT: &str = r#"
local out = {}
local n = 0
local function put(v)
    n = n + 1
    out[n] = tostring(v)
end
local unary = { math.sin, math.cos, math.tan, math.atan, math.log, math.exp }
local edge = {
    0, 0.5, 1, -1, 2, -2, 0.1, -0.7,
    math.pi / 4, math.pi / 2, -math.pi / 2, math.pi, -math.pi, 3 * math.pi / 2, 2 * math.pi,
    100 * math.pi, 1e5 * math.pi / 2, 1e-8, -1e-8, 1e-300, 2.2250738585072014e-308,
    1e-310, -1e-310, 4.9406564584124654e-324, 1e22, -1e22, 1e100, 1e300, 1.7976931348623157e308,
    709.78, 710, -745, -746, 1000000.125, 1048576 * math.pi, math.huge, -math.huge, 0 / 0,
}
local function sweep(f)
    for i = 1, table.getn(edge) do
        f(edge[i])
    end
    -- A seeded sweep: Park-Miller LCG (exact in doubles), many magnitudes.
    local s = 20261212
    local scales = { 1e-9, 1e-3, 0.25, 1, 3, 10, 100, 1e4, 1e6, 1e9, 1e15, 1e300 }
    for i = 1, 600 do
        s = math.mod(s * 16807, 2147483647)
        f((s / 2147483647 - 0.5) * scales[math.mod(i, table.getn(scales)) + 1])
    end
end
sweep(function(x)
    for k = 1, table.getn(unary) do
        put(unary[k](x))
    end
    put(math.atan2(x, 0.75))
    put(math.atan2(-0.5, x))
    put(math.atan2(x, x))
    put(math.pow(math.abs(x), 1.5))
    put(math.abs(x) ^ -2.25)
    put(x ^ 3)
    put(2 ^ x)
    put(math.pow(x, 0.5))
end)
-- The pow cases with defined special results and the common script idioms.
local px = { 0, 1, -1, 2, -2, 0.5, 10, math.huge, -math.huge, 0 / 0, 1e-310, 1e300 }
local py = { 0, 1, -1, 2, 0.5, -0.5, 3, -3, 1023, 1075, -1075, math.huge, -math.huge, 0 / 0 }
for i = 1, table.getn(px) do
    for j = 1, table.getn(py) do
        put(px[i] ^ py[j])
    end
end
for d = 0, 360, 15 do
    local r = math.rad(d)
    put(math.sin(r))
    put(math.cos(r))
    put(math.deg(math.atan2(math.sin(r), math.cos(r))))
end
return table.concat(out, ","), n
"#;

/// Runs [`MATHS_PROBE_SCRIPT`] in a fresh VM and returns (FNV-1a 64 of the output text, number
/// of results, output text).
pub fn run_maths_probe() -> Result<(u64, usize, String), VmError> {
    struct NoHost;
    impl NativeHost for NoHost {
        fn call_native(&mut self, _vm: &mut LuaVm, _id: NativeId, _args: Vec<Val>) -> Result<NativeResult, VmError> {
            Ok(NativeResult::Values(Vec::new()))
        }
    }
    let limits = Limits { step_budget: 50_000_000, ..Limits::default() };
    let mut vm = LuaVm::new(0x0182_0182, limits);
    let cl = vm.compile(MATHS_PROBE_SCRIPT, "<maths-probe>", vm.globals)?;
    let res = vm.call_sync(Val::Func(cl), Vec::new(), &mut NoHost)?;
    let text = match res.first() {
        Some(Val::Str(s)) => s.clone(),
        other => return Err(VmError::Runtime(format!("maths probe returned {other:?}"))),
    };
    let count = res.get(1).and_then(Val::as_i64).unwrap_or(0) as usize;
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for &b in text.as_bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(0x0000_0100_0000_01B3);
    }
    Ok((h, count, text))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_fa_reads_priority_strings() {
        let cats = |s: &[&str]| s.iter().map(|c| c.to_string()).collect::<Vec<_>>();
        let m = |e: &str, c: &[&str]| CatExpr::parse_fa(e).matches(&cats(c));
        assert!(m("AIR MOBILE", &["AIR", "MOBILE"]));
        assert!(!m("AIR MOBILE", &["AIR"]));
        assert!(!m("AIR MOBILE", &["MOBILE", "LAND"]));
        assert!(m("AIR MOBILE -INTELLIGENCE", &["AIR", "MOBILE"]));
        assert!(!m("AIR MOBILE -INTELLIGENCE", &["AIR", "MOBILE", "INTELLIGENCE"]));
        assert!(m("TECH1 MOBILE, TECH2 MOBILE", &["TECH2", "MOBILE"]));
        assert!(!m("TECH1 MOBILE, TECH2 MOBILE", &["TECH3", "MOBILE"]));
        assert!(m("ALLUNITS", &[]));
        assert!(m("SPECIALHIGHPRI", &["SPECIALHIGHPRI"]));
        assert!(!m("SPECIALHIGHPRI", &["MOBILE"]));
        assert!(m("", &["MOBILE"]));
        assert!(m("air mobile", &["AIR", "MOBILE"]));
    }

    struct TestHost {
        log: Vec<String>,
    }

    const NAT_LOG: NativeId = HOST_NATIVE_BASE;
    const NAT_WAIT: NativeId = HOST_NATIVE_BASE + 1;
    const NAT_FORK: NativeId = HOST_NATIVE_BASE + 2;

    impl NativeHost for TestHost {
        fn call_native(&mut self, vm: &mut LuaVm, id: NativeId, args: Vec<Val>) -> Result<NativeResult, VmError> {
            match id {
                NAT_LOG => {
                    let s: Vec<String> = args.iter().map(Val::to_lua_string).collect();
                    self.log.push(s.join(" "));
                    Ok(NativeResult::Values(Vec::new()))
                }
                NAT_WAIT => {
                    let t = args.first().and_then(Val::as_i64).unwrap_or(1).max(1) as u64;
                    Ok(NativeResult::SleepTicks(t))
                }
                NAT_FORK => {
                    let f = args.first().cloned().unwrap_or(Val::Nil);
                    let rest = if args.len() > 1 { args[1..].to_vec() } else { Vec::new() };
                    let tid = vm.spawn_thread(f, rest)?;
                    Ok(NativeResult::Values(vec![Val::Thread(tid)]))
                }
                _ => Ok(NativeResult::Values(vec![Val::Nil])),
            }
        }
    }

    fn run(src: &str) -> Result<(Vec<Val>, Vec<String>), VmError> {
        let mut vm = LuaVm::new(42, Limits::default());
        vm.set_global("LOG", Val::Native(NAT_LOG))?;
        vm.set_global("WaitTicks", Val::Native(NAT_WAIT))?;
        vm.set_global("ForkThread", Val::Native(NAT_FORK))?;
        let cl = vm.compile(src, "<test>", vm.globals)?;
        let mut host = TestHost { log: Vec::new() };
        let res = vm.call_sync(Val::Func(cl), Vec::new(), &mut host)?;
        Ok((res, host.log))
    }

    /// Phase 182: every transcendental a script can reach (`math.sin/cos/tan/atan/atan2/log/exp/
    /// pow`, `^`) goes through `det_math`, so the probe's 9175 results are the same bits on
    /// every platform. A different hash here means script maths changed: a rules change.
    #[test]
    fn lua_maths_probe_is_pinned_and_uses_det_math() {
        let (hash, count, text) = run_maths_probe().unwrap();
        assert_eq!(count, 9175);
        assert_eq!(hash, 0xf4d7_7a75_f85a_76e4, "Lua maths probe moved");
        assert!(text.starts_with("0,1,0,0,-inf,1,"), "{}", &text[..40]);
        // Spot checks against det_math (and not the host) through the real VM.
        let src = "return math.sin(1e22), math.cos(1e22), math.tan(1.5), math.atan(0.7), \
                   math.atan2(-0.5, 3), math.log(10), math.exp(1), math.pow(2, 0.5), 10 ^ -0.3, 0 / 0";
        let (vals, _) = run(src).unwrap();
        use crate::det_math as d;
        let want = [
            d::sin(1e22),
            d::cos(1e22),
            d::tan(1.5),
            d::atan(0.7),
            d::atan2(-0.5, 3.0),
            d::ln(10.0),
            d::exp(1.0),
            d::pow(2.0, 0.5),
            d::pow(10.0, -0.3),
        ];
        for (i, w) in want.iter().enumerate() {
            assert_eq!(vals[i].as_f64().unwrap().to_bits(), w.to_bits(), "result {i}");
        }
        assert!(vals[9].as_f64().unwrap().is_nan());
    }

    #[test]
    fn lua50_dialect_features_and_closures() {
        let src = r#"
            # FA hash line comment
            local sum = 0
            local fns = {}
            for i = 1, 5 do
                if i == 3 then continue end
                sum += i
                table.insert(fns, function() return i * 10 end)
            end
            local t = { a = 1, b = 2, c = 3 }
            local keys = ""
            # Lua 5.0 table iteration without pairs()
            for k, v in t do
                if k != "b" then
                    keys = keys .. k .. v
                end
            end
            local function varf(first, ...)
                return first, arg.n, unpack(arg)
            end
            local a, n, b, c = varf("x", 7, 8)
            return sum, table.getn(fns), fns[1](), fns[4](), keys, a, n, b, c
        "#;
        let (vals, _) = run(src).unwrap();
        assert_eq!(
            vals,
            vec![
                Val::num(12.0),
                Val::num(4.0),
                Val::num(10.0),
                Val::num(50.0),
                Val::Str("a1c3".into()),
                Val::Str("x".into()),
                Val::num(2.0),
                Val::num(7.0),
                Val::num(8.0),
            ]
        );
    }

    #[test]
    fn coroutines_yield_and_resume_deterministically_and_clone() {
        let src = r#"
            local function worker(tag)
                LOG(tag .. ":start")
                WaitTicks(2)
                LOG(tag .. ":mid")
                WaitTicks(3)
                LOG(tag .. ":end")
            end
            ForkThread(worker, "A")
            ForkThread(worker, "B")
        "#;
        let mut vm = LuaVm::new(7, Limits::default());
        vm.set_global("LOG", Val::Native(NAT_LOG)).unwrap();
        vm.set_global("WaitTicks", Val::Native(NAT_WAIT)).unwrap();
        vm.set_global("ForkThread", Val::Native(NAT_FORK)).unwrap();
        let cl = vm.compile(src, "<co>", vm.globals).unwrap();
        let mut host = TestHost { log: Vec::new() };
        vm.call_sync(Val::Func(cl), Vec::new(), &mut host).unwrap();

        // Step ticks 0..=6, cloning the VM mid-flight at tick 2 to prove Clone parity!
        let mut cloned_vm = None;
        let mut cloned_host = TestHost { log: Vec::new() };
        for tick in 0..=6u64 {
            let n = vm.threads.len();
            for tid in 0..n as ThreadId {
                let run_now = match vm.threads[tid as usize].state {
                    ThreadState::Ready => true,
                    ThreadState::SleepingUntil(w) => tick >= w,
                    ThreadState::Dead => false,
                };
                if run_now && let ThreadStep::Yielded(dt) = vm.step_thread(tid, &mut host).unwrap() {
                    vm.threads[tid as usize].state = ThreadState::SleepingUntil(tick + dt);
                }
            }
            if tick == 2 {
                cloned_vm = Some(vm.clone());
                cloned_host.log = host.log.clone();
            }
        }
        let mut cvm = cloned_vm.unwrap();
        for tick in 3..=6u64 {
            let n = cvm.threads.len();
            for tid in 0..n as ThreadId {
                let run_now = match cvm.threads[tid as usize].state {
                    ThreadState::Ready => true,
                    ThreadState::SleepingUntil(w) => tick >= w,
                    ThreadState::Dead => false,
                };
                if run_now && let ThreadStep::Yielded(dt) = cvm.step_thread(tid, &mut cloned_host).unwrap() {
                    cvm.threads[tid as usize].state = ThreadState::SleepingUntil(tick + dt);
                }
            }
        }
        assert_eq!(host.log, vec!["A:start", "B:start", "A:mid", "B:mid", "A:end", "B:end"]);
        assert_eq!(host.log, cloned_host.log);
        assert_eq!(vm.digest(), cvm.digest());
    }

    #[test]
    fn sandbox_enforces_instruction_budget_memory_and_stack_depth() {
        let limits = Limits { step_budget: 5_000, ..Limits::default() };
        let mut vm = LuaVm::new(1, limits);
        let cl = vm.compile("while true do end", "<inf>", vm.globals).unwrap();
        let mut h = TestHost { log: Vec::new() };
        assert_eq!(vm.call_sync(Val::Func(cl), Vec::new(), &mut h), Err(VmError::BudgetExceeded));

        // Memory bomb via string concatenation.
        let mut vm2 = LuaVm::new(1, Limits { max_heap_bytes: 256 * 1024, ..Limits::default() });
        let cl2 = vm2.compile("local s = 'aaaaaaaa'; for i = 1, 30 do s = s .. s end", "<mem>", vm2.globals).unwrap();
        assert!(matches!(vm2.call_sync(Val::Func(cl2), Vec::new(), &mut h), Err(VmError::MemoryLimit(_))));

        // Recursion bomb.
        let mut vm3 = LuaVm::new(1, Limits::default());
        let cl3 = vm3.compile("local function f() return f() end; f()", "<rec>", vm3.globals).unwrap();
        assert_eq!(vm3.call_sync(Val::Func(cl3), Vec::new(), &mut h), Err(VmError::StackOverflow));

        // No os / io / debug / loadstring globals.
        assert_eq!(vm3.get_global("os"), Val::Nil);
        assert_eq!(vm3.get_global("io"), Val::Nil);
        assert_eq!(vm3.get_global("debug"), Val::Nil);
        assert_eq!(vm3.get_global("loadstring"), Val::Nil);
    }

    #[test]
    fn metatables_pcall_categories_and_module_env() {
        let mut vm = LuaVm::new(1, Limits::default());
        let env = vm.alloc_module_env().unwrap();
        let cl = vm
            .compile(
                r#"
                Exported = 42
                local proto = { mul = function(self, k) return self.x * k end }
                local obj = setmetatable({ x = 7 }, { __index = proto })
                local ok1, v1 = pcall(function() return obj:mul(6) end)
                local ok2, err = pcall(function() error("boom") end)
                return ok1, v1, ok2, err
            "#,
                "<mod>",
                env,
            )
            .unwrap();
        let mut h = TestHost { log: Vec::new() };
        let res = vm.call_sync(Val::Func(cl), Vec::new(), &mut h).unwrap();
        assert_eq!(res, vec![Val::Bool(true), Val::num(42.0), Val::Bool(false), Val::Str("boom".into())]);
        assert_eq!(vm.rawget(env, &Val::Str("Exported".into())), Val::num(42.0));
        assert_eq!(vm.get_global("Exported"), Val::Nil);

        let cat = CatExpr::Diff(Box::new(CatExpr::atom("AIR")), Box::new(CatExpr::atom("EXPERIMENTAL")));
        assert!(cat.matches(&["AIR".into(), "BOMBER".into()]));
        assert!(!cat.matches(&["AIR".into(), "EXPERIMENTAL".into()]));
    }

    #[test]
    fn parse_all_downloaded_community_lua_files_if_present() {
        let root = std::path::Path::new("fa-unpack/phase99-maps/extracted");
        if !root.is_dir() {
            return;
        }
        let maps = [
            "survival_5thdimension.v0001",
            "survival_5th_dimension_center_ee.v0007",
            "survival_extreme.v0002",
            "survival_horde.v0005",
            "survival_horde_ee.v0021",
            "aeon_illuminate_survival.v0011",
            "beach_survival_ee.v0005",
            "survival_versus.v0028",
            "adaptive_canis_river.v0001",
            "faf_coop_theban_colony.v0001",
        ];
        let mut count = 0usize;
        let mut stack: Vec<std::path::PathBuf> = maps.iter().map(|m| root.join(m)).filter(|p| p.is_dir()).collect();
        while let Some(dir) = stack.pop() {
            let Ok(rd) = std::fs::read_dir(&dir) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if p.file_name().is_some_and(|n| n == "spec") {
                        continue;
                    }
                    stack.push(p);
                } else if p.extension().is_some_and(|x| x.eq_ignore_ascii_case("lua")) {
                    let bytes = std::fs::read(&p).unwrap();
                    let src = String::from_utf8_lossy(&bytes);
                    let mut vm = LuaVm::new(1, Limits::default());
                    vm.compile(&src, &p.display().to_string(), vm.globals)
                        .unwrap_or_else(|e| panic!("failed to compile {}: {e}", p.display()));
                    count += 1;
                }
            }
        }
        assert!(count > 100, "expected >100 real community lua files, compiled {count}");
        eprintln!("compiled {count} real community .lua files cleanly!");
    }
}
