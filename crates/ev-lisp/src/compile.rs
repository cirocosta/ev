//! Reads one expression and compiles it to flat stack bytecode. Names
//! resolve to numeric slots here, so execution never looks up a name.

use super::json::{number_value, scan_number};
use super::value::Value;
use super::{Error, Limits, Program};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Iter {
    Map,
    Filter,
    Reduce,
    Sort,
    Group,
    Sum,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Const(u32),
    Load(u32),
    Store(u32),
    /// Releases an expired binding's value.
    Clear(u32),
    Pop,
    Jump(u32),
    /// Jumps back to an iteration's top, charging the steps of one pass.
    Loop(u32, u32),
    /// Pops a boolean and jumps when it is false.
    BranchFalse(u32),
    /// Pops a boolean and jumps when it is true.
    BranchTrue(u32),
    /// Fails unless the top of the stack is a boolean.
    Bool,
    List(u32),
    Object(u32),
    /// Pops a container and this many keys.
    Get(u32),
    Has,
    Len,
    Type,
    Keys,
    Add,
    Sub,
    Mul,
    Div,
    Eq,
    Lt,
    Gt,
    Le,
    Ge,
    Not,
    Json,
    Call,
    DeferCall,
    /// Jump to a map prepass if the host permits batching its literal tool.
    BatchMap(u32, u32),
    Charge(u32),
    TryCall,
    Defer,
    Resolve,
    Concat(u32),
    Split,
    Join,
    Contains,
    Slice,
    Str,
    Assoc(Release),
    GetOr,
    Reverse,
    Flatten,
    /// Rounds to an integer, or to the number of decimals below it.
    Round(u32),
    Floor,
    Ceil,
    /// Reads a number from a value, with a default below it when given two.
    Num(u32),
    /// Pops an array and opens an iteration frame.
    Start(Iter),
    /// Binds the next item to a slot, or jumps once the array is exhausted.
    Next(u32, u32),
    /// Pops a body result into the open frame.
    Collect,
    /// Closes the frame, pushing its result unless it reduces into a slot.
    End,
    /// Calls a function: its arguments leave the stack for a new window of
    /// locals, and the op charges the steps of one pass through its body.
    Invoke(u32),
    /// Like `Invoke`, but its result immediately overwrites a caller slot.
    InvokeStore(u32, u32),
    /// Drops the window and resumes the caller, the result on the stack.
    Return,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Release {
    None,
    Slot(u32),
    Window,
}

impl Op {
    pub fn invoked(self) -> Option<u32> {
        match self {
            Self::Invoke(index) | Self::InvokeStore(index, _) => Some(index),
            _ => None,
        }
    }
}

/// A named function. Its ops come before the main expression's.
#[derive(Debug)]
pub struct Function {
    pub name: Box<str>,
    pub params: Vec<Box<str>>,
    /// Its ops are `entry..end`; the last is `Return`.
    pub entry: u32,
    pub end: u32,
    /// Straight-line cost excluding optional map bytecode.
    pub cost: u32,
    /// The locals one call needs, parameters first.
    pub slots: u32,
}

/// Constants stay thread-safe; each run materializes its own values.
#[derive(Debug, Clone)]
pub enum Const {
    Null,
    Bool(bool),
    Num(f64),
    Big(Box<str>),
    Str(Box<str>),
}
impl Const {
    pub fn value(&self) -> Value {
        match self {
            Const::Null => Value::Null,
            Const::Bool(b) => Value::Bool(*b),
            Const::Num(n) => Value::Num(*n),
            Const::Big(t) => Value::Big(Rc::from(&**t)),
            Const::Str(s) => Value::Str(Rc::from(&**s)),
        }
    }
}

/// Where an op came from. Diagnostics read `at`; a debugger reads the rest.
#[derive(Debug, Clone, Copy)]
pub struct Mark {
    /// The source offsets of the op's form: `at..end`.
    pub at: u32,
    pub end: u32,
    /// Whether a debugger stops before the op. One op per form is a stop:
    /// its own op once its operands are ready, an iteration's `Start`, the
    /// branch of a condition, a call's `Invoke`, and the `Store` of a `let`
    /// binding.
    pub stop: bool,
}

/// A name and the ops over which its slot holds its value.
#[derive(Debug)]
pub struct Binding {
    pub name: Box<str>,
    pub slot: u32,
    /// The first op that can write the slot for this binding.
    pub start: u32,
    /// The ops `from..to` see the binding.
    pub from: u32,
    pub to: u32,
}

enum Node {
    Const(Const),
    Name(String),
    List(Vec<Spanned>),
}
struct Spanned {
    node: Node,
    at: u32,
    /// The offset just past the node.
    end: u32,
    /// Closed by the end of the source or a bracket, not its own closer.
    implied: bool,
}

pub fn compile(source: &str, limits: &Limits) -> Result<Program, Error> {
    compile_scoped(source, limits, &[])
}

/// Compiles a program whose main expression already sees `names`, bound to
/// its first slots in order: how a debugger evaluates an expression where a
/// run stopped.
pub fn compile_scoped(source: &str, limits: &Limits, names: &[&str]) -> Result<Program, Error> {
    // before anything is built from it: the limit bounds that work too.
    if source.len() > limits.source {
        return Err(Error::new(format!(
            "source exceeds {} bytes",
            limits.source
        )));
    }
    let lines: Vec<u32> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| to_u32(i + 1)))
        .collect();
    let fail = |message: String, at: u32| Error::at(message, &lines, at);
    let mut reader = Reader {
        text: source,
        bytes: source.as_bytes(),
        at: 0,
        limit: limits.depth,
        closed: false,
    };
    reader.space();
    if reader.at == source.len() {
        return Err(Error::new("source is empty; give one expression".into()));
    }
    // functions come first, then the one expression the program returns.
    let mut forms = Vec::new();
    loop {
        let form = reader.node(0).map_err(|(m, at)| fail(m, at))?;
        reader.space();
        // surplus closers after a form change nothing; models add them.
        while matches!(reader.bytes.get(reader.at), Some(b')' | b']' | b'}')) {
            reader.at += 1;
            reader.space();
        }
        let last = reader.at == source.len();
        let defines = form_name_of(&form) == Some("defn");
        if !last && !defines {
            let message = if form_name_of(&form) == Some("let") {
                "one expression per program; if the next expression is the let body, keep the body inside let: (let x 1 y 2 (+ x y)), not (let x 1 y 2) (+ x y). For separate expressions use (do ...)"
            } else {
                "one expression per program; wrap several in (do ...), and put every (defn ...) before it"
            };
            return Err(fail(message.into(), to_u32(reader.at)));
        }
        forms.push(form);
        if last {
            break;
        }
    }
    // most forms are a few bytes an op; room up front saves the regrowth.
    let room = (source.len() / 4).min(limits.instructions);
    let compiler = |parallel_maps| Compiler {
        ops: Vec::with_capacity(room),
        marks: Vec::with_capacity(room),
        bindings: Vec::new(),
        span_end: 0,
        consts: Vec::new(),
        scope: Vec::new(),
        slots: 0,
        max_ops: limits.instructions,
        functions: Vec::new(),
        named: HashMap::new(),
        body: None,
        parallel_maps,
        optional_ops: 0,
        effectful: Vec::new(),
        prefetched: None,
        entry: 0,
        source: source.as_bytes(),
        names,
    };
    let misread = forms
        .iter()
        .flat_map(expressions)
        .find_map(overfull)
        .filter(|_| reader.closed)
        .or_else(|| forms.iter().flat_map(expressions).find_map(ambiguous));
    if let Some((m, at)) = misread {
        return Err(fail(m, at));
    }
    let (main, definitions) = forms.split_last().expect("at least one form");
    let mut c = compiler(true);
    if let Err((message, at)) = c.program(definitions, main) {
        if !c.parallel_maps || c.ops.len() < limits.instructions {
            return Err(fail(message, at));
        }
        // An optional path must not make an otherwise valid program too large.
        c = compiler(false);
        c.program(definitions, main)
            .map_err(|(m, at)| fail(m, at))?;
    }
    mark_releases(&mut c.ops);
    Ok(Program {
        ops: c.ops,
        marks: c.marks,
        bindings: c.bindings,
        consts: c.consts,
        functions: c.functions,
        entry: c.entry,
        main_at: main.at,
        slots: c.slots as usize,
        lines,
        limits: limits.clone(),
    })
}

/// Mark slots that cannot be read before a result is stored or returned.
/// No ops are added: step budgets, jump targets and debug stops stay put.
fn mark_releases(ops: &mut [Op]) {
    for at in 0..ops.len() {
        let op = ops[at];
        if !matches!(op, Op::Assoc(_) | Op::Invoke(_)) {
            continue;
        }
        let mut next = at + 1;
        let release = loop {
            match ops.get(next) {
                Some(Op::Store(slot)) => break Release::Slot(*slot),
                Some(Op::Return) => break Release::Window,
                Some(Op::Clear(_)) => next += 1,
                // Jump only goes forward; back edges are Loop.
                Some(Op::Jump(target)) => next = *target as usize,
                _ => break Release::None,
            }
        };
        ops[at] = match (op, release) {
            (Op::Assoc(_), _) => Op::Assoc(release),
            (Op::Invoke(index), Release::Slot(slot)) => Op::InvokeStore(index, slot),
            _ => op,
        };
    }
}

fn to_u32(n: usize) -> u32 {
    u32::try_from(n).unwrap_or(u32::MAX)
}

type Fail = (String, u32);

struct Reader<'a> {
    text: &'a str,
    bytes: &'a [u8],
    at: usize,
    limit: u32,
    /// Whether the end of the source closed open forms.
    closed: bool,
}

impl Reader<'_> {
    fn space(&mut self) {
        while let Some(&b) = self.bytes.get(self.at) {
            match b {
                b' ' | b'\n' | b'\r' | b'\t' => self.at += 1,
                b';' => {
                    while self.bytes.get(self.at).is_some_and(|&b| b != b'\n') {
                        self.at += 1;
                    }
                }
                _ => break,
            }
        }
    }
    fn node(&mut self, depth: u32) -> Result<Spanned, Fail> {
        let at = to_u32(self.at);
        let mut implied = false;
        let node = match self.bytes.get(self.at) {
            None => return Err(("unexpected end of source; is a ) missing?".into(), at)),
            Some(b'(') => {
                if depth >= self.limit {
                    return Err((format!("nesting exceeds depth {}", self.limit), at));
                }
                self.at += 1;
                let mut items = Vec::new();
                loop {
                    self.space();
                    match self.bytes.get(self.at) {
                        Some(b')') => {
                            self.at += 1;
                            break;
                        }
                        // models often drop final parentheses: the end of the
                        // source, or a bracket, closes the forms still open
                        // inside it, unless `ambiguous` finds a second reading.
                        // A bracket's own collection consumes it.
                        None | Some(b']' | b'}') => {
                            self.closed = true;
                            implied = true;
                            break;
                        }
                        _ => items.push(self.node(depth + 1)?),
                    }
                }
                Node::List(items)
            }
            Some(&b @ (b')' | b']' | b'}' | b':' | b',')) => {
                return Err((format!("unexpected {}", char::from(b)), at));
            }
            // models write JSON data directly; its values may be expressions.
            Some(b'{' | b'[') => return self.collection(depth),
            Some(b'"') => {
                let text = self.string()?;
                self.delimited(at)?;
                Node::Const(Const::Str(text.into()))
            }
            Some(b'-' | b'0'..=b'9')
                if self.bytes[self.at] != b'-'
                    || self.bytes.get(self.at + 1).is_some_and(u8::is_ascii_digit) =>
            {
                let (start, end) =
                    scan_number(self.bytes, self.at).ok_or(("invalid number".to_string(), at))?;
                self.at = end;
                self.delimited(at)?;
                match number_value(&self.text[start..end]).map_err(|e| (e.to_string(), at))? {
                    Value::Big(token) => Node::Const(Const::Big(Box::from(&*token))),
                    Value::Num(n) => Node::Const(Const::Num(n)),
                    _ => unreachable!("numbers decode to numbers"),
                }
            }
            Some(_) => {
                let start = self.at;
                while self
                    .bytes
                    .get(self.at)
                    .is_some_and(|b| !b" \n\r\t()\";,:[]{}".contains(b))
                {
                    self.at += 1;
                }
                match &self.text[start..self.at] {
                    "true" => Node::Const(Const::Bool(true)),
                    "false" => Node::Const(Const::Bool(false)),
                    "null" => Node::Const(Const::Null),
                    name => Node::Name(name.into()),
                }
            }
        };
        Ok(Spanned {
            node,
            at,
            end: to_u32(self.at),
            implied,
        })
    }
    /// Reads `[a, b]` as `(list a b)` and `{"k": v}` as `(object "k" v)`;
    /// commas and colons are optional, and values are any expressions.
    fn collection(&mut self, depth: u32) -> Result<Spanned, Fail> {
        let at = to_u32(self.at);
        if depth >= self.limit {
            return Err((format!("nesting exceeds depth {}", self.limit), at));
        }
        let object = self.bytes[self.at] == b'{';
        let close = if object { b'}' } else { b']' };
        self.at += 1;
        let head = if object { "object" } else { "list" };
        let mut items = vec![Spanned {
            node: Node::Name(head.into()),
            at,
            end: at + 1,
            implied: false,
        }];
        let mut implied = false;
        loop {
            self.separators();
            match self.bytes.get(self.at) {
                Some(&b) if b == close => {
                    self.at += 1;
                    break;
                }
                // like an unclosed list, the end of the source closes it.
                None => {
                    self.closed = true;
                    implied = true;
                    break;
                }
                Some(b')' | b']' | b'}') => {
                    return Err(("mismatched closing bracket".into(), to_u32(self.at)));
                }
                Some(_) if object => {
                    let key_at = to_u32(self.at);
                    if self.bytes.get(self.at) != Some(&b'"') {
                        return Err((
                            "object literal keys must be strings; use (object key value ...) for computed keys".into(),
                            key_at,
                        ));
                    }
                    let key = self.string()?;
                    let key_end = to_u32(self.at);
                    self.space();
                    // {"k": v} and Clojure-style {"k" v} both read.
                    if self.bytes.get(self.at) == Some(&b':') {
                        self.at += 1;
                    }
                    self.separators();
                    if matches!(self.bytes.get(self.at), None | Some(b'}')) {
                        return Err(("an object literal key needs a value".into(), key_at));
                    }
                    items.push(Spanned {
                        node: Node::Const(Const::Str(key.into())),
                        at: key_at,
                        end: key_end,
                        implied: false,
                    });
                    items.push(self.node(depth + 1)?);
                }
                Some(_) => items.push(self.node(depth + 1)?),
            }
        }
        Ok(Spanned {
            node: Node::List(items),
            at,
            end: to_u32(self.at),
            implied,
        })
    }
    fn separators(&mut self) {
        self.space();
        while self.bytes.get(self.at) == Some(&b',') {
            self.at += 1;
            self.space();
        }
    }
    fn delimited(&self, at: u32) -> Result<(), Fail> {
        match self.bytes.get(self.at) {
            None
            | Some(b' ' | b'\n' | b'\r' | b'\t' | b'(' | b')' | b';' | b',' | b']' | b'}' | b':') => {
                Ok(())
            }
            _ => Err(("a literal must end at a space or parenthesis".into(), at)),
        }
    }
    fn string(&mut self) -> Result<String, Fail> {
        let at = to_u32(self.at);
        let start = self.at;
        self.at += 1;
        loop {
            match self.bytes.get(self.at) {
                None => return Err(("unterminated string".into(), at)),
                Some(b'\\') => {
                    // no such escape, and the rewrite below would turn it into another.
                    if let Some(b'\n' | b'\r' | b'\t') = self.bytes.get(self.at + 1) {
                        return Err((
                            "a backslash cannot come before a raw line break or tab; write \\\\ for a backslash".into(),
                            at,
                        ));
                    }
                    self.at += 2;
                }
                Some(b'"') => {
                    self.at += 1;
                    break;
                }
                Some(_) => self.at += 1,
            }
        }
        let token = self
            .text
            .get(start..self.at)
            .ok_or(("invalid string".to_string(), at))?;
        // programs embed scripts; raw line breaks and tabs mean themselves.
        let escaped;
        let token = if token.bytes().any(|b| matches!(b, b'\n' | b'\r' | b'\t')) {
            escaped = token
                .replace('\n', "\\n")
                .replace('\r', "\\r")
                .replace('\t', "\\t");
            escaped.as_str()
        } else {
            token
        };
        let mut budget = super::Budget::unlimited();
        match super::json::parse(token, &mut budget) {
            Ok(Value::Str(s)) => Ok(s.to_string()),
            Ok(_) => unreachable!("a quoted token is a string"),
            Err(e) => Err((format!("invalid string literal: {e}"), at)),
        }
    }
}

/// The most arguments each fixed-arity form takes.
fn most_arguments(name: &str) -> Option<usize> {
    Some(match name {
        "not" | "len" | "type" | "keys" | "json" | "str" | "reverse" | "resolve" | "floor"
        | "ceil" | "flatten" => 1,
        "and" | "or" | "has" | "split" | "contains" | "call" | "try-call" | "=" | "<" | ">"
        | "<=" | ">=" | "-" | "/" | "round" | "defer" | "num" | "join" => 2,
        "if" | "map" | "filter" | "sort-by" | "group-by" | "sum" | "get-or" | "assoc" | "slice" => {
            3
        }
        "reduce" => 5,
        _ => return None,
    })
}

/// The expressions of a top-level form: a definition's body, since its
/// parameter list holds names, whatever forms they spell.
fn expressions(form: &Spanned) -> &[Spanned] {
    match &form.node {
        Node::List(items) if form_name(items) == Some("defn") => items.get(3..).unwrap_or(&[]),
        _ => std::slice::from_ref(form),
    }
}

/// Finds the innermost fixed-arity form with too many arguments. A
/// missing ) moves later forms inside it, and the end of the source then
/// closes the rest, so this names the real mistake instead of an outer one.
fn overfull(node: &Spanned) -> Option<(String, u32)> {
    let Node::List(items) = &node.node else {
        return None;
    };
    if let Some(found) = items.iter().find_map(overfull) {
        return Some(found);
    }
    let head = form_name(items)?;
    let most = most_arguments(head)?;
    let n = items.len() - 1;
    (n > most).then(|| {
        let moved: Vec<String> = items[most + 1..].iter().take(6).map(brief).collect();
        let more = if n - most > 6 { ", ..." } else { "" };
        (
            format!(
                "({head} ...) has {n} arguments but takes at most {most}; a closing parenthesis is probably missing inside it. These arguments moved in from after it: {}{more}. Close the {head} before the first of them.",
                moved.join(", ")
            ),
            node.at,
        )
    })
}

/// Finds a form whose missing ) has two readings: its last arguments may
/// instead follow it in the enclosing form. Nothing tells them apart, so the
/// model must say. A closer is missing when the form or the enclosing form was
/// closed implicitly. A single argument moves, or a key and value into an
/// object. A bare atom moves only where real programs write one: out of + or *
/// into a variadic form, into - or num, or as round's whole-number decimals. A
/// form left too short to be worth writing is no reading at all.
fn ambiguous(node: &Spanned) -> Option<(String, u32)> {
    let Node::List(items) = &node.node else {
        return None;
    };
    if let Some(found) = items.iter().find_map(ambiguous) {
        return Some(found);
    }
    let outer = form_name(items)?;
    let last = items.last()?;
    let Node::List(args) = &last.node else {
        return None;
    };
    if !node.implied && !last.implied {
        return None;
    }
    let inner = form_name(args)?;
    let fewest = match inner {
        "list" | "round" | "num" => 1,
        "do" | "+" | "*" | "concat" | "get" => 2,
        _ => return None,
    };
    let n = args.len() - 1;
    let moved = if outer == "object" { 2 } else { 1 };
    if n < fewest + moved {
        return None;
    }
    let variadic = matches!(outer, "list" | "do" | "+" | "*" | "concat" | "get");
    let room = most_arguments(outer).is_some_and(|most| items.len() - 1 < most);
    let fits = match (&args[n].node, outer) {
        _ if outer == "object" => matches!(args[n - 1].node, Node::Const(Const::Str(_))),
        (Node::List(_), _) => variadic || room,
        (Node::Const(Const::Num(d)), "round") => {
            room && d.fract() == 0.0 && (0.0..=15.0).contains(d)
        }
        // a string cannot follow a number in -, so it has no second reading.
        (Node::Const(Const::Str(_)), "-") => false,
        (_, "-" | "num") => room,
        _ => variadic && matches!(inner, "+" | "*"),
    };
    fits.then(|| {
        let moved: Vec<String> = args[n + 1 - moved..].iter().map(brief).collect();
        (
            format!(
                "a closing parenthesis is missing, and {} could end ({inner} ...) or follow it in ({outer} ...). Write every closing parenthesis.",
                moved.join(" ")
            ),
            last.at,
        )
    })
}

/// The head of a form, when the node is one.
fn form_name_of(node: &Spanned) -> Option<&str> {
    match &node.node {
        Node::List(items) => form_name(items),
        _ => None,
    }
}

/// Every built-in form. A function cannot take one of these names, since a
/// call to it would run the form instead.
pub(crate) const FORMS: &[&str] = &[
    "let", "do", "if", "and", "or", "map", "filter", "sort-by", "group-by", "sum", "reduce",
    "list", "object", "get", "concat", "+", "*", "has", "len", "type", "keys", "-", "/", "=", "<",
    ">", "<=", ">=", "not", "json", "call", "try-call", "defer", "resolve", "split", "join",
    "contains", "slice", "str", "reverse", "flatten", "assoc", "get-or", "round", "floor", "ceil",
    "num", "defn",
];

fn form_name(items: &[Spanned]) -> Option<&str> {
    match &items.first()?.node {
        Node::Name(name) => Some(name),
        _ => None,
    }
}

/// A short name for a node: a variable, a literal, or `(head ...)`.
fn brief(node: &Spanned) -> String {
    match &node.node {
        Node::Name(name) => name.clone(),
        Node::Const(Const::Str(s)) => format!("{:?}", s.chars().take(20).collect::<String>()),
        Node::Const(Const::Num(n)) => n.to_string(),
        Node::Const(_) => "a literal".into(),
        Node::List(items) => match form_name(items) {
            Some(head) => format!("({head} ...)"),
            None => "(...)".into(),
        },
    }
}

impl Spanned {
    fn any_form(&self, test: &mut impl FnMut(&str) -> bool) -> bool {
        match &self.node {
            Node::List(items) => {
                form_name(items).is_some_and(&mut *test)
                    || items.iter().skip(1).any(|item| item.any_form(test))
            }
            _ => false,
        }
    }
}

struct MapRead<'a> {
    call: &'a Spanned,
    tool: &'a str,
    args: &'a Spanned,
    locals: u32,
}

// Operand positions guaranteed to run, with the number of visible body-local lets.
fn eager_call(e: &Spanned, locals: u32) -> Option<(&Spanned, u32)> {
    let Node::List(items) = &e.node else {
        return None;
    };
    let head = form_name(items)?;
    match head {
        "call" => Some((e, locals)),
        "if" | "and" | "or" => eager_call(items.get(1)?, locals),
        "map" | "filter" | "reduce" | "sort-by" | "group-by" | "sum" => None,
        "let" => {
            let (body, bindings) = items.get(1..)?.split_last()?;
            let (pairs, rest) = bindings.as_chunks::<2>();
            if pairs.is_empty()
                || !rest.is_empty()
                || pairs
                    .iter()
                    .any(|[name, _]| !matches!(name.node, Node::Name(_)))
            {
                return None;
            }
            for (i, [_, value]) in pairs.iter().enumerate() {
                if let Some(call) = eager_call(value, locals + to_u32(i)) {
                    return Some(call);
                }
            }
            eager_call(body, locals + to_u32(pairs.len()))
        }
        _ => items.iter().skip(1).find_map(|arg| eager_call(arg, locals)),
    }
}

struct Compiler<'a> {
    ops: Vec<Op>,
    marks: Vec<Mark>,
    bindings: Vec<Binding>,
    /// The end of the node being compiled, which its ops record.
    span_end: u32,
    consts: Vec<Const>,
    /// The bindings in scope, innermost last; a binding's slot is its depth.
    scope: Vec<u32>,
    slots: u32,
    max_ops: usize,
    functions: Vec<Function>,
    /// Each function's index by its name. A program with no function never
    /// hashes a name: a lookup in an empty map returns at once.
    named: HashMap<Box<str>, u32>,
    body: Option<usize>,
    parallel_maps: bool,
    optional_ops: u32,
    effectful: Vec<bool>,
    prefetched: Option<(u32, u32)>,
    /// Where the main expression starts.
    entry: u32,
    source: &'a [u8],
    /// Names the main expression sees before it binds any.
    names: &'a [&'a str],
}

impl Compiler<'_> {
    // Propagate host effects through named functions, including recursive cycles.
    fn map_effects(&mut self, bodies: &[&Spanned]) {
        let mut callers = vec![Vec::new(); bodies.len()];
        let mut work = Vec::new();
        self.effectful.resize(bodies.len(), false);
        for (caller, body) in bodies.iter().enumerate() {
            body.any_form(&mut |name| {
                if let Some(&callee) = self.named.get(name) {
                    callers[callee as usize].push(caller);
                }
                if matches!(name, "call" | "try-call") && !self.effectful[caller] {
                    self.effectful[caller] = true;
                    work.push(caller);
                }
                false
            });
        }
        while let Some(callee) = work.pop() {
            for &caller in &callers[callee] {
                if !std::mem::replace(&mut self.effectful[caller], true) {
                    work.push(caller);
                }
            }
        }
    }

    fn map_read<'n>(&self, body: &'n Spanned) -> Option<MapRead<'n>> {
        let mut count = 0;
        if body.any_form(&mut |name| match name {
            "call" => {
                count += 1;
                count > 1
            }
            "try-call" => true,
            _ => self
                .named
                .get(name)
                .is_some_and(|&i| self.effectful[i as usize]),
        }) || count != 1
        {
            return None;
        }
        let (call, locals) = eager_call(body, 0)?;
        let Node::List(parts) = &call.node else {
            return None;
        };
        let [
            _,
            Spanned {
                node: Node::Const(Const::Str(tool)),
                ..
            },
            args,
        ] = parts.as_slice()
        else {
            return None;
        };
        Some(MapRead {
            call,
            tool,
            args,
            locals,
        })
    }

    fn iterate(
        &mut self,
        name: &Spanned,
        at: u32,
        body: impl FnOnce(&mut Self) -> Result<(), Fail>,
    ) -> Result<(), Fail> {
        let item = self.bind(name)?;
        let top = self.here();
        let cost_start = self.cost_position();
        let next = self.emit(Op::Next(item, 0), at)?;
        self.visible();
        body(self)?;
        self.emit(Op::Collect, at)?;
        self.back(top, cost_start, at)?;
        self.patch(next);
        self.emit(Op::End, at)?;
        self.unbind(item, at)
    }

    fn batch_map(
        &mut self,
        item: &Spanned,
        body: &Spanned,
        read: &MapRead<'_>,
        at: u32,
    ) -> Result<(), Fail> {
        // Compile the original body first, both for serial hosts and to check
        // lexical loads of the arguments without guessing about shadowing.
        let gate = self.emit_stop(Op::Jump(0), at)?;
        self.optional_ops += 1;
        let serial = self.ops.len();
        let first_local = to_u32(self.scope.len()) + 1;
        self.emit(Op::Start(Iter::Map), at)?;
        self.iterate(item, at, |c| c.expr(body))?;
        let body_local = first_local..first_local + read.locals;
        if self.ops[serial..]
            .iter()
            .zip(&self.marks[serial..])
            .any(|(op, mark)| {
                matches!(op, Op::Load(slot) if body_local.contains(slot))
                    && mark.at >= read.args.at
                    && mark.end <= read.args.end
            })
        {
            self.patch_to_serial(gate, serial);
            return Ok(());
        }
        let finish = self.emit(Op::Jump(0), at)?;
        let tool = to_u32(self.consts.len());
        self.consts.push(Const::Str(read.tool.into()));
        let batch = self.emit(Op::Charge(0), at)?;
        self.emit(Op::Start(Iter::Map), at)?;
        self.iterate(item, at, |c| {
            c.emit(Op::Load(first_local - 1), item.at)?;
            let call_span = std::mem::replace(&mut c.span_end, read.call.end);
            c.emit(Op::Const(tool), read.call.at)?;
            c.expr(read.args)?;
            c.emit_stop(Op::DeferCall, read.call.at)?;
            c.span_end = call_span;
            c.emit(Op::List(2), at).map(drop)
        })?;
        let call_span = std::mem::replace(&mut self.span_end, read.call.end);
        self.emit(Op::Resolve, read.call.at)?;
        self.span_end = call_span;
        let pair = Spanned {
            node: Node::Name(String::new()),
            at,
            end: self.span_end,
            implied: false,
        };
        self.emit(Op::Start(Iter::Map), at)?;
        self.iterate(&pair, at, |c| {
            let pair = first_local - 1;
            let bound = c.bind(item)?;
            c.pair_field(pair, 0.0, at)?;
            c.emit(Op::Store(bound), at)?;
            c.visible();
            let reply = c.open("".into());
            c.pair_field(pair, 1.0, at)?;
            c.emit(Op::Store(reply), at)?;
            let old = c.prefetched.replace((read.call.at, reply));
            c.expr(body)?;
            c.prefetched = old;
            c.unbind(reply, at)?;
            c.unbind(bound, at)
        })?;
        self.patch(finish);
        let batch_pc = to_u32(batch);
        let cost = self.here() - batch_pc;
        self.ops[batch] = Op::Charge(cost);
        self.ops[gate] = Op::BatchMap(tool, batch_pc);
        self.optional_ops += cost + 1; // generated path and serial jump over it
        Ok(())
    }

    fn patch_to_serial(&mut self, gate: usize, serial: usize) {
        self.ops[gate] = Op::Jump(to_u32(serial));
    }

    fn pair_field(&mut self, pair: u32, index: f64, at: u32) -> Result<(), Fail> {
        self.emit(Op::Load(pair), at)?;
        self.constant(Const::Num(index), at)?;
        self.emit(Op::Get(1), at).map(drop)
    }

    /// Compiles each function, then the main expression after them, so a run
    /// that falls off the end of the ops has finished the program.
    fn program(&mut self, definitions: &[Spanned], main: &Spanned) -> Result<(), Fail> {
        if form_name_of(main) == Some("defn") {
            // a missing ) can move the final expression inside the last function.
            self.declare(main)?;
            return Err((
                "a program ends with one expression after its functions; call one, such as (name ...)".into(),
                main.at,
            ));
        }
        // every signature first, so functions may call each other in any order.
        let mut bodies = Vec::with_capacity(definitions.len());
        for definition in definitions {
            bodies.push(self.declare(definition)?);
        }
        self.parallel_maps = self.parallel_maps
            && !bodies
                .iter()
                .copied()
                .chain([main])
                .any(|body| body.any_form(&mut |name| matches!(name, "defer" | "resolve")));
        if self.parallel_maps {
            self.map_effects(&bodies);
        }
        for (index, body) in bodies.into_iter().enumerate() {
            let entry = self.here();
            let cost_start = self.cost_position();
            self.scope.clear();
            self.slots = 0;
            for i in 0..self.functions[index].params.len() {
                self.open(self.functions[index].params[i].clone());
            }
            self.body = Some(index);
            self.expr(body)?;
            self.span_end = body.end;
            self.emit(Op::Return, body.at)?;
            let end = self.here();
            for binding in self.scope.drain(..) {
                self.bindings[binding as usize].to = end;
            }
            let cost = self.cost_position() - cost_start;
            let function = &mut self.functions[index];
            function.entry = entry;
            function.end = end;
            function.cost = cost;
            function.slots = self.slots;
        }
        self.body = None;
        self.entry = self.here();
        self.slots = 0;
        for name in self.names {
            self.open((*name).into());
        }
        self.expr(main)
    }

    fn parameters<'n>(&self, node: &'n Spanned) -> Option<&'n [Spanned]> {
        let Node::List(list) = &node.node else {
            return None;
        };
        // [a b] reads as (list a b). Drop only the bracket's own head.
        let bracket = self.source.get(node.at as usize) == Some(&b'[');
        list.get(usize::from(bracket)..)
    }

    /// Reads `(defn name (params) body)` and returns its body.
    fn declare<'n>(&mut self, definition: &'n Spanned) -> Result<&'n Spanned, Fail> {
        const SHAPE: &str = "(defn name (params) body)";
        let Node::List(items) = &definition.node else {
            unreachable!("a definition is a form")
        };
        let Some(Node::Name(name)) = items.get(1).map(|item| &item.node) else {
            return Err((format!("defn needs a name: {SHAPE}"), definition.at));
        };
        if FORMS.contains(&name.as_str()) {
            return Err((
                format!("{name} is a built-in form; give the function another name"),
                items[1].at,
            ));
        }
        if self.named.contains_key(name.as_str()) {
            return Err((format!("function {name} is already defined"), items[1].at));
        }
        let Some(listed) = items.get(2).and_then(|item| self.parameters(item)) else {
            return Err((
                format!("defn {name} needs a parameter list, () for none: {SHAPE}"),
                definition.at,
            ));
        };
        let mut params: Vec<Box<str>> = Vec::with_capacity(listed.len());
        let mut seen = HashSet::with_capacity(listed.len());
        for param in listed {
            let Node::Name(text) = &param.node else {
                return Err((
                    format!("parameters are names, but {} is not; {SHAPE}", brief(param)),
                    param.at,
                ));
            };
            if !seen.insert(text.as_str()) {
                return Err((format!("parameter {text} is listed twice"), param.at));
            }
            params.push(text.as_str().into());
        }
        match items.len() {
            4 => {}
            0..=3 => return Err((format!("defn {name} needs a body: {SHAPE}"), definition.at)),
            _ => {
                return Err((
                    format!(
                        "defn {name} takes one body, but {} follows it; a closing parenthesis is probably missing before it, or wrap several steps in (do ...)",
                        brief(&items[4])
                    ),
                    items[4].at,
                ));
            }
        }
        self.named
            .insert(name.as_str().into(), to_u32(self.functions.len()));
        self.functions.push(Function {
            name: name.as_str().into(),
            params,
            entry: 0,
            end: 0,
            cost: 0,
            slots: 0,
        });
        Ok(&items[3])
    }

    fn emit(&mut self, op: Op, at: u32) -> Result<usize, Fail> {
        if self.ops.len() >= self.max_ops {
            return Err((format!("program exceeds {} instructions", self.max_ops), at));
        }
        self.ops.push(op);
        self.marks.push(Mark {
            at,
            end: self.span_end,
            stop: false,
        });
        Ok(self.ops.len() - 1)
    }
    /// Emits the op a debugger stops at for the form being compiled.
    fn emit_stop(&mut self, op: Op, at: u32) -> Result<usize, Fail> {
        let index = self.emit(op, at)?;
        self.marks[index].stop = true;
        Ok(index)
    }
    fn constant(&mut self, value: Const, at: u32) -> Result<(), Fail> {
        let index = to_u32(self.consts.len());
        self.consts.push(value);
        self.emit(Op::Const(index), at).map(drop)
    }
    /// Closes an iteration; straight-line code is bounded by its length.
    fn back(&mut self, top: u32, cost_start: u32, at: u32) -> Result<(), Fail> {
        let cost = self.cost_position() - cost_start + 1;
        self.emit(Op::Loop(top, cost), at).map(drop)
    }
    fn cost_position(&self) -> u32 {
        self.here() - self.optional_ops
    }
    fn here(&self) -> u32 {
        to_u32(self.ops.len())
    }
    fn patch(&mut self, index: usize) {
        let target = self.here();
        match &mut self.ops[index] {
            Op::Jump(t) | Op::BranchFalse(t) | Op::BranchTrue(t) | Op::Next(_, t) => *t = target,
            _ => unreachable!("only jumps are patched"),
        }
    }
    fn bind(&mut self, name: &Spanned) -> Result<u32, Fail> {
        let Node::Name(text) = &name.node else {
            return Err(("expected a variable name".into(), name.at));
        };
        // heads always name forms, so a variable may share a form's name.
        Ok(self.open(text.as_str().into()))
    }
    /// Opens a binding in the next slot.
    fn open(&mut self, name: Box<str>) -> u32 {
        let slot = to_u32(self.scope.len());
        let here = self.here();
        self.scope.push(to_u32(self.bindings.len()));
        self.bindings.push(Binding {
            name,
            slot,
            start: here,
            from: here,
            to: u32::MAX,
        });
        self.slots = self.slots.max(slot + 1);
        slot
    }
    /// The slot of the innermost binding of `name`.
    fn lookup(&self, name: &str) -> Option<u32> {
        self.scope
            .iter()
            .rev()
            .map(|&binding| &self.bindings[binding as usize])
            .find(|binding| &*binding.name == name)
            .map(|binding| binding.slot)
    }
    /// Marks the newest binding as holding its value from the next op on.
    fn visible(&mut self) {
        let here = self.here();
        if let Some(&binding) = self.scope.last() {
            self.bindings[binding as usize].from = here;
        }
    }
    fn unbind(&mut self, slot: u32, at: u32) -> Result<(), Fail> {
        if let Some(binding) = self.scope.pop() {
            self.bindings[binding as usize].to = self.here();
        }
        self.emit(Op::Clear(slot), at).map(drop)
    }
    fn sequence(&mut self, body: &[Spanned], at: u32) -> Result<(), Fail> {
        for (i, e) in body.iter().enumerate() {
            if i > 0 {
                self.emit(Op::Pop, at)?;
            }
            self.expr(e)?;
        }
        Ok(())
    }

    fn expr(&mut self, e: &Spanned) -> Result<(), Fail> {
        // a node's ops record its extent; its children restore it on return.
        let outer = std::mem::replace(&mut self.span_end, e.end);
        let compiled = self.node(e);
        self.span_end = outer;
        compiled
    }

    fn unknown(&self, name: &str) -> String {
        if let Some(&index) = self.named.get(name) {
            let params = &self.functions[index as usize].params;
            let shape = std::iter::once(name)
                .chain(params.iter().map(|param| &**param))
                .collect::<Vec<_>>()
                .join(" ");
            return format!("{name} is a function, not a value; call it, as in ({shape})");
        }
        if let Some(index) = self.body {
            let function = &self.functions[index].name;
            return format!(
                "unknown variable {name}; {function} sees only its parameters, so add {name} to them and pass it in"
            );
        }
        format!("unknown variable {name}")
    }

    // A common two-argument spelling passes a function as a value. Show
    // how the binding and its body fit around the array instead.
    fn iterator_hint(&self, name: &str, function: &Spanned, array: &Spanned) -> Option<String> {
        // Keep examples short and on one line. Omit string literals.
        let snippet = |e: &Spanned| {
            let bytes = &self.source[e.at as usize..e.end as usize];
            if bytes.len() > 80 || e.implied || bytes.contains(&b'"') {
                return None;
            }
            std::str::from_utf8(bytes)
                .ok()
                .filter(|text| !text.contains(char::is_control))
        };
        let (item, expression) = match &function.node {
            Node::Name(f) if self.lookup(f).is_none() => {
                let item = if let Some(&index) = self.named.get(f.as_str()) {
                    let [param] = &self.functions[index as usize].params[..] else {
                        return None;
                    };
                    &**param
                } else if most_arguments(f) == Some(1) || matches!(f.as_str(), "num" | "round") {
                    "item"
                } else {
                    return None;
                };
                if item.len() > 80 || item.contains(char::is_control) {
                    return None;
                }
                (item, format!("({} {item})", snippet(function)?))
            }
            Node::List(parts) if matches!(form_name(parts), Some("fn" | "lambda")) => {
                let [_, params, body] = &parts[..] else {
                    return None;
                };
                let [param] = self.parameters(params)? else {
                    return None;
                };
                if !matches!(param.node, Node::Name(_)) {
                    return None;
                }
                (
                    snippet(param)?,
                    snippet(body).unwrap_or("<expression>").to_owned(),
                )
            }
            _ => return None,
        };
        let items = snippet(array).unwrap_or("<array>");
        Some(format!(
            "{name} binds each item by name. Put the expression after the array, as in ({name} {item} {items} {expression})"
        ))
    }

    fn node(&mut self, e: &Spanned) -> Result<(), Fail> {
        if let Some((at, slot)) = self.prefetched
            && at == e.at
            && form_name_of(e) == Some("call")
        {
            return self.emit(Op::Load(slot), at).map(drop);
        }
        match &e.node {
            Node::Const(c) => self.constant(c.clone(), e.at),
            Node::Name(name) => {
                let Some(slot) = self.lookup(name) else {
                    return Err((self.unknown(name), e.at));
                };
                self.emit(Op::Load(slot), e.at).map(drop)
            }
            Node::List(items) => {
                let Some(Spanned {
                    node: Node::Name(head),
                    ..
                }) = items.first()
                else {
                    return Err((
                        "a list must start with a form name, such as (list ...) for data".into(),
                        e.at,
                    ));
                };
                self.form(head, &items[1..], e.at)
            }
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one match maps every form to bytecode"
    )]
    fn form(&mut self, name: &str, args: &[Spanned], at: u32) -> Result<(), Fail> {
        let n = args.len();
        let arity = |ok: bool, shape: &str| -> Result<(), Fail> {
            let plural = if n == 1 { "" } else { "s" };
            ok.then_some(())
                .ok_or_else(|| (format!("({name} {shape}); got {n} argument{plural}"), at))
        };
        // before the forms: should a form ever be left out of `FORMS`, a
        // function with its name is called as written, not silently ignored.
        if let Some(&index) = self.named.get(name) {
            let params = &self.functions[index as usize].params;
            if n != params.len() {
                arity(false, &params.join(" "))?;
            }
            for arg in args {
                self.expr(arg)?;
            }
            return self.emit_stop(Op::Invoke(index), at).map(drop);
        }
        let builtin = match name {
            "defn" => {
                return Err((
                    "defn defines a function at the top level, before the final expression; it cannot be nested".into(),
                    at,
                ));
            }
            "let" => {
                // a step beside the body sits where a name goes: say which.
                if let Some(misplaced) = args
                    .iter()
                    .take(n.saturating_sub(1))
                    .step_by(2)
                    .find(|arg| !matches!(arg.node, Node::Name(_)))
                {
                    // only a form can be a step meant for the body.
                    let advice = if matches!(misplaced.node, Node::List(_)) {
                        "; let has one body, so run steps before it inside the body with (do ...): (let x 1 (do (step x) x))"
                    } else {
                        ""
                    };
                    return Err((
                        format!(
                            "let takes a name before each value, but {} stands where a name goes{advice}",
                            brief(misplaced)
                        ),
                        misplaced.at,
                    ));
                }
                // an even count is all bindings and no body: a ) is misplaced.
                if n >= 2
                    && n.is_multiple_of(2)
                    && let Node::Name(last) = &args[n - 2].node
                {
                    return Err((
                        format!(
                            "let has no body after its last binding {last}; a closing parenthesis is probably misplaced"
                        ),
                        at,
                    ));
                }
                arity(n >= 3 && n % 2 == 1, "name value [name value]... body")?;
                // each value sees the bindings before it.
                let mut slots = Vec::new();
                for pair in args[..n - 1].chunks(2) {
                    self.expr(&pair[1])?;
                    let slot = self.bind(&pair[0])?;
                    // a debugger stops at the name, with its value ready.
                    let form_end = std::mem::replace(&mut self.span_end, pair[0].end);
                    self.emit_stop(Op::Store(slot), pair[0].at)?;
                    self.span_end = form_end;
                    self.visible();
                    slots.push(slot);
                }
                self.expr(&args[n - 1])?;
                for slot in slots.into_iter().rev() {
                    self.unbind(slot, at)?;
                }
                return Ok(());
            }
            "do" => {
                arity(n >= 1, "expression...")?;
                return self.sequence(args, at);
            }
            "if" => {
                arity(n == 3, "condition then else")?;
                self.expr(&args[0])?;
                let otherwise = self.emit_stop(Op::BranchFalse(0), at)?;
                self.expr(&args[1])?;
                let end = self.emit(Op::Jump(0), at)?;
                self.patch(otherwise);
                self.expr(&args[2])?;
                self.patch(end);
                return Ok(());
            }
            "and" | "or" => {
                arity(n == 2, "left right")?;
                self.expr(&args[0])?;
                let short = self.emit_stop(
                    if name == "and" {
                        Op::BranchFalse(0)
                    } else {
                        Op::BranchTrue(0)
                    },
                    at,
                )?;
                self.expr(&args[1])?;
                self.emit(Op::Bool, at)?;
                let end = self.emit(Op::Jump(0), at)?;
                self.patch(short);
                self.constant(Const::Bool(name == "or"), at)?;
                self.patch(end);
                return Ok(());
            }
            "map" | "filter" | "sort-by" | "group-by" | "sum" => {
                if let [function, array] = args
                    && let Some(hint) = self.iterator_hint(name, function, array)
                {
                    return Err((hint, function.at));
                }
                arity(n == 3, "item array expression")?;
                if matches!(name, "sort-by" | "group-by")
                    && let (Node::Name(array), Node::Name(item)) = (&args[0].node, &args[1].node)
                    && self.lookup(array).is_some()
                    && self.lookup(item).is_none()
                {
                    let key = match &args[2].node {
                        Node::Name(key) => key.as_str(),
                        _ => "<key expression>",
                    };
                    return Err((
                        format!(
                            "unknown variable {item}; if the item and array are swapped, try ({name} {item} {array} {key})"
                        ),
                        args[1].at,
                    ));
                }
                self.expr(&args[1])?;
                let kind = match name {
                    "map" => Iter::Map,
                    "filter" => Iter::Filter,
                    "group-by" => Iter::Group,
                    "sum" => Iter::Sum,
                    _ => Iter::Sort,
                };
                if name == "map"
                    && self.parallel_maps
                    && let Some(read) = self.map_read(&args[2])
                {
                    return self.batch_map(&args[0], &args[2], &read, at);
                }
                self.emit_stop(Op::Start(kind), at)?;
                self.iterate(&args[0], at, |c| c.expr(&args[2]))?;
                return Ok(());
            }
            "reduce" => {
                arity(n == 5, "accumulator initial item array expression")?;
                self.expr(&args[1])?;
                // the array cannot see the accumulator, bound only for the body.
                self.expr(&args[3])?;
                let acc = self.bind(&args[0])?;
                // Start pops the array; the initial value below it seeds the accumulator.
                self.emit_stop(Op::Start(Iter::Reduce), at)?;
                self.emit(Op::Store(acc), at)?;
                self.visible();
                let item = self.bind(&args[2])?;
                let top = self.here();
                let cost_start = self.cost_position();
                let next = self.emit(Op::Next(item, 0), at)?;
                self.visible();
                self.expr(&args[4])?;
                self.emit(Op::Store(acc), at)?;
                self.back(top, cost_start, at)?;
                self.patch(next);
                self.emit(Op::End, at)?;
                self.unbind(item, at)?;
                self.emit(Op::Load(acc), at)?;
                return self.unbind(acc, at);
            }
            "list" => (Op::List(to_u32(n)), None),
            "object" => {
                arity(n.is_multiple_of(2), "\"key\" value ...")?;
                (Op::Object(to_u32(n / 2)), None)
            }
            "get" => {
                arity(n >= 2, "container key...")?;
                (Op::Get(to_u32(n - 1)), None)
            }
            "concat" => {
                arity(n >= 1, "value...")?;
                (Op::Concat(to_u32(n)), None)
            }
            "+" | "*" => {
                arity(n >= 2, "number number...")?;
                let op = if name == "+" { Op::Add } else { Op::Mul };
                self.expr(&args[0])?;
                for arg in &args[1..] {
                    self.expr(arg)?;
                    self.emit(op, at)?;
                }
                // the last one completes the form.
                let last = self.ops.len() - 1;
                self.marks[last].stop = true;
                return Ok(());
            }
            "has" => (Op::Has, Some((2, "container key"))),
            "len" => (Op::Len, Some((1, "value"))),
            "type" => (Op::Type, Some((1, "value"))),
            "keys" => (Op::Keys, Some((1, "object"))),
            "-" if n == 1 => {
                // (- a) negates: 0 - a.
                self.constant(Const::Num(0.0), at)?;
                self.expr(&args[0])?;
                return self.emit_stop(Op::Sub, at).map(drop);
            }
            "-" => (Op::Sub, Some((2, "a b, or (- a) to negate"))),
            "/" => (Op::Div, Some((2, "number number"))),
            "=" => (Op::Eq, Some((2, "left right"))),
            "<" => (Op::Lt, Some((2, "left right"))),
            ">" => (Op::Gt, Some((2, "left right"))),
            "<=" => (Op::Le, Some((2, "left right"))),
            ">=" => (Op::Ge, Some((2, "left right"))),
            "not" => (Op::Not, Some((1, "boolean"))),
            "json" => (Op::Json, Some((1, "string"))),
            "call" => (Op::Call, Some((2, "\"tool_name\" argument_object"))),
            "try-call" => (Op::TryCall, Some((2, "\"tool_name\" argument_object"))),
            "defer" => (Op::Defer, Some((2, "\"tool_name\" argument_object"))),
            "resolve" => (Op::Resolve, Some((1, "value"))),
            "split" => (Op::Split, Some((2, "string separator"))),
            "join" => (Op::Join, Some((2, "strings separator"))),
            "contains" => (Op::Contains, Some((2, "haystack needle"))),
            "slice" if n == 2 => {
                // (slice v start) runs to the end; end is clamped.
                self.expr(&args[0])?;
                self.expr(&args[1])?;
                self.constant(Const::Num(9_007_199_254_740_991.0), at)?;
                return self.emit_stop(Op::Slice, at).map(drop);
            }
            "slice" => (Op::Slice, Some((3, "value start [end]"))),
            "str" => (Op::Str, Some((1, "value"))),
            "reverse" => (Op::Reverse, Some((1, "array"))),
            "flatten" => (Op::Flatten, Some((1, "array"))),
            "assoc" => (Op::Assoc(Release::None), Some((3, "object \"key\" value"))),
            "get-or" => (Op::GetOr, Some((3, "container key default"))),
            "round" => {
                arity(n == 1 || n == 2, "number [decimals]")?;
                (Op::Round(to_u32(n)), None)
            }
            "floor" => (Op::Floor, Some((1, "number"))),
            "ceil" => (Op::Ceil, Some((1, "number"))),
            "num" => {
                arity(n == 1 || n == 2, "value [default]")?;
                (Op::Num(to_u32(n)), None)
            }
            _ if self.lookup(name).is_some() => {
                return Err((
                    format!(
                        "{name} is a variable, not a function; define one with (defn {name} (params) body) before the final expression"
                    ),
                    at,
                ));
            }
            _ => return Err((format!("unknown form {name}"), at)),
        };
        let (op, shape) = builtin;
        if let Some((count, shape)) = shape {
            arity(n == count, shape)?;
        }
        for arg in args {
            self.expr(arg)?;
        }
        self.emit_stop(op, at).map(drop)
    }
}
