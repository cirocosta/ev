//! Executes bytecode with run-local state. Errors carry the failing op.

use super::compile::{Iter, Op, Release};
use super::recipe::Recipes;
use super::value::{self, Array, Value};
use super::{Budget, Host, MAX_CALL_ARGUMENTS, Program, json};
use std::cmp::Ordering as Order;
use std::fmt::Write as _;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};

type Fail = (String, Option<usize>);

/// Steps between cancellation polls and step-limit checks.
const CANCEL_INTERVAL: u64 = 1024;
/// Steps to encode one item of a collection; see [`charge_encoding`].
const ENCODED_ITEM: u64 = 8;
/// The most values a run's locals and operand stack may hold together when
/// a call opens another window. Without calls a program's length bounds
/// both; with them only this does. Between two calls the stack grows by at
/// most the operands one function's code can push, which its length bounds.
const LIVE_SLOTS: usize = 1 << 20;
/// Open iterations beyond this many start empty instead of reserving room
/// for a result as long as their input: reserving costs no steps, so
/// recursion could otherwise reserve its depth times the input.
const EAGER_FRAMES: usize = 16;

struct Frame {
    kind: Iter,
    items: Rc<Array>,
    next: usize,
    out: Vec<Value>,
    keys: Vec<Value>,
    total: f64,
}

/// Run-local state the rare ops in [`Vm::cold`] work on, away from the hot loop.
struct Vm<'a> {
    stack: Vec<Value>,
    frames: Vec<Frame>,
    budget: Budget,
    calls: u32,
    /// Bytes of call arguments so far; each is journaled verbatim.
    arguments: usize,
    recipes: Recipes,
    meter: Meter<'a>,
    program: &'a Program,
}

/// What watches a run between ops. The plain run's tracer is off, so its
/// hook compiles away and the loop is the same code as without one.
pub(crate) trait Trace {
    const ON: bool;
    /// Only debugger expressions can read a released slot.
    const INSPECT: bool = false;
    /// Called before the op at `pc` runs; true pauses the machine there.
    fn before(&mut self, pc: usize) -> bool;
}

pub(crate) struct NoTrace;
impl Trace for NoTrace {
    const ON: bool = false;
    #[inline]
    fn before(&mut self, _: usize) -> bool {
        false
    }
}

/// Why [`Machine::execute`] returned without an error.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Stop {
    /// The tracer paused the run before the op at the machine's `pc`.
    Paused,
    /// The program ran to its end; its result is on the stack.
    Done,
}

/// One run of a program. A tracer can pause it between any two ops, and
/// `execute` resumes it, so a debugger steps the same loop a plain run uses.
pub(crate) struct Machine<'a> {
    consts: Vec<Value>,
    /// Every open call's window of locals, the main expression's first.
    pub(crate) locals: Vec<Value>,
    /// Where the running function's window starts.
    pub(crate) base: usize,
    /// The callers to return to, outermost first.
    pub(crate) calls: Vec<Call>,
    /// The next op to run, or the op that failed.
    pub(crate) pc: usize,
    vm: Vm<'a>,
}

/// What [`Machine::spent`] reports.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Spent {
    pub(crate) steps: u64,
    pub(crate) values: u64,
    pub(crate) bytes: u64,
    pub(crate) calls: u32,
}

/// What a `Return` restores.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Call {
    /// The op after the caller's `Invoke`.
    pub(crate) resume: u32,
    /// Where the caller's window starts.
    pub(crate) base: u32,
}

/// Steps spent by a run. Every charge can stop it, so neither a straight run
/// of scans nor one long op outlives the step limit or a cancel request.
pub(super) struct Meter<'a> {
    steps: u64,
    /// The step count that next looks at the limit and cancel: an interval
    /// away, or the first count over the limit.
    check_at: u64,
    limit: u64,
    cancel: &'a AtomicBool,
}

impl Meter<'_> {
    #[inline]
    pub(super) fn charge(&mut self, steps: u64) -> Result<(), String> {
        self.steps += steps;
        if self.steps >= self.check_at {
            self.check()
        } else {
            Ok(())
        }
    }

    #[cold]
    fn check(&mut self) -> Result<(), String> {
        if self.steps > self.limit {
            return Err(super::steps_exceeded(self.limit));
        }
        if self.cancelled() {
            return Err("cancelled".into());
        }
        self.check_at = (self.steps + CANCEL_INTERVAL).min(self.limit.saturating_add(1));
        Ok(())
    }

    pub(super) fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Acquire)
    }
}

/// Whether dropping the value frees nothing, so that forgetting it is enough.
#[inline]
fn plain(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Bool(_) | Value::Num(_))
}

/// Drops a value without calling drop glue for variants that own nothing.
#[inline]
fn release(value: Value) {
    if plain(&value) {
        std::mem::forget(value);
    } else {
        drop(value);
    }
}

/// Drops the value on top of the stack where it lies. Popping it first
/// moves it, and the optimizer does not always keep that copy behind the
/// check for a value that owns nothing; here no path copies.
#[inline]
fn discard(stack: &mut Vec<Value>) {
    let top = stack
        .len()
        .checked_sub(1)
        .expect("compiled stack effects balance");
    if plain(&stack[top]) {
        std::mem::forget(stack.pop());
    } else {
        stack.truncate(top);
    }
}

/// Replaces a slot's value, dropping the old one where it lies; see
/// [`discard`].
#[inline]
fn put(slot: &mut Value, value: Value) {
    if plain(slot) {
        std::mem::forget(std::mem::replace(slot, value));
    } else {
        *slot = value;
    }
}

pub fn run(program: &Program, host: &mut dyn Host, cancel: &AtomicBool) -> Result<String, Fail> {
    let mut machine = Machine::new(program, cancel);
    machine
        .execute(host, &mut NoTrace)
        .map_err(|(message, op)| (machine.with_caller(message), op))?;
    machine.result()
}

impl<'a> Machine<'a> {
    /// Adds the call in the main expression, even through recursion.
    pub(crate) fn with_caller(&self, mut message: String) -> String {
        if let Some(call) = self.calls.first() {
            let program = self.vm.program;
            let at = call.resume as usize - 1;
            if let Some(index) = program.ops[at].invoked()
                && let Some((line, column)) =
                    super::Error::at(String::new(), &program.lines, program.marks[at].at).at
            {
                let name = &program.functions[index as usize].name;
                let _ = write!(
                    message,
                    " (while running ({name} ...) at line {line}, column {column})"
                );
            }
        }
        message
    }

    pub(crate) fn new(program: &'a Program, cancel: &'a AtomicBool) -> Self {
        let limits = &program.limits;
        Self {
            consts: program.consts.iter().map(super::Const::value).collect(),
            locals: vec![Value::Null; program.slots],
            base: 0,
            calls: Vec::new(),
            pc: program.entry as usize,
            vm: Vm {
                stack: Vec::with_capacity(16),
                frames: Vec::new(),
                budget: Budget::new(limits),
                calls: 0,
                arguments: 0,
                recipes: Recipes::default(),
                meter: Meter {
                    steps: 0,
                    check_at: CANCEL_INTERVAL.min(limits.steps.saturating_add(1)),
                    limit: limits.steps,
                    cancel,
                },
                program,
            },
        }
    }

    /// Runs until the program ends, fails, or the tracer pauses it. A failed
    /// machine keeps its state for inspection and cannot run further.
    pub(crate) fn execute<T: Trace>(
        &mut self,
        host: &mut dyn Host,
        trace: &mut T,
    ) -> Result<Stop, Fail> {
        let outcome = Self::dispatch(
            &mut self.vm,
            &self.consts,
            &mut self.locals,
            &mut self.calls,
            &mut self.base,
            &mut self.pc,
            host,
            trace,
        );
        if let Err((_, Some(pc))) = &outcome {
            self.pc = *pc;
        }
        outcome
    }

    /// The machine's parts come as separate arguments, each known to alias
    /// no other, so a call the loop makes with one of them cannot have
    /// changed the rest, and the loop need not read those again after it.
    #[expect(
        clippy::too_many_lines,
        clippy::too_many_arguments,
        reason = "hot ops stay in one dispatch loop, over state it owns alone"
    )]
    #[inline]
    fn dispatch<T: Trace>(
        vm: &mut Vm<'a>,
        consts: &[Value],
        locals: &mut Vec<Value>,
        calls: &mut Vec<Call>,
        start: &mut usize,
        resume: &mut usize,
        host: &mut dyn Host,
        trace: &mut T,
    ) -> Result<Stop, Fail> {
        let ops = &vm.program.ops[..];
        let mut pc = *resume;
        let mut base = *start;
        loop {
            // the running function's locals, as a slice: only a call or a
            // return moves or grows them, and those leave the inner loop, so
            // inside it the slice is fixed, and an access to a local does
            // not go back to the vector that a call resizes.
            let window = &mut locals[base..];
            let entered = loop {
                let Some(&op) = ops.get(pc) else {
                    *resume = pc;
                    return Ok(Stop::Done);
                };
                if T::ON && trace.before(pc) {
                    *resume = pc;
                    return Ok(Stop::Paused);
                }
                let stack = &mut vm.stack;
                match op {
                    Op::Const(i) => stack.push(consts[i as usize].clone()),
                    Op::Load(slot) => {
                        let value = &window[slot as usize];
                        if T::INSPECT && matches!(value, Value::Released) {
                            return Err((
                                "variable was released before this stop".into(),
                                Some(pc),
                            ));
                        }
                        stack.push(value.clone());
                    }
                    Op::Store(slot) => put(&mut window[slot as usize], pop(stack)),
                    Op::Clear(slot) => put(&mut window[slot as usize], Value::Null),
                    Op::Pop => discard(stack),
                    Op::Jump(target) => {
                        pc = target as usize;
                        continue;
                    }
                    Op::BatchMap(tool, target) => {
                        if matches!(stack.last(), Some(Value::Arr(array)) if !array.items.is_empty() && array.depth < value::MAX_DEPTH)
                        {
                            let Value::Str(name) = &consts[tool as usize] else {
                                unreachable!("literal tool name")
                            };
                            if vm.meter.cancelled() {
                                return Err(("cancelled".into(), Some(pc)));
                            }
                            if host.can_defer(name, true).map_err(|e| (e, Some(pc)))? {
                                pc = target as usize;
                                continue;
                            }
                        }
                    }
                    Op::Charge(cost) => vm
                        .meter
                        .charge(u64::from(cost))
                        .map_err(|e| (e, Some(pc)))?,
                    Op::Loop(target, cost) => {
                        // loops charge their passes here; other code runs at most once.
                        vm.meter
                            .charge(u64::from(cost))
                            .map_err(|e| (e, Some(pc)))?;
                        pc = target as usize;
                        continue;
                    }
                    Op::BranchFalse(target) | Op::BranchTrue(target) => {
                        let Some(&Value::Bool(b)) = stack.last() else {
                            return Err(("conditions must be booleans".into(), Some(pc)));
                        };
                        discard(stack);
                        if b == matches!(op, Op::BranchTrue(_)) {
                            pc = target as usize;
                            continue;
                        }
                    }
                    Op::Bool => {
                        if !matches!(stack.last(), Some(Value::Bool(_))) {
                            return Err(("and/or operands must be booleans".into(), Some(pc)));
                        }
                    }
                    Op::Add | Op::Sub | Op::Mul | Op::Div => {
                        let n = stack.len();
                        let (Value::Num(x), Value::Num(y)) = (&stack[n - 2], &stack[n - 1]) else {
                            return Err((arithmetic_error(&stack[n - 2], &stack[n - 1]), Some(pc)));
                        };
                        let result = match op {
                            Op::Add => x + y,
                            Op::Sub => x - y,
                            Op::Mul => x * y,
                            _ if *y == 0.0 => return Err(("division by zero".into(), Some(pc))),
                            _ => x / y,
                        };
                        if result.abs() > value::MAX_SAFE {
                            past_safe(*x, *y, result).map_err(|e| (e, Some(pc)))?;
                        }
                        discard(stack);
                        put(&mut stack[n - 2], Value::Num(result));
                    }
                    Op::Lt | Op::Gt | Op::Le | Op::Ge => {
                        let n = stack.len();
                        if let (Value::Str(x), Value::Str(y)) = (&stack[n - 2], &stack[n - 1]) {
                            vm.meter
                                .charge((x.len().min(y.len()) / 16) as u64)
                                .map_err(|e| (e, Some(pc)))?;
                        }
                        let order =
                            compare(&stack[n - 2], &stack[n - 1]).map_err(|e| (e, Some(pc)))?;
                        let b = match op {
                            Op::Lt => order == Order::Less,
                            Op::Gt => order == Order::Greater,
                            Op::Le => order != Order::Greater,
                            _ => order != Order::Less,
                        };
                        discard(stack);
                        put(&mut stack[n - 2], Value::Bool(b));
                    }
                    Op::Eq => {
                        let n = stack.len();
                        stack[n - 2].concrete().map_err(|e| (e, Some(pc)))?;
                        stack[n - 1].concrete().map_err(|e| (e, Some(pc)))?;
                        vm.meter
                            .charge(equal_cost(&stack[n - 2], &stack[n - 1]))
                            .map_err(|e| (e, Some(pc)))?;
                        let equal = value::equal(&stack[n - 2], &stack[n - 1]).ok_or_else(|| {
                            (
                                format!("= compares scalars; arrays and objects are not comparable; got {} and {}. Compare selected scalar fields, not whole collections; do not use equality as an unknown-type probe", stack[n - 2].kind(), stack[n - 1].kind()),
                                Some(pc),
                            )
                        })?;
                        discard(stack);
                        put(&mut stack[n - 2], Value::Bool(equal));
                    }
                    Op::Not => match stack.last_mut() {
                        Some(Value::Bool(b)) => *b = !*b,
                        _ => return Err(("not needs a boolean".into(), Some(pc))),
                    },
                    Op::Get(n) => {
                        let base = stack.len() - n as usize - 1;
                        let mut current = &stack[base];
                        let projected;
                        for (segment, key) in stack[base + 1..].iter().enumerate() {
                            if let Value::Recipe(reference) = current {
                                let (id, path) = reference.parts();
                                projected = super::recipe::project(
                                    id,
                                    path,
                                    &stack[base + 1 + segment..],
                                    &mut vm.budget,
                                    &mut vm.meter,
                                )
                                .map_err(|e| (e, Some(pc)))?;
                                current = &projected;
                                break;
                            }
                            current = get(current, key, segment + 1, &mut vm.meter)
                                .map_err(|e| (e, Some(pc)))?;
                        }
                        let found = current.clone();
                        stack.truncate(base + 1);
                        put(&mut stack[base], found);
                    }
                    Op::Next(slot, target) => {
                        let frame = vm.frames.last_mut().expect("compiled iteration");
                        if let Some(item) = frame.items.items.get(frame.next) {
                            put(&mut window[slot as usize], item.clone());
                            frame.next += 1;
                        } else {
                            pc = target as usize;
                            continue;
                        }
                    }
                    Op::Collect => vm.collect().map_err(|e| (e, Some(pc)))?,
                    Op::Assoc(release) => {
                        // drop dead owners before deciding whether to copy the object.
                        release_locals::<T>(window, release);
                        vm.cold(op, host).map_err(|e| (e, Some(pc)))?;
                    }
                    Op::Invoke(index) => break Some(index),
                    Op::InvokeStore(index, slot) => {
                        release_locals::<T>(window, Release::Slot(slot));
                        break Some(index);
                    }
                    Op::Return => break None,
                    op => vm.cold(op, host).map_err(|e| (e, Some(pc)))?,
                }
                pc += 1;
            };
            if let Some(index) = entered {
                let function = &vm.program.functions[index as usize];
                // before the window exists: a call that cannot be paid for allocates nothing.
                vm.meter
                    .charge(u64::from(function.cost))
                    .map_err(|e| (e, Some(pc)))?;
                let slots = function.slots as usize;
                if calls.len() >= vm.program.limits.frames as usize
                    || locals.len() + vm.stack.len() + slots > LIVE_SLOTS
                {
                    return Err((too_deep(&function.name, calls.len()), Some(pc)));
                }
                let callee = locals.len();
                locals.resize(callee + slots, Value::Null);
                for slot in (0..function.params.len()).rev() {
                    locals[callee + slot] = pop(&mut vm.stack);
                }
                calls.push(Call {
                    resume: to_u32(pc + 1),
                    base: to_u32(base),
                });
                base = callee;
                pc = function.entry as usize;
            } else {
                let call = calls.pop().expect("compiled call");
                for value in locals.drain(base..) {
                    release(value);
                }
                base = call.base as usize;
                pc = call.resume as usize;
            }
            *start = base;
        }
    }

    /// The value on top of the operand stack: what the last op produced.
    pub(crate) fn top(&self) -> Option<&Value> {
        self.vm.stack.last()
    }

    /// Each open iteration, outermost first: its kind, how many items it has
    /// taken, and how many it has.
    pub(crate) fn iterations(&self) -> impl Iterator<Item = (Iter, usize, usize)> {
        self.vm
            .frames
            .iter()
            .map(|frame| (frame.kind, frame.next, frame.items.items.len()))
    }

    /// The logical work spent so far.
    pub(crate) fn spent(&self) -> Spent {
        let (values, bytes) = self.vm.budget.spent();
        Spent {
            steps: self.vm.meter.steps,
            values,
            bytes,
            calls: self.vm.calls,
        }
    }

    /// The finished program's value as compact JSON. Call it once, after
    /// `execute` returned [`Stop::Done`].
    pub(crate) fn result(&mut self) -> Result<String, Fail> {
        let limits = &self.vm.program.limits;
        let result = pop(&mut self.vm.stack);
        result.concrete().map_err(|e| (e, None))?;
        let mut out = String::new();
        if value::encode_within(&result, &mut out, limits.output).is_err() {
            return Err((
                format!(
                    "final result exceeds the {} byte limit; return a smaller summary, not raw data",
                    limits.output
                ),
                None,
            ));
        }
        Ok(out)
    }
}

impl Vm<'_> {
    #[inline]
    fn collect(&mut self) -> Result<(), String> {
        let stack = &mut self.stack;
        let frame = self.frames.last_mut().expect("compiled iteration");
        let top = stack.last().expect("compiled stack effects balance");
        match frame.kind {
            Iter::Map => frame.out.push(pop(stack)),
            Iter::Filter => {
                match top {
                    Value::Bool(true) => frame.out.push(frame.items.items[frame.next - 1].clone()),
                    Value::Bool(false) => {}
                    _ => return Err("filter predicates must return booleans".into()),
                }
                discard(stack);
            }
            Iter::Sort | Iter::Group => {
                frame.out.push(frame.items.items[frame.next - 1].clone());
                frame.keys.push(pop(stack));
            }
            Iter::Sum => match top {
                &Value::Num(n) => {
                    let total = frame.total + n;
                    if total.abs() > value::MAX_SAFE {
                        past_safe(frame.total, n, total)?;
                    }
                    frame.total = total;
                    discard(stack);
                }
                Value::Null => {
                    return Err("sum needs numbers, not null; handle null explicitly in the sum body if the task defines a default. get-or preserves present null".into());
                }
                big @ Value::Big(_) => return Err(arithmetic_error(big, &Value::Null)),
                other => return Err(format!("sum needs numbers, not {}", other.kind())),
            },
            Iter::Reduce => unreachable!("reduce stores its accumulator"),
        }
        Ok(())
    }

    #[inline(never)]
    #[expect(clippy::too_many_lines, reason = "one match maps every rare op")]
    fn cold(&mut self, op: Op, host: &mut dyn Host) -> Result<(), String> {
        // these scan or build data; charge their operands, not what lies beneath.
        let operands = match op {
            Op::Keys | Op::Json | Op::Reverse | Op::Flatten | Op::Has => 1,
            Op::Split
            | Op::Join
            | Op::Contains
            | Op::Call
            | Op::DeferCall
            | Op::TryCall
            | Op::Defer => 2,
            Op::Assoc(_) => 3,
            Op::Concat(n) | Op::Num(n) => n as usize,
            _ => 0,
        };
        self.meter
            .charge(self.stack.iter().rev().take(operands).map(cost).sum())?;
        let stack = &mut self.stack;
        let budget = &mut self.budget;
        match op {
            Op::List(n) => {
                let items = stack.split_off(stack.len() - n as usize);
                budget.values(items.len() + 1)?;
                stack.push(Value::array(items)?);
            }
            Op::Object(n) => {
                let pairs = stack.split_off(stack.len() - 2 * n as usize);
                budget.values(pairs.len() / 2 + 1)?;
                let mut entries = Vec::with_capacity(n as usize);
                let mut pairs = pairs.into_iter();
                while let (Some(key), Some(item)) = (pairs.next(), pairs.next()) {
                    let Value::Str(key) = key else {
                        return Err(format!("object keys must be strings, not {}", key.kind()));
                    };
                    entries.push((key, item));
                }
                let keys = entries.iter().map(|(k, _)| (k.len() / 16) as u64).sum();
                self.meter.charge(sort_cost(keys, entries.len()))?;
                stack.push(Value::object(entries)?);
            }
            Op::Has => {
                let key = pop(stack);
                let container = pop(stack);
                let found = match (&container, &key) {
                    (Value::Obj(o), Value::Str(k)) => o.get(k).is_some(),
                    (Value::Arr(a), Value::Num(i)) => index(*i, a.items.len()).is_some(),
                    // an exact token lies beyond any index.
                    (Value::Arr(_), Value::Big(_)) => false,
                    _ => {
                        return Err(format!(
                            "has needs an object and string key, or an array and index; got {} and {}",
                            container.kind(),
                            key.kind()
                        ));
                    }
                };
                stack.push(Value::Bool(found));
            }
            Op::Len => {
                let n = match pop(stack) {
                    Value::Arr(a) => a.items.len(),
                    Value::Obj(o) => o.entries.len(),
                    Value::Str(s) => s.len(),
                    other => {
                        return Err(format!(
                            "len needs an array, object, or string, not {}",
                            other.kind()
                        ));
                    }
                };
                stack.push(Value::Num(count(n)));
            }
            Op::Type => {
                let value = pop(stack);
                value.concrete()?;
                let kind = value.kind();
                budget.values(1)?;
                budget.bytes(kind.len())?;
                stack.push(Value::str(kind));
            }
            Op::Keys => {
                let Value::Obj(o) = pop(stack) else {
                    return Err("keys needs an object".into());
                };
                budget.values(o.entries.len() + 1)?;
                let keys = o
                    .entries
                    .iter()
                    .map(|(k, _)| Value::Str(k.clone()))
                    .collect();
                stack.push(Value::array(keys)?);
            }
            Op::Json => {
                let Value::Str(text) = pop(stack) else {
                    return Err("json needs a string".into());
                };
                stack.push(json::parse(&text, budget)?);
            }
            Op::Str => {
                let v = pop(stack);
                v.concrete()?;
                let s = match v {
                    Value::Str(s) => Value::Str(s),
                    other => {
                        charge_encoding(&other, &mut self.meter)?;
                        let mut out = String::new();
                        value::encode_within(&other, &mut out, budget.room())
                            .map_err(|()| budget.overflow())?;
                        budget.bytes(out.len())?;
                        budget.values(1)?;
                        Value::Str(Rc::from(out))
                    }
                };
                stack.push(s);
            }
            Op::Concat(n) => {
                let parts = stack.split_off(stack.len() - n as usize);
                stack.push(concat(parts, budget)?);
            }
            Op::Split => {
                let sep = pop(stack);
                let text = pop(stack);
                let (Value::Str(text), Value::Str(sep)) = (text, sep) else {
                    return Err("split needs a string and a string separator".into());
                };
                if sep.is_empty() {
                    return Err("split needs a non-empty separator".into());
                }
                budget.values(text.matches(&*sep).count() + 2)?;
                budget.bytes(text.len())?;
                let parts: Vec<Value> = text.split(&*sep).map(Value::str).collect();
                stack.push(Value::array(parts)?);
            }
            Op::Join => {
                let sep = pop(stack);
                let items = pop(stack);
                items.concrete()?;
                let (Value::Arr(items), Value::Str(sep)) = (&items, &sep) else {
                    return Err(format!(
                        "join needs an array of strings and a string separator; got {} and {}",
                        items.kind(),
                        sep.kind()
                    ));
                };
                let parts = items
                    .items
                    .iter()
                    .enumerate()
                    .map(|(i, item)| match item {
                        Value::Str(s) => Ok(&**s),
                        other => Err(format!(
                            "join needs strings, but item {i} is {}; convert it with (str v)",
                            other.kind()
                        )),
                    })
                    .collect::<Result<Vec<&str>, String>>()?;
                let size = parts.iter().map(|part| part.len()).sum::<usize>()
                    + sep.len() * parts.len().saturating_sub(1);
                // the operand charge above sees only the item count.
                self.meter.charge((size / 16) as u64)?;
                budget.bytes(size)?;
                budget.values(1)?;
                stack.push(Value::Str(Rc::from(parts.join(&**sep))));
            }
            Op::Contains => {
                let needle = pop(stack);
                let haystack = pop(stack);
                haystack.concrete()?;
                needle.concrete()?;
                let found = match (&haystack, &needle) {
                    (Value::Str(h), Value::Str(n)) => h.contains(&**n),
                    (Value::Arr(a), _) => {
                        let mut found = false;
                        for item in &a.items {
                            self.meter.charge(equal_cost(item, &needle))?;
                            if value::equal(item, &needle)
                                .ok_or("contains: values are not comparable; compare scalar fields instead")?
                            {
                                found = true;
                                break;
                            }
                        }
                        found
                    }
                    _ => {
                        return Err(
                            "contains needs a string and string, or an array and value".into()
                        );
                    }
                };
                stack.push(Value::Bool(found));
            }
            Op::Slice => {
                let end = pop(stack);
                let start = pop(stack);
                let v = pop(stack);
                stack.push(slice(&v, &start, &end, budget, &mut self.meter)?);
            }
            Op::Reverse => {
                let Value::Arr(array) = pop(stack) else {
                    return Err("reverse needs an array".into());
                };
                budget.values(array.items.len() + 1)?;
                let items = match Rc::try_unwrap(array) {
                    Ok(array) => array.items,
                    Err(shared) => shared.items.clone(),
                };
                stack.push(Value::array(items.into_iter().rev().collect())?);
            }
            Op::Flatten => {
                let array = match pop(stack) {
                    Value::Arr(array) => array,
                    other => return Err(format!("flatten needs an array, not {}", other.kind())),
                };
                let size: usize = array
                    .items
                    .iter()
                    .map(|item| match item {
                        Value::Arr(inner) => inner.items.len(),
                        _ => 1,
                    })
                    .sum();
                // the operand charge above sees only the outer array.
                self.meter.charge(size as u64)?;
                budget.values(size + 1)?;
                let mut out = Vec::with_capacity(size);
                for item in &array.items {
                    match item {
                        Value::Arr(inner) => out.extend(inner.items.iter().cloned()),
                        other => out.push(other.clone()),
                    }
                }
                stack.push(Value::array(out)?);
            }
            Op::Assoc(_) => {
                let item = pop(stack);
                let key = pop(stack);
                let (Value::Obj(mut object), Value::Str(key)) = (pop(stack), key) else {
                    return Err("assoc needs an object and a string key".into());
                };
                let copied = if Rc::strong_count(&object) == 1 {
                    0
                } else {
                    object.entries.len()
                };
                budget.values(copied + 1)?;
                Rc::make_mut(&mut object).assoc(key, item)?;
                stack.push(Value::Obj(object));
            }
            Op::GetOr => {
                let fallback = pop(stack);
                let key = pop(stack);
                let container = pop(stack);
                self.meter.charge(cost(&key))?;
                let found = match (&container, &key) {
                    (Value::Obj(o), Value::Str(k)) => o.get(k).cloned(),
                    (Value::Arr(a), Value::Num(i)) => {
                        index(*i, a.items.len()).map(|i| a.items[i].clone())
                    }
                    (Value::Arr(_), Value::Big(_)) => None,
                    _ => {
                        return Err(format!(
                            "get-or needs an object and string key, or an array and index; got {} and {}",
                            container.kind(),
                            key.kind()
                        ));
                    }
                };
                stack.push(found.unwrap_or(fallback));
            }
            Op::Round(n) => {
                let decimals = if n == 2 { Some(pop(stack)) } else { None };
                let rounded = match pop(stack) {
                    Value::Num(x) => Value::Num(round(x, decimals.as_ref())?),
                    // an exact integer token is already whole.
                    big @ Value::Big(_) => {
                        round(0.0, decimals.as_ref())?;
                        big
                    }
                    _ => return Err("round needs a number".into()),
                };
                stack.push(rounded);
            }
            Op::Floor | Op::Ceil => {
                let down = op == Op::Floor;
                let result = match pop(stack) {
                    Value::Num(x) => Value::Num(if down { x.floor() } else { x.ceil() }),
                    // an exact integer token is already whole.
                    big @ Value::Big(_) => big,
                    other => {
                        let name = if down { "floor" } else { "ceil" };
                        return Err(format!("{name} needs a number, not {}", other.kind()));
                    }
                };
                stack.push(result);
            }
            Op::Num(n) => {
                let fallback = (n == 2).then(|| pop(stack));
                let v = pop(stack);
                v.concrete()?;
                let parsed = match &v {
                    Value::Num(_) | Value::Big(_) => Some(v.clone()),
                    Value::Str(text) => {
                        budget.bytes(text.len())?;
                        budget.values(1)?;
                        numeric(text)
                    }
                    _ => None,
                };
                stack.push(match (parsed, fallback) {
                    (Some(number), _) => number,
                    (None, Some(fallback)) => fallback,
                    (None, None) => return Err(not_numeric(&v)),
                });
            }
            Op::Defer => {
                let arguments = pop(stack);
                let name = pop(stack);
                stack.push(self.recipes.defer(
                    &name,
                    &arguments,
                    host,
                    budget,
                    &self.program.limits,
                )?);
            }
            Op::Resolve => {
                let value = pop(stack);
                let resolved = self.recipes.resolve(
                    &value,
                    host,
                    budget,
                    &mut self.calls,
                    self.program.limits.calls,
                    &mut self.meter,
                )?;
                stack.push(resolved);
            }
            Op::Call | Op::DeferCall | Op::TryCall => {
                let arguments = pop(stack);
                let name = pop(stack);
                let form = if op == Op::TryCall {
                    "try-call"
                } else {
                    "call"
                };
                let Value::Str(name) = name else {
                    return Err(format!("{form} needs a tool name string"));
                };
                if !matches!(arguments, Value::Obj(_)) {
                    return Err(format!("{form} needs an argument object"));
                }
                arguments.concrete()?;
                let limit = self.program.limits.calls;
                if self.calls >= limit {
                    return Err(super::calls_exceeded(limit, "tool calls"));
                }
                if self.meter.cancelled() {
                    return Err("cancelled".into());
                }
                self.calls += 1;
                let room = MAX_CALL_ARGUMENTS - self.arguments;
                let mut encoded = String::new();
                value::encode_within(&arguments, &mut encoded, room.min(budget.room())).map_err(
                    |()| {
                        if room < budget.room() {
                            format!("program exceeds {MAX_CALL_ARGUMENTS} call argument bytes")
                        } else {
                            budget.overflow()
                        }
                    },
                )?;
                self.arguments += encoded.len();
                budget.bytes(encoded.len())?;
                stack.push(match op {
                    Op::DeferCall => self.recipes.register(&name, encoded, true, budget)?,
                    Op::TryCall => tried(host.try_call(&name, &encoded)?, budget)?,
                    _ => envelope(host.call(&name, &encoded)?, budget)?,
                });
            }
            Op::Start(kind) => {
                let items = match pop(stack) {
                    Value::Arr(items) => items,
                    Value::Obj(_) => {
                        return Err(
                            "iteration needs an array, not object; select its array field with get, or iterate its (keys object) if you need field names"
                                .into(),
                        );
                    }
                    other => return Err(format!("iteration needs an array, not {}", other.kind())),
                };
                let capacity = if matches!(kind, Iter::Reduce | Iter::Sum)
                    || self.frames.len() >= EAGER_FRAMES
                {
                    0
                } else {
                    items.items.len()
                };
                self.frames.push(Frame {
                    kind,
                    items,
                    next: 0,
                    out: Vec::with_capacity(capacity),
                    keys: Vec::with_capacity(if matches!(kind, Iter::Sort | Iter::Group) {
                        capacity
                    } else {
                        0
                    }),
                    total: 0.0,
                });
            }
            Op::End => {
                let frame = self.frames.pop().expect("compiled iteration");
                let out = match frame.kind {
                    Iter::Reduce => None,
                    Iter::Sort => {
                        let keys = frame.keys.iter().map(cost).sum();
                        self.meter.charge(sort_cost(keys, frame.keys.len()))?;
                        Some(sort(frame.out, &frame.keys)?)
                    }
                    Iter::Group => {
                        // the groups keep every item, in one more array each.
                        budget.values(frame.out.len() + 1)?;
                        let groups = group(frame.out, frame.keys, &mut self.meter)?;
                        budget.values(groups.len())?;
                        stack.push(Value::object_sorted(groups)?);
                        None
                    }
                    Iter::Map | Iter::Filter => Some(frame.out),
                    Iter::Sum => {
                        stack.push(Value::Num(frame.total));
                        None
                    }
                };
                if let Some(out) = out {
                    budget.values(out.len() + 1)?;
                    stack.push(Value::array(out)?);
                }
            }
            _ => unreachable!("hot ops run in the dispatch loop"),
        }
        Ok(())
    }
}

/// Both are bounded far below `u32::MAX`: ops by the instruction limit, and
/// windows by [`LIVE_SLOTS`].
fn to_u32(n: usize) -> u32 {
    u32::try_from(n).expect("bounded by the run's limits")
}

#[cold]
fn too_deep(name: &str, depth: usize) -> String {
    format!(
        "calls nest too deep: {name} was called {depth} calls down; recursion must stop, so check its base case, or loop over the data with reduce"
    )
}

#[cold]
#[inline(never)]
fn release_locals<T: Trace>(window: &mut [Value], release: Release) {
    let empty = if T::ON { Value::Released } else { Value::Null };
    match release {
        Release::None => (),
        Release::Slot(slot) => put(&mut window[slot as usize], empty),
        Release::Window => window.fill(empty),
    }
}

/// Steps an op owes for scanning or building this value: one per 16 bytes,
/// and one per item, since copying or comparing an item costs what a dispatch
/// does while 16 bytes of memchr cost far less.
fn cost(value: &Value) -> u64 {
    match value {
        Value::Str(s) | Value::Big(s) => (s.len() / 16) as u64,
        Value::Arr(a) => a.items.len() as u64,
        Value::Obj(o) => o.entries.len() as u64,
        _ => 0,
    }
}

/// Charges encoding a value before it starts, whatever lies beneath: formatting
/// an item costs several dispatches, and sharing makes the text far larger than
/// the value's memory.
fn charge_encoding(value: &Value, meter: &mut Meter) -> Result<(), String> {
    match value {
        Value::Arr(a) => {
            meter.charge(ENCODED_ITEM * a.items.len() as u64)?;
            a.items
                .iter()
                .try_for_each(|item| charge_encoding(item, meter))
        }
        Value::Obj(o) => {
            meter.charge(ENCODED_ITEM * o.entries.len() as u64)?;
            o.entries
                .iter()
                .try_for_each(|(_, item)| charge_encoding(item, meter))
        }
        leaf => meter.charge(cost(leaf)),
    }
}

/// Steps `=` owes: strings of different lengths differ without a scan.
#[inline]
fn equal_cost(a: &Value, b: &Value) -> u64 {
    match (a, b) {
        (Value::Str(x), Value::Str(y)) if x.len() == y.len() => (x.len() / 16) as u64,
        // formatting a float's exact digits takes about 16 steps a digit.
        (Value::Big(token), Value::Num(n)) | (Value::Num(n), Value::Big(token))
            if n.abs() > value::MAX_SAFE =>
        {
            (token.len() * 16) as u64
        }
        _ => 0,
    }
}

/// Steps to sort `n` strings whose lengths cost `keys` in all: a key meets
/// about log2(n) others, and each meeting scans at most its own length.
fn sort_cost(keys: u64, n: usize) -> u64 {
    keys * u64::from(n.bit_width())
}

#[inline]
fn pop(stack: &mut Vec<Value>) -> Value {
    stack.pop().expect("compiled stack effects balance")
}

/// Collection sizes stay far below 2^53 under the value limit.
#[expect(clippy::cast_precision_loss, reason = "bounded by the value limit")]
fn count(n: usize) -> f64 {
    n as f64
}

#[expect(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    reason = "checked integral and non-negative"
)]
fn index(i: f64, len: usize) -> Option<usize> {
    (i.fract() == 0.0 && i >= 0.0 && i < count(len)).then_some(i as usize)
}

// reserve room for the u32 source location and truncation notice in a 1 KiB error.
const LOOKUP_ERROR_BYTES: usize = 1024;
const LOOKUP_TRUNCATED: &str = "... [truncated]";

struct LookupDiagnostic {
    text: String,
    truncated: bool,
}
impl LookupDiagnostic {
    fn quoted(&mut self, key: &str) {
        let mut quoted = String::from("\"");
        for ch in key.chars() {
            let token = match ch {
                '"' => "\\\"".to_owned(),
                '\\' => "\\\\".to_owned(),
                '\n' => "\\n".to_owned(),
                '\r' => "\\r".to_owned(),
                '\t' => "\\t".to_owned(),
                c if c.is_control() => format!("\\u{:04x}", u32::from(c)),
                c => c.to_string(),
            };
            if quoted.len() + token.len() > 160 {
                quoted.push_str("... [truncated]");
                break;
            }
            quoted.push_str(&token);
        }
        quoted.push('"');
        let _ = self.write_str(&quoted);
    }
    fn key(&mut self, key: &Value) {
        match key {
            Value::Str(s) => self.quoted(s),
            Value::Num(n) => {
                let _ = write!(self, "{n}");
            }
            _ => {
                let _ = self.write_str(key.kind());
            }
        }
    }
}
impl std::fmt::Write for LookupDiagnostic {
    fn write_str(&mut self, text: &str) -> std::fmt::Result {
        if self.truncated {
            return Ok(());
        }
        if self.text.len() + text.len() > LOOKUP_ERROR_BYTES - 64 - LOOKUP_TRUNCATED.len() {
            self.truncated = true;
        } else {
            self.text.push_str(text);
        }
        Ok(())
    }
}

pub(super) fn get<'a>(
    container: &'a Value,
    key: &Value,
    segment: usize,
    meter: &mut Meter,
) -> Result<&'a Value, String> {
    meter.charge(cost(key))?;
    match (container, key) {
        (Value::Obj(o), Value::Str(k)) => {
            if let Some(value) = o.get(k) {
                return Ok(value);
            }
        }
        (Value::Arr(a), Value::Num(i)) => {
            if let Some(i) = index(*i, a.items.len()) {
                return Ok(&a.items[i]);
            }
        }
        _ => {}
    }
    let mut error = LookupDiagnostic {
        text: String::new(),
        truncated: false,
    };
    let _ = write!(error, "get path segment {segment} (");
    error.key(key);
    let _ = error.write_str("): ");
    match (container, key) {
        (Value::Obj(o), Value::Str(k)) => {
            let _ = error.write_str("missing key ");
            error.quoted(k);
            let _ = error.write_str("; keys are ");
            for (i, (key, _)) in o.entries.iter().take(12).enumerate() {
                if i > 0 {
                    let _ = error.write_str(", ");
                }
                error.quoted(key);
            }
            if o.entries.len() > 12 {
                let _ = error.write_str(", ...");
            }
        }
        (Value::Arr(a), Value::Num(i)) if i.fract() != 0.0 => {
            let _ = write!(
                error,
                "index is not a whole number, in an array of {}; use (floor ...)",
                a.items.len()
            );
        }
        (Value::Arr(a), Value::Num(_) | Value::Big(_)) => {
            let _ = write!(error, "index is outside an array of {}", a.items.len());
        }
        _ => {
            let _ = write!(
                error,
                "get needs an object and string key, or an array and index; got {} and {}",
                container.kind(),
                key.kind()
            );
        }
    }
    if error.truncated {
        error.text.push_str(LOOKUP_TRUNCATED);
    }
    Err(error.text)
}

const BIG_ARITHMETIC: &str = "integers beyond 2^53 keep exact tokens and do not support arithmetic";

/// Checks a result beyond the safe integers. Floats there round, which is a
/// wrong answer only when the operands were exact integers.
#[cold]
fn past_safe(x: f64, y: f64, result: f64) -> Result<(), String> {
    let exact = |n: f64| n.fract() == 0.0 && n.abs() <= value::MAX_SAFE;
    if !result.is_finite() {
        Err("arithmetic result is not finite".into())
    } else if exact(x) && exact(y) {
        Err(format!(
            "{BIG_ARITHMETIC}; divide first, as in (* (/ a b) 100), or use shell"
        ))
    } else {
        Ok(())
    }
}

fn arithmetic_error(a: &Value, b: &Value) -> String {
    if matches!(a, Value::Big(_)) || matches!(b, Value::Big(_)) {
        return BIG_ARITHMETIC.into();
    }
    format!(
        "arithmetic needs numbers, got {} and {}",
        a.kind(),
        b.kind()
    )
}

fn compare(a: &Value, b: &Value) -> Result<Order, String> {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => Ok(x.partial_cmp(y).expect("finite numbers")),
        (Value::Str(x), Value::Str(y)) => Ok(x.cmp(y)),
        (Value::Big(_), _) | (_, Value::Big(_)) => {
            Err("integers beyond 2^53 keep exact tokens and cannot be ordered".into())
        }
        _ => Err(format!(
            "ordering needs two numbers or two strings, got {} and {}",
            a.kind(),
            b.kind()
        )),
    }
}

fn sort(items: Vec<Value>, keys: &[Value]) -> Result<Vec<Value>, String> {
    let numbers = keys.iter().all(|k| matches!(k, Value::Num(_)));
    if !numbers && !keys.iter().all(|k| matches!(k, Value::Str(_))) {
        let odd = keys
            .iter()
            .find(|k| !matches!(k, Value::Num(_) | Value::Str(_)));
        return Err(match odd {
            Some(Value::Big(_)) => "sort-by cannot order integers beyond 2^53".into(),
            Some(k) => format!(
                "sort-by keys must be all numbers or all strings, not {}",
                k.kind()
            ),
            None => "sort-by keys must be all numbers or all strings, not a mix of both".into(),
        });
    }
    let mut order: Vec<usize> = (0..items.len()).collect();
    order.sort_by(|&i, &j| compare(&keys[i], &keys[j]).expect("uniform keys"));
    let mut slots: Vec<Option<Value>> = items.into_iter().map(Some).collect();
    Ok(order
        .into_iter()
        .map(|i| slots[i].take().expect("a permutation"))
        .collect())
}

/// Groups items by string keys, keeping item order within each group.
fn group(
    items: Vec<Value>,
    keys: Vec<Value>,
    meter: &mut Meter,
) -> Result<Vec<(Rc<str>, Value)>, String> {
    // hashing scans every key once, then only the distinct ones are sorted.
    meter.charge(keys.iter().map(cost).sum())?;
    let mut groups: Vec<(Rc<str>, Vec<Value>)> = Vec::new();
    let mut index = std::collections::HashMap::new();
    for (item, key) in items.into_iter().zip(keys) {
        let Value::Str(key) = key else {
            return Err(format!(
                "group-by keys must be strings, not {}; wrap them in (str ...)",
                key.kind()
            ));
        };
        let at = *index.entry(key.clone()).or_insert_with(|| {
            groups.push((key, Vec::new()));
            groups.len() - 1
        });
        groups[at].1.push(item);
    }
    let distinct = groups.iter().map(|(k, _)| (k.len() / 16) as u64).sum();
    meter.charge(sort_cost(distinct, groups.len()))?;
    groups.sort_by(|a, b| a.0.cmp(&b.0));
    groups
        .into_iter()
        .map(|(key, items)| Ok((key, Value::array(items)?)))
        .collect()
}

fn round(x: f64, decimals: Option<&Value>) -> Result<f64, String> {
    let rounded = match decimals {
        None | Some(Value::Num(0.0)) => x.round(),
        Some(Value::Num(d)) if d.fract() == 0.0 && (0.0..=15.0).contains(d) => {
            #[expect(
                clippy::cast_possible_truncation,
                clippy::cast_sign_loss,
                reason = "checked from 0 to 15"
            )]
            let digits = *d as u8;
            let scale = 10f64.powi(i32::from(digits));
            let scaled = x * scale;
            // beyond 2^53 a float has no fractional digits left to round.
            if scaled.abs() >= 9_007_199_254_740_992.0 {
                x
            } else if scaled.abs() >= 17_592_186_044_416.0 {
                // past 2^44 the product's own rounding reaches the digit being rounded.
                format!("{x:.0$}", usize::from(digits))
                    .parse()
                    .expect("a formatted float parses")
            } else {
                scaled.round() / scale
            }
        }
        Some(_) => return Err("round decimals must be an integer from 0 to 15".into()),
    };
    if rounded.is_finite() {
        Ok(rounded)
    } else {
        Err("arithmetic result is not finite".into())
    }
}

/// Reads what data holds as a number, which `f64` parses and JSON rejects, such
/// as "+1", "05" and ".5". Words and overflow come back non-finite.
fn numeric(text: &str) -> Option<Value> {
    let text = text.trim();
    let n = text.parse::<f64>().ok().filter(|n| n.is_finite())?;
    let digits = text
        .trim_start_matches(['+', '-'])
        .trim_start_matches('0')
        .trim_end_matches('.');
    // an integer past 2^53 keeps its exact token.
    if n.abs() > value::MAX_SAFE && digits.bytes().all(|b| b.is_ascii_digit()) {
        let sign = if n < 0.0 { "-" } else { "" };
        return Some(Value::Big(Rc::from(format!("{sign}{digits}"))));
    }
    Some(Value::Num(n))
}

fn not_numeric(got: &Value) -> String {
    let mut error = LookupDiagnostic {
        text: "num needs a number or numeric string, got ".into(),
        truncated: false,
    };
    error.key(got);
    let _ = error.write_str("; (num v default) supplies a default");
    error.text
}

fn concat(parts: Vec<Value>, budget: &mut Budget) -> Result<Value, String> {
    // charge the result before building it.
    if parts.iter().all(|p| matches!(p, Value::Str(_))) {
        let size = parts
            .iter()
            .map(|p| match p {
                Value::Str(s) => s.len(),
                _ => 0,
            })
            .sum();
        budget.bytes(size)?;
        budget.values(1)?;
        let mut out = String::with_capacity(size);
        for p in &parts {
            if let Value::Str(s) = p {
                out.push_str(s);
            }
        }
        return Ok(Value::Str(Rc::from(out)));
    }
    if parts.iter().all(|p| matches!(p, Value::Arr(_))) {
        let size: usize = parts
            .iter()
            .map(|p| match p {
                Value::Arr(a) => a.items.len(),
                _ => 0,
            })
            .sum();
        budget.values(size + 1)?;
        let mut out = Vec::with_capacity(size);
        for p in parts {
            if let Value::Arr(a) = p {
                match Rc::try_unwrap(a) {
                    Ok(array) => out.extend(array.items),
                    Err(shared) => out.extend(shared.items.iter().cloned()),
                }
            }
        }
        return Value::array(out);
    }
    Err("concat needs all strings or all arrays".into())
}

fn slice(
    v: &Value,
    start: &Value,
    end: &Value,
    budget: &mut Budget,
    meter: &mut Meter,
) -> Result<Value, String> {
    let (Value::Num(_) | Value::Big(_), Value::Num(_) | Value::Big(_)) = (start, end) else {
        return Err("slice needs numeric start and end".into());
    };
    let len = match v {
        Value::Arr(a) => a.items.len(),
        Value::Str(s) => s.len(),
        _ => return Err("slice needs an array or string".into()),
    };
    #[expect(
        clippy::cast_possible_truncation,
        clippy::cast_sign_loss,
        reason = "checked integral and non-negative"
    )]
    let bound = |n: &Value| match n {
        Value::Num(n) if n.fract() == 0.0 && *n >= 0.0 => Some(n.min(count(len)) as usize),
        // an exact token lies beyond any length.
        Value::Big(token) if !token.starts_with('-') => Some(len),
        _ => None,
    };
    let (Some(s), Some(e)) = (bound(start), bound(end)) else {
        return Err("slice bounds must be non-negative integers".into());
    };
    let e = e.max(s);
    match v {
        Value::Arr(a) => {
            meter.charge((e - s) as u64)?;
            budget.values(e - s + 1)?;
            Value::array(a.items[s..e].to_vec())
        }
        Value::Str(text) => {
            let part = text
                .get(s..e)
                .ok_or("slice bounds must fall on UTF-8 character boundaries")?;
            meter.charge((part.len() / 16) as u64)?;
            budget.bytes(part.len())?;
            budget.values(1)?;
            Ok(Value::str(part))
        }
        _ => unreachable!("checked above"),
    }
}

/// A call's envelope plus `ok`; a tolerated failure has its error as text and null data.
fn tried(outcome: Result<super::Reply, String>, budget: &mut Budget) -> Result<Value, String> {
    let ok = outcome.is_ok();
    let reply = outcome.unwrap_or_else(|text| super::Reply {
        text,
        data: super::Data::Value(serde_json::Value::Null),
    });
    let Value::Obj(replied) = envelope(reply, budget)? else {
        unreachable!("an envelope is an object")
    };
    budget.values(1)?;
    let mut entries = replied.entries.clone();
    entries.push((Rc::from("ok"), Value::Bool(ok)));
    Value::object(entries)
}

pub(super) fn envelope(mut reply: super::Reply, budget: &mut Budget) -> Result<Value, String> {
    if let super::Data::Text(whole) = &mut reply.data {
        reply.text = std::mem::take(whole);
    }
    budget.bytes(reply.text.len())?;
    let mut attempt = budget.clone();
    let decoded = match &reply.data {
        super::Data::Value(data) => json::from_serde(data, &mut attempt, 0),
        super::Data::Json(text) => attempt
            .bytes(text.len())
            .and_then(|()| json::parse_counted(text, &mut attempt)),
        super::Data::FromText
            if matches!(
                reply.text.trim_start().as_bytes().first(),
                Some(b'{' | b'[')
            ) =>
        {
            json::parse_counted(&reply.text, &mut attempt)
        }
        super::Data::FromText | super::Data::Text(_) => Ok(Value::Null),
    };
    // the call already ran: what a program cannot represent, such as 1e999,
    // simply has no data. exhausting the budget still stops.
    let data = match decoded {
        // the envelope adds a level, so data at the limit does not fit.
        Ok(v) if v.depth() < value::MAX_DEPTH => {
            *budget = attempt;
            v
        }
        Err(_) if attempt.exhausted() => return Err(attempt.exhaustion()),
        Ok(_) | Err(_) => {
            // only the model's copy need stay cut: null data means whole text.
            if let super::Data::Json(whole) = &mut reply.data {
                budget.bytes(whole.len())?;
                reply.text = std::mem::take(whole);
            }
            Value::Null
        }
    };
    budget.values(3)?;
    Value::object(vec![
        (Rc::from("data"), data),
        (Rc::from("text"), Value::Str(Rc::from(reply.text))),
    ])
}
