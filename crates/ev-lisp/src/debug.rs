//! A debugger that travels both ways through a run, with gdb's commands.
//!
//! A run's only outside inputs are its host's replies, so the debugger runs
//! a program against a recording of them and every position is reachable
//! again by running from the start. Going backward does exactly that: one
//! pass finds the last earlier position the command would have stopped at,
//! and a second runs a fresh machine to it. Nothing is snapshotted, because
//! a held value changes what the run is charged for copying it.
//!
//! A position is a tick: the number of ops run so far. Commands stop at
//! stop points, one per form, which the compiler marks.

use super::compile::{Binding, Iter, Mark, Op, compile_scoped};
use super::record::Replay;
use super::value::{Value, show};
use super::vm::{Machine, Stop, Trace};
use super::{DeferredCall, Error, Host, Program, Reply, ResolvedReply};
use std::fmt::Write as _;
use std::sync::atomic::AtomicBool;

struct Inspect;
impl Trace for Inspect {
    const ON: bool = false;
    const INSPECT: bool = true;

    fn before(&mut self, _: usize) -> bool {
        false
    }
}

#[cfg(test)]
mod tests;

/// A debugged run is never cancelled.
static RUNNING: AtomicBool = AtomicBool::new(false);

/// The bytes of a value a stop or a listing shows, and `print` shows.
const BRIEF: usize = 120;
const PRINTED: usize = 4096;

const HELP: &str = "\
run                    start again and continue
start                  start again and stop at the first form
continue, c            run to a breakpoint, a watched write, or the end
step, s                run to the next form, entering loops and calls
next, n                run to the next form at this depth, over loops and calls
finish, fin            run until the innermost loop or call ends
stepi, si              run one op
reverse-step, rs       back to the form before this one
reverse-next, rn       back to the form before this one at this depth
reverse-continue, rc   back to the last breakpoint or watched write
reverse-finish         back to where the innermost loop or call began
reverse-stepi, rsi     back one op
tick [N]               show the position, or go to position N
break, b LINE[:COLUMN] | FUNCTION    stop before a form
watch NAME             stop after NAME is bound or rebound
delete, d [N]          remove breakpoint or watch N, or all
print, p EXPRESSION    evaluate with the variables in scope; tools are not called
info locals | breakpoints | budget
backtrace, bt          the open loops and calls, innermost first
list, l [LINE]         the source around the position or LINE
quit, q
An empty line repeats the last command.";

/// Runs a program against a recording, one command at a time.
pub struct Debugger<'a> {
    source: &'a str,
    program: &'a Program,
    recording: Replay,
    machine: Machine<'a>,
    host: Replay,
    /// Ops run so far.
    tick: u64,
    /// The `Start` or `Invoke` op of each open loop and call, outermost first.
    frames: Vec<u32>,
    state: State,
    points: Vec<Point>,
    next_point: u32,
    last: String,
}

enum State {
    /// Stopped before the op at the machine's `pc`.
    Paused,
    Done(String),
    Failed(String),
}

struct Point {
    id: u32,
    label: String,
    kind: Kind,
}

enum Kind {
    /// Stops before an op, or a copy of the same source form.
    Break(u32, bool),
    /// Stops after any of these ops wrote its slot.
    Watch(Vec<(u32, u32)>),
}

/// When a run stops, besides at a breakpoint or watch.
#[derive(Clone, Copy)]
enum Until {
    /// Only where a point says.
    Point,
    Tick(u64),
    /// Any stop point.
    Form,
    /// A stop point with at most this many frames open.
    Depth(usize),
}

/// Why a run stopped.
#[derive(Clone, Copy)]
enum Hit {
    Until,
    Break(u32),
    /// The watch, and the slot the write filled.
    Watch(u32, u32),
    /// The program finished or failed.
    Ended,
}

struct Tracer<'d> {
    ops: &'d [Op],
    marks: &'d [Mark],
    points: &'d [Point],
    frames: &'d mut Vec<u32>,
    tick: u64,
    /// The first tick a stop may happen at, so a resumed run leaves its stop.
    floor: u64,
    until: Until,
    /// The op that ran last, whose write a watch reports.
    previous: Option<usize>,
    /// A backward search runs to this tick, noting where it would have stopped.
    search: Option<u64>,
    found: Option<u64>,
    hit: Option<Hit>,
}

impl Tracer<'_> {
    fn check(&self, pc: usize) -> Option<Hit> {
        for point in self.points {
            match &point.kind {
                Kind::Break(at, by_span) => {
                    let mark = self.marks[*at as usize];
                    let here = self.marks[pc];
                    if *at as usize == pc
                        || (*by_span && here.stop && (here.at, here.end) == (mark.at, mark.end))
                    {
                        return Some(Hit::Break(point.id));
                    }
                }
                Kind::Watch(writers) => {
                    let wrote = self.previous.and_then(|previous| {
                        let (_, slot) = writers.iter().find(|(at, _)| *at as usize == previous)?;
                        // a `Next` that found no item jumps without binding one.
                        let bound =
                            !matches!(self.ops[previous], Op::Next(_, end) if end as usize == pc);
                        bound.then_some(*slot)
                    });
                    if let Some(slot) = wrote {
                        return Some(Hit::Watch(point.id, slot));
                    }
                }
            }
        }
        let stop = self.marks[pc].stop;
        let here = match self.until {
            Until::Point => false,
            Until::Tick(tick) => self.tick == tick,
            Until::Form => stop,
            Until::Depth(depth) => stop && self.frames.len() <= depth,
        };
        here.then_some(Hit::Until)
    }
}

impl Trace for Tracer<'_> {
    const ON: bool = true;

    fn before(&mut self, pc: usize) -> bool {
        if let Some(limit) = self.search {
            if self.tick == limit {
                return true;
            }
            if self.check(pc).is_some() {
                self.found = Some(self.tick);
            }
        } else if self.tick >= self.floor
            && let Some(hit) = self.check(pc)
        {
            self.hit = Some(hit);
            return true;
        }
        // the op runs: what it opens or closes holds from the next op on.
        self.tick += 1;
        self.previous = Some(pc);
        match self.ops[pc] {
            Op::Start(_) | Op::Invoke(_) | Op::InvokeStore(..) => self.frames.push(to_u32(pc)),
            Op::End | Op::Return => {
                self.frames.pop();
            }
            _ => {}
        }
        false
    }
}

/// `print` evaluates data already read; it never reaches a tool.
struct Inert;
impl Host for Inert {
    fn call(&mut self, _: &str, _: &str) -> Result<Reply, String> {
        Err("print does not call tools; step the program to the call instead".into())
    }
    fn try_call(&mut self, name: &str, arguments: &str) -> Result<Result<Reply, String>, String> {
        self.call(name, arguments).map(Ok)
    }
    fn resolve(&mut self, _: &[DeferredCall], _: usize) -> Result<Vec<ResolvedReply>, String> {
        Err("print does not resolve recipes".into())
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).expect("ops are bounded by the instruction limit")
}

impl<'a> Debugger<'a> {
    /// A debugger stopped before the first op of `program`, which was
    /// compiled from `source` and whose calls `recording` answers.
    pub fn new(source: &'a str, program: &'a Program, recording: Replay) -> Self {
        Self {
            source,
            program,
            host: recording.rewound(),
            recording,
            machine: Machine::new(program, &RUNNING),
            tick: 0,
            frames: Vec::new(),
            state: State::Paused,
            points: Vec::new(),
            next_point: 1,
            last: String::new(),
        }
    }

    /// Ops run so far.
    pub fn tick(&self) -> u64 {
        self.tick
    }

    /// The result or the failure, once the program has ended.
    pub fn outcome(&self) -> Option<Result<&str, &str>> {
        match &self.state {
            State::Paused => None,
            State::Done(result) => Some(Ok(result)),
            State::Failed(error) => Some(Err(error)),
        }
    }

    /// Runs one command and returns what to print, or `None` to quit.
    pub fn command(&mut self, line: &str) -> Option<String> {
        let line = match line.trim() {
            "" => self.last.clone(),
            line => line.to_owned(),
        };
        let (name, rest) = line
            .split_once(char::is_whitespace)
            .map_or((line.as_str(), ""), |(name, rest)| (name, rest.trim()));
        let depth = self.frames.len();
        let out = match name {
            "" => String::new(),
            "quit" | "q" | "exit" => return None,
            "help" | "h" => HELP.into(),
            "run" | "r" => self.begin(Until::Point),
            "start" => self.begin(Until::Form),
            "continue" | "c" => self.forward(Until::Point),
            "step" | "s" => self.forward(Until::Form),
            "next" | "n" => self.forward(Until::Depth(depth)),
            "finish" | "fin" | "reverse-finish" if depth == 0 => {
                "not inside a loop or a call".into()
            }
            "finish" | "fin" => self.forward(Until::Depth(depth - 1)),
            "stepi" | "si" => self.forward(Until::Tick(self.tick + 1)),
            "reverse-step" | "rs" => self.backward(Until::Form),
            "reverse-next" | "rn" => self.backward(Until::Depth(depth)),
            "reverse-continue" | "rc" => self.backward(Until::Point),
            "reverse-finish" => self.backward(Until::Depth(depth - 1)),
            "reverse-stepi" | "rsi" => match self.tick.checked_sub(1) {
                Some(tick) => self.travel(tick),
                None => self.at_start(),
            },
            "tick" if rest.is_empty() => self.position(),
            "tick" => match rest.parse() {
                Ok(tick) => self.travel(tick),
                Err(_) => "tick takes a position, a whole number".into(),
            },
            "break" | "b" => self.add_break(rest),
            "watch" => self.add_watch(rest),
            "delete" | "d" => self.delete(rest),
            "print" | "p" => self.print(rest),
            "info" | "i" => match rest {
                "locals" => self.locals(),
                "breakpoints" | "b" => self.listed_points(),
                "budget" => self.budget(),
                _ => "info takes locals, breakpoints or budget".into(),
            },
            "backtrace" | "bt" | "where" => self.backtrace(),
            "list" | "l" => self.list(rest),
            other => format!("unknown command {other}; try help"),
        };
        self.last = line;
        Some(out)
    }

    fn restart(&mut self) {
        self.machine = Machine::new(self.program, &RUNNING);
        self.host = self.recording.rewound();
        self.tick = 0;
        self.frames.clear();
        self.state = State::Paused;
    }

    /// Runs on from the position until `until` or a point says to stop,
    /// which the position itself does not: a resumed run leaves its stop.
    fn resume(&mut self, until: Until) -> Hit {
        self.resume_from(until, self.tick + 1)
    }

    /// Runs on, stopping no earlier than the tick `floor`.
    fn resume_from(&mut self, until: Until, floor: u64) -> Hit {
        if !matches!(self.state, State::Paused) {
            return Hit::Ended;
        }
        let mut tracer = Tracer {
            ops: &self.program.ops,
            marks: &self.program.marks,
            points: &self.points,
            frames: &mut self.frames,
            tick: self.tick,
            floor,
            until,
            previous: None,
            search: None,
            found: None,
            hit: None,
        };
        let outcome = self.machine.execute(&mut self.host, &mut tracer);
        let (tick, hit) = (tracer.tick, tracer.hit);
        self.tick = tick;
        self.ended(outcome).unwrap_or(hit.unwrap_or(Hit::Ended))
    }

    /// Records how a run ended, when it did.
    fn ended(&mut self, outcome: Result<Stop, (String, Option<usize>)>) -> Option<Hit> {
        let failure = match outcome {
            Ok(Stop::Paused) => return None,
            Ok(Stop::Done) => match self.machine.result() {
                Ok(result) if self.host.unused() == 0 => {
                    self.state = State::Done(result);
                    return Some(Hit::Ended);
                }
                Ok(_) => (format!("the program finished, {}", self.left()), None),
                Err(failure) => self.with_left(failure),
            },
            Err(failure) => self.with_left(failure),
        };
        let (message, op) = failure;
        let message = self.machine.with_caller(message);
        let error = match op {
            Some(op) => {
                // the op that failed did not run, so the position is before
                // it. it may have taken what it read or closed its loop on
                // the way, so the state there comes from running to it again.
                // a fresh machine is already before the first op.
                let tick = self.tick - 1;
                self.restart();
                if tick > 0 {
                    let points = std::mem::take(&mut self.points);
                    self.resume(Until::Tick(tick));
                    self.points = points;
                }
                Error::at(message, &self.program.lines, self.program.marks[op].at)
            }
            None => Error::new(message),
        };
        self.state = State::Failed(error.to_string());
        Some(Hit::Ended)
    }

    /// A failure, with what the run left of its recording: a run that fails
    /// where its recording did has asked for all of it, and a divergence
    /// has already said what differs.
    fn with_left(&self, (mut message, op): (String, Option<usize>)) -> (String, Option<usize>) {
        if self.host.unused() > 0 && !self.host.diverged() {
            let _ = write!(message, "; {}", self.left());
        }
        (message, op)
    }

    /// What a run that ended early left of its recording.
    fn left(&self) -> String {
        format!(
            "but the recording has {} more events: it was made by another program; record it again",
            self.host.unused()
        )
    }

    /// Whether `until` holds at the position, without running.
    fn holds(&self, until: Until) -> bool {
        let Some(mark) = self.program.marks.get(self.machine.pc) else {
            return false;
        };
        match until {
            Until::Point => false,
            Until::Tick(tick) => self.tick == tick,
            Until::Form => mark.stop,
            Until::Depth(depth) => mark.stop && self.frames.len() <= depth,
        }
    }

    fn forward(&mut self, until: Until) -> String {
        if !matches!(self.state, State::Paused) {
            return format!(
                "{}\nuse a reverse command, or run to start again",
                self.position()
            );
        }
        let mut out = String::new();
        // one op first, to show what the form at the stop produced.
        let left = self.machine.pc;
        let mut hit = self.resume(Until::Tick(self.tick + 1));
        if matches!(self.state, State::Paused)
            && self.program.marks[left].stop
            && produces(self.program.ops[left])
            && let Some(value) = self.machine.top()
        {
            let _ = writeln!(out, "=> {}", show(value, BRIEF));
        }
        if matches!(hit, Hit::Until) && !self.holds(until) {
            hit = self.resume(until);
        }
        self.arrived(hit, out)
    }

    /// Starts again and runs until `until` or a point says to stop, which
    /// the first op itself may.
    fn begin(&mut self, until: Until) -> String {
        self.restart();
        let hit = self.resume_from(until, 0);
        self.arrived(hit, String::new())
    }

    /// Why the run stopped, after `out`, and where.
    fn arrived(&self, hit: Hit, mut out: String) -> String {
        match hit {
            Hit::Break(id) => {
                let _ = writeln!(out, "breakpoint {id}");
            }
            Hit::Watch(id, slot) => {
                let value = &self.machine.locals[self.machine.base + slot as usize];
                let label = self
                    .points
                    .iter()
                    .find(|point| point.id == id)
                    .map_or("", |point| point.label.as_str());
                let _ = writeln!(out, "watch {id}: {label} = {}", show(value, BRIEF));
            }
            Hit::Until | Hit::Ended => {}
        }
        out.push_str(&self.position());
        out
    }

    /// Goes to the last earlier position `until` or a point would stop at.
    fn backward(&mut self, until: Until) -> String {
        let limit = self.tick;
        self.restart();
        let mut tracer = Tracer {
            ops: &self.program.ops,
            marks: &self.program.marks,
            points: &self.points,
            frames: &mut self.frames,
            tick: 0,
            floor: 0,
            until,
            previous: None,
            search: Some(limit),
            found: None,
            hit: None,
        };
        // the same replies give the same run, so it reaches `limit` as before.
        let _ = self.machine.execute(&mut self.host, &mut tracer);
        let found = tracer.found;
        self.restart();
        match found {
            Some(tick) => self.travel(tick),
            None => self.at_start(),
        }
    }

    fn at_start(&mut self) -> String {
        self.restart();
        format!("at the start of the program\n{}", self.position())
    }

    /// Goes to a position by running a fresh machine to it.
    fn travel(&mut self, tick: u64) -> String {
        if tick < self.tick || !matches!(self.state, State::Paused) {
            self.restart();
        }
        if tick > self.tick {
            // points do not interrupt a jump to a position.
            let points = std::mem::take(&mut self.points);
            self.resume(Until::Tick(tick));
            self.points = points;
        }
        self.position()
    }

    /// Where the run is: the position, the form, and its source line.
    fn position(&self) -> String {
        let mut out = String::new();
        match &self.state {
            State::Done(result) => {
                let _ = write!(out, "tick {}: the program finished: {result}", self.tick);
                return out;
            }
            State::Failed(error) => {
                let _ = writeln!(out, "tick {}: the program failed: {error}", self.tick);
            }
            State::Paused => {}
        }
        let pc = self.machine.pc;
        let Some(mark) = self.program.marks.get(pc) else {
            return out.trim_end().to_owned();
        };
        let (line, column) = self.line_column(mark.at);
        if matches!(self.state, State::Paused) {
            let _ = write!(out, "tick {}, ", self.tick);
        }
        let _ = writeln!(
            out,
            "line {line}, column {column}{}",
            self.frames.last().map_or(String::new(), |&frame| format!(
                ", in {}",
                self.frame_name(frame)
            ))
        );
        let text = self.line_text(line);
        let _ = writeln!(out, "{line}\t{}", text.replace('\t', " "));
        // the form's extent on its first line.
        let width = (mark.end.saturating_sub(mark.at) as usize)
            .min(text.len().saturating_sub(column as usize - 1))
            .max(1);
        let _ = write!(
            out,
            "\t{}{}",
            " ".repeat(column as usize - 1),
            "^".repeat(width)
        );
        if matches!(self.state, State::Paused)
            && let Some(top) = self.machine.top()
        {
            match self.program.ops[pc] {
                Op::Store(slot) if mark.stop => {
                    let name = self.name_at(pc + 1, slot).unwrap_or("value");
                    let _ = write!(out, "\n{name} = {}", show(top, BRIEF));
                }
                Op::BranchFalse(_) | Op::BranchTrue(_) => {
                    let _ = write!(out, "\ncondition: {}", show(top, BRIEF));
                }
                _ => {}
            }
        }
        out
    }

    fn line_column(&self, offset: u32) -> (u32, u32) {
        let lines = &self.program.lines;
        let line = lines.partition_point(|&start| start <= offset);
        (to_u32(line), offset - lines[line - 1] + 1)
    }

    /// The text of a one-based line, without its line break.
    fn line_text(&self, line: u32) -> &'a str {
        let lines = &self.program.lines;
        let start = lines[line as usize - 1] as usize;
        let end = lines
            .get(line as usize)
            .map_or(self.source.len(), |&next| next as usize);
        self.source[start..end].trim_end_matches(['\n', '\r'])
    }

    /// The name bound to `slot` for the op at `pc`.
    fn name_at(&self, pc: usize, slot: u32) -> Option<&'a str> {
        let pc = to_u32(pc);
        self.program
            .bindings
            .iter()
            .rev()
            .find(|binding| binding.slot == slot && binding.start <= pc && pc <= binding.to)
            .map(|binding| &*binding.name)
    }

    /// What a frame is: the function called, or the loop and its item.
    fn frame_name(&self, at: u32) -> String {
        match self.program.ops[at as usize] {
            Op::Invoke(index) | Op::InvokeStore(index, _) => {
                self.program.functions[index as usize].name.to_string()
            }
            Op::Start(kind) => {
                let form = match kind {
                    Iter::Map => "map",
                    Iter::Filter => "filter",
                    Iter::Reduce => "reduce",
                    Iter::Sort => "sort-by",
                    Iter::Group => "group-by",
                    Iter::Sum => "sum",
                };
                // the item is the first name bound after the loop opens.
                let item = self
                    .program
                    .bindings
                    .iter()
                    .find(|binding| binding.start > at && !binding.name.is_empty())
                    .map_or("", |binding| &*binding.name);
                format!("{form} {item}")
            }
            _ => unreachable!("frames are loops and calls"),
        }
    }

    /// The names in scope at the position and their slots, innermost last.
    fn visible(&self) -> Vec<&'a Binding> {
        let pc = to_u32(self.machine.pc);
        let mut seen: Vec<&Binding> = Vec::new();
        for binding in &self.program.bindings {
            if !binding.name.is_empty() && binding.from <= pc && pc < binding.to {
                seen.retain(|other| other.name != binding.name);
                seen.push(binding);
            }
        }
        seen
    }

    fn value(&self, binding: &Binding) -> &Value {
        &self.machine.locals[self.machine.base + binding.slot as usize]
    }

    fn locals(&self) -> String {
        if matches!(self.state, State::Done(_)) {
            return "the program finished; no variables are in scope".into();
        }
        let visible = self.visible();
        if visible.is_empty() {
            return "no variables are in scope".into();
        }
        visible
            .iter()
            .map(|binding| format!("{} = {}", binding.name, show(self.value(binding), BRIEF)))
            .collect::<Vec<_>>()
            .join("\n")
    }

    fn print(&self, expression: &str) -> String {
        if expression.is_empty() {
            return "print takes an expression, such as a variable or (len rows)".into();
        }
        let visible = if matches!(self.state, State::Done(_)) {
            Vec::new()
        } else {
            self.visible()
        };
        let names: Vec<&str> = visible.iter().map(|binding| &*binding.name).collect();
        // the program's functions, then the expression in place of its own.
        let functions = &self.source[..self.program.main_at as usize];
        let source = format!("{functions}\n{expression}");
        let program = match compile_scoped(&source, &self.program.limits, &names) {
            Ok(program) => program,
            Err(error) => return error.message,
        };
        let mut machine = Machine::new(&program, &RUNNING);
        for (slot, binding) in visible.iter().enumerate() {
            machine.locals[slot] = self.value(binding).clone();
        }
        match machine.execute(&mut Inert, &mut Inspect) {
            Ok(_) => machine
                .top()
                .map_or(String::new(), |value| show(value, PRINTED)),
            Err((message, _)) => message,
        }
    }

    fn budget(&self) -> String {
        let spent = self.machine.spent();
        let limits = &self.program.limits;
        format!(
            "steps {} of {}\nvalues {} of {}\ndata bytes {} of {}\ncalls {} of {}\nnested function calls {} of {}",
            spent.steps,
            limits.steps,
            spent.values,
            limits.values,
            spent.bytes,
            limits.bytes,
            spent.calls,
            limits.calls,
            self.machine.calls.len(),
            limits.frames
        )
    }

    fn backtrace(&self) -> String {
        let mut iterations: Vec<_> = self.machine.iterations().collect();
        let mut calls = self.machine.calls.len();
        let mut out = String::new();
        for (number, &at) in self.frames.iter().rev().enumerate() {
            let (line, _) = self.line_column(self.program.marks[at as usize].at);
            let _ = write!(out, "#{number}  {}", self.frame_name(at));
            match self.program.ops[at as usize] {
                Op::Invoke(index) | Op::InvokeStore(index, _) => {
                    // a call's window starts where the next call's caller says, or at the base.
                    let base = self
                        .machine
                        .calls
                        .get(calls)
                        .map_or(self.machine.base, |call| call.base as usize);
                    calls = calls.saturating_sub(1);
                    let arguments: Vec<String> = self.program.functions[index as usize]
                        .params
                        .iter()
                        .enumerate()
                        .map(|(slot, name)| {
                            format!("{name}={}", show(&self.machine.locals[base + slot], 40))
                        })
                        .collect();
                    let _ = write!(out, " ({})", arguments.join(" "));
                }
                _ => {
                    if let Some((_, taken, len)) = iterations.pop() {
                        let _ = write!(out, ", item {taken} of {len}");
                    }
                }
            }
            let _ = writeln!(out, ", line {line}");
        }
        let _ = write!(out, "#{}  the program", self.frames.len());
        out
    }

    fn list(&self, around: &str) -> String {
        let lines = to_u32(self.program.lines.len());
        let current = self
            .program
            .marks
            .get(self.machine.pc)
            .map(|mark| self.line_column(mark.at).0);
        let center = match around.parse::<u32>() {
            Ok(line) if (1..=lines).contains(&line) => line,
            Ok(_) => return format!("the program has {lines} lines"),
            Err(_) if around.is_empty() => current.unwrap_or(1),
            Err(_) => return "list takes a line number".into(),
        };
        (center.saturating_sub(5).max(1)..=(center + 5).min(lines))
            .map(|line| {
                let mark = if Some(line) == current { '>' } else { ' ' };
                format!("{mark}{line}\t{}", self.line_text(line))
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    /// The first stop point in `ops`, the place a breakpoint on them stops.
    fn first_stop(&self, mut ops: impl Iterator<Item = usize>) -> Option<u32> {
        ops.find(|&pc| self.program.marks[pc].stop).map(to_u32)
    }

    fn add_break(&mut self, place: &str) -> String {
        const SHAPE: &str = "break takes LINE, LINE:COLUMN, or a function's name";
        let marks = &self.program.marks;
        let (line, column) = match place.split_once(':') {
            // a column that is not a number is not a line alone.
            Some((line, column)) => match (line.parse::<u32>(), column.parse::<u32>()) {
                (Ok(line), Ok(column)) => (Some(line), Some(column)),
                _ => return SHAPE.into(),
            },
            None => (place.parse::<u32>().ok(), None),
        };
        let found = if let Some(function) =
            self.program.functions.iter().find(|f| &*f.name == place)
        {
            self.first_stop(function.entry as usize..function.end as usize)
                .or(Some(function.entry))
        } else if let (Some(line), Some(column)) = (line, column) {
            // the innermost form that covers the column, when the line has it.
            let lines = &self.program.lines;
            let offset = (1..=lines.len())
                .contains(&(line as usize))
                .then(|| self.line_text(line).len())
                .filter(|&width| (1..=width).contains(&(column as usize)))
                .map(|_| lines[line as usize - 1] + column - 1);
            (0..marks.len())
                .filter(|&pc| {
                    marks[pc].stop
                        && offset
                            .is_some_and(|offset| marks[pc].at <= offset && offset < marks[pc].end)
                })
                .min_by_key(|&pc| marks[pc].end - marks[pc].at)
                .map(to_u32)
        } else if let Some(line) = line {
            self.first_stop((0..marks.len()).filter(|&pc| self.line_column(marks[pc].at).0 == line))
        } else {
            return SHAPE.into();
        };
        let Some(pc) = found else {
            return format!("no form to stop at for {place}");
        };
        let by_span = line.is_some();
        let (line, column) = self.line_column(marks[pc as usize].at);
        let id = self.add_point(
            format!("line {line}, column {column}"),
            Kind::Break(pc, by_span),
        );
        format!("breakpoint {id} at line {line}, column {column}")
    }

    fn add_watch(&mut self, name: &str) -> String {
        if name.is_empty() {
            return "watch takes a variable's name".into();
        }
        // the binding in scope, or every binding of the name.
        let visible = self.visible();
        let bindings: Vec<&Binding> = match visible.iter().find(|binding| &*binding.name == name) {
            Some(binding) if !matches!(self.state, State::Done(_)) => vec![binding],
            _ => self
                .program
                .bindings
                .iter()
                .filter(|binding| &*binding.name == name)
                .collect(),
        };
        let ops = &self.program.ops;
        let mut writers = Vec::new();
        for binding in &bindings {
            let function = self.program.functions.iter().position(|function| {
                function.entry == binding.start && (binding.slot as usize) < function.params.len()
            });
            if let Some(index) = function {
                // a parameter is written by each call.
                writers.extend(
                    (0..ops.len())
                        .filter(|&pc| ops[pc].invoked() == Some(to_u32(index)))
                        .map(|pc| (to_u32(pc), binding.slot)),
                );
            } else {
                let end = (binding.to as usize).min(ops.len());
                writers.extend(
                    (binding.start as usize..end).filter_map(|pc| match ops[pc] {
                        Op::Store(slot) | Op::Next(slot, _) if slot == binding.slot => {
                            Some((to_u32(pc), slot))
                        }
                        _ => None,
                    }),
                );
            }
        }
        if writers.is_empty() {
            return format!("no variable is named {name}");
        }
        let id = self.add_point(name.to_owned(), Kind::Watch(writers));
        format!("watch {id}: {name}")
    }

    fn add_point(&mut self, label: String, kind: Kind) -> u32 {
        let id = self.next_point;
        self.next_point += 1;
        self.points.push(Point { id, label, kind });
        id
    }

    fn delete(&mut self, which: &str) -> String {
        if which.is_empty() {
            self.points.clear();
            return "deleted every breakpoint and watch".into();
        }
        let before = self.points.len();
        if let Ok(id) = which.parse::<u32>() {
            self.points.retain(|point| point.id != id);
        }
        if self.points.len() == before {
            format!("no breakpoint or watch {which}")
        } else {
            format!("deleted {which}")
        }
    }

    fn listed_points(&self) -> String {
        if self.points.is_empty() {
            return "no breakpoints or watches".into();
        }
        self.points
            .iter()
            .map(|point| match point.kind {
                Kind::Break(..) => format!("{}  break at {}", point.id, point.label),
                Kind::Watch(_) => format!("{}  watch {}", point.id, point.label),
            })
            .collect::<Vec<_>>()
            .join("\n")
    }
}

/// Whether running the op leaves the value of its form on the stack.
fn produces(op: Op) -> bool {
    !matches!(
        op,
        Op::Store(_)
            | Op::BranchFalse(_)
            | Op::BranchTrue(_)
            | Op::Start(_)
            // the only jump with a stop is a map that may batch its reads.
            | Op::Jump(_)
            | Op::BatchMap(..)
            | Op::Invoke(_)
            | Op::InvokeStore(..)
            | Op::Return
            | Op::End
    )
}
