//! Reads one expression and compiles it to flat stack bytecode. Names
//! resolve to numeric slots here, so execution never looks up a name.

use super::json::{number_value, scan_number};
use super::value::Value;
use super::{Error, Limits, Program};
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
    TryCall,
    Defer,
    Resolve,
    Concat(u32),
    Split,
    Join,
    Contains,
    Slice,
    Str,
    Assoc,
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

#[derive(Clone)]
enum Node {
    Const(Const),
    Name(String),
    List(Vec<Spanned>),
}
#[derive(Clone)]
struct Spanned {
    node: Node,
    at: u32,
    /// Closed by the end of the source or a bracket, not its own closer.
    implied: bool,
}

pub fn compile(source: &str, limits: &Limits) -> Result<Program, Error> {
    let lines: Vec<u32> = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| to_u32(i + 1)))
        .collect();
    let fail = |message: String, at: u32| Error::at(message, &lines, at);
    if source.len() > limits.source {
        return Err(Error::new(format!(
            "source exceeds {} bytes",
            limits.source
        )));
    }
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
    let root = reader.node(0).map_err(|(m, at)| fail(m, at))?;
    reader.space();
    // surplus closers after the last form change nothing; models add them.
    while matches!(reader.bytes.get(reader.at), Some(b')' | b']' | b'}')) {
        reader.at += 1;
        reader.space();
    }
    if reader.at != source.len() {
        let message = if matches!(&root.node, Node::List(items) if matches!(items.first().map(|item| &item.node), Some(Node::Name(name)) if name == "let"))
        {
            "one expression per program; if the next expression is the let body, keep the body inside let: (let x 1 y 2 (+ x y)), not (let x 1 y 2) (+ x y). For separate expressions use (do ...)"
        } else {
            "one expression per program; wrap several in (do ...)"
        };
        return Err(fail(message.into(), to_u32(reader.at)));
    }
    let mut c = Compiler {
        ops: Vec::new(),
        at: Vec::new(),
        consts: Vec::new(),
        scope: Vec::new(),
        slots: 0,
        max_ops: limits.instructions,
        parallel_maps: !root.any_form(&mut |name| matches!(name, "defer" | "resolve")),
    };
    let misread = overfull(&root).filter(|_| reader.closed);
    if let Some((m, at)) = misread.or_else(|| ambiguous(&root)) {
        return Err(fail(m, at));
    }
    c.expr(&root).map_err(|(m, at)| fail(m, at))?;
    Ok(Program {
        ops: c.ops,
        at: c.at,
        consts: c.consts,
        slots: c.slots as usize,
        lines,
        limits: limits.clone(),
    })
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
        Ok(Spanned { node, at, implied })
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
                    || items.iter().any(|item| item.any_form(test))
            }
            _ => false,
        }
    }
}

// Parentheses cannot occur in a source name.
const PAIR: &str = "(map pair)";
const REPLY: &str = "(map reply)";
const DEFER_CALL: &str = "(map defer call)";

/// Finds the eager call while recording the body bindings visible to it.
fn eager_call<'a>(e: &'a mut Spanned, locals: &mut Vec<&'a Spanned>) -> Option<&'a mut Spanned> {
    let Node::List(items) = &e.node else {
        return None;
    };
    let head = form_name(items)?;
    if head == "call" {
        return Some(e);
    }
    let count = match head {
        "if" | "and" | "or" => 1,
        "map" | "filter" | "reduce" | "sort-by" | "group-by" | "sum" => 0,
        _ => items.len() - 1,
    };
    let is_let = head == "let";
    if is_let
        && (count < 3
            || count.is_multiple_of(2)
            || items[1..count]
                .iter()
                .step_by(2)
                .any(|item| !matches!(item.node, Node::Name(_))))
    {
        return None;
    }
    let Node::List(items) = &mut e.node else {
        unreachable!()
    };
    let saved = locals.len();
    if is_let {
        let (body, bindings) = items[1..].split_last_mut()?;
        for [name, value] in bindings.as_chunks_mut::<2>().0 {
            if let Some(call) = eager_call(value, locals) {
                return Some(call);
            }
            locals.push(name);
        }
        if let Some(call) = eager_call(body, locals) {
            return Some(call);
        }
    } else {
        for arg in items.iter_mut().skip(1).take(count) {
            if let Some(call) = eager_call(arg, locals) {
                return Some(call);
            }
        }
    }
    locals.truncate(saved);
    None
}

struct Compiler {
    ops: Vec<Op>,
    at: Vec<u32>,
    consts: Vec<Const>,
    scope: Vec<(String, u32)>,
    slots: u32,
    max_ops: usize,
    parallel_maps: bool,
}

impl Compiler {
    fn parallel_map(&self, [item, array, body]: &[Spanned; 3], at: u32) -> Option<Spanned> {
        let mut calls = 0;
        if body.any_form(&mut |head| match head {
            "call" => {
                calls += 1;
                calls > 1
            }
            "try-call" | "defer" | "resolve" => true,
            _ => false,
        }) || calls != 1
        {
            return None;
        }
        let mut body = body.clone();
        let mut locals = Vec::new();
        let call = eager_call(&mut body, &mut locals)?;
        let Node::List(parts) = &call.node else {
            return None;
        };
        let [_, tool, args] = parts.as_slice() else {
            return None;
        };
        let Node::Const(Const::Str(tool_name)) = &tool.node else {
            return None;
        };
        if !tool_name
            .strip_prefix("mcp__ev_github__")
            .is_some_and(ev_protocol::independent_github_read)
        {
            return None;
        }

        // Compile just the arguments in their original scope. Loads of a
        // body-local slot mean hoisting would change a binding or lose it.
        let mut probe = Self {
            ops: Vec::new(),
            at: Vec::new(),
            consts: Vec::new(),
            scope: self.scope.clone(),
            slots: self.slots,
            max_ops: self.max_ops,
            parallel_maps: false,
        };
        let first_local = probe.bind(item).ok()? + 1;
        for local in locals {
            probe.bind(local).ok()?;
        }
        let after_locals = to_u32(probe.scope.len());
        probe.expr(args).ok()?;
        if probe
            .ops
            .iter()
            .any(|op| matches!(op, Op::Load(slot) if (first_local..after_locals).contains(slot)))
        {
            return None;
        }

        let span = |node, at| Spanned {
            node,
            at,
            implied: false,
        };
        let name = |text: &str, at| span(Node::Name(text.into()), at);
        let form = |head, mut tail: Vec<Spanned>, at| {
            tail.insert(0, name(head, at));
            span(Node::List(tail), at)
        };
        let call_at = call.at;
        let recipe = form(DEFER_CALL, vec![tool.clone(), args.clone()], call_at);
        *call = name(REPLY, call_at);
        let pair = form("list", vec![item.clone(), recipe], at);
        let pairs = form("map", vec![item.clone(), array.clone(), pair], at);
        let resolved = form("resolve", vec![pairs], call_at);
        let get = |i, at| {
            let index = span(Node::Const(Const::Num(i)), at);
            form("get", vec![name(PAIR, at), index], at)
        };
        let restored = vec![
            item.clone(),
            get(0.0, at),
            name(REPLY, call_at),
            get(1.0, call_at),
            body,
        ];
        let finish = form("let", restored, at);
        Some(form("map", vec![name(PAIR, at), resolved, finish], at))
    }

    fn emit(&mut self, op: Op, at: u32) -> Result<usize, Fail> {
        if self.ops.len() >= self.max_ops {
            return Err((format!("program exceeds {} instructions", self.max_ops), at));
        }
        self.ops.push(op);
        self.at.push(at);
        Ok(self.ops.len() - 1)
    }
    fn constant(&mut self, value: Const, at: u32) -> Result<(), Fail> {
        let index = to_u32(self.consts.len());
        self.consts.push(value);
        self.emit(Op::Const(index), at).map(drop)
    }
    /// Closes an iteration; straight-line code is bounded by its length.
    fn back(&mut self, top: u32, at: u32) -> Result<(), Fail> {
        let cost = self.here() - top + 1;
        self.emit(Op::Loop(top, cost), at).map(drop)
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
        let slot = to_u32(self.scope.len());
        self.scope.push((text.clone(), slot));
        self.slots = self.slots.max(slot + 1);
        Ok(slot)
    }
    fn unbind(&mut self, slot: u32, at: u32) -> Result<(), Fail> {
        self.scope.pop();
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
        match &e.node {
            Node::Const(c) => self.constant(c.clone(), e.at),
            Node::Name(name) => {
                let Some(&(_, slot)) = self.scope.iter().rev().find(|(n, _)| n == name) else {
                    return Err((format!("unknown variable {name}"), e.at));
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
        let builtin = match name {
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
                    self.emit(Op::Store(slot), at)?;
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
                let otherwise = self.emit(Op::BranchFalse(0), at)?;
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
                let short = self.emit(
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
                arity(n == 3, "item array expression")?;
                if name == "map"
                    && self.parallel_maps
                    && let Ok(map) = args.try_into()
                    && let Some(rewritten) = self.parallel_map(map, at)
                {
                    return self.expr(&rewritten);
                }
                if matches!(name, "sort-by" | "group-by")
                    && let (Node::Name(array), Node::Name(item)) = (&args[0].node, &args[1].node)
                    && self.scope.iter().any(|(n, _)| n == array)
                    && !self.scope.iter().any(|(n, _)| n == item)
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
                self.emit(Op::Start(kind), at)?;
                let item = self.bind(&args[0])?;
                let top = self.here();
                let next = self.emit(Op::Next(item, 0), at)?;
                self.expr(&args[2])?;
                self.emit(Op::Collect, at)?;
                self.back(top, at)?;
                self.patch(next);
                self.emit(Op::End, at)?;
                return self.unbind(item, at);
            }
            "reduce" => {
                arity(n == 5, "accumulator initial item array expression")?;
                self.expr(&args[1])?;
                // the array cannot see the accumulator, bound only for the body.
                self.expr(&args[3])?;
                let acc = self.bind(&args[0])?;
                // Start pops the array; the initial value below it seeds the accumulator.
                self.emit(Op::Start(Iter::Reduce), at)?;
                self.emit(Op::Store(acc), at)?;
                let item = self.bind(&args[2])?;
                let top = self.here();
                let next = self.emit(Op::Next(item, 0), at)?;
                self.expr(&args[4])?;
                self.emit(Op::Store(acc), at)?;
                self.back(top, at)?;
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
                return self.emit(Op::Sub, at).map(drop);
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
            DEFER_CALL => (Op::DeferCall, None),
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
                return self.emit(Op::Slice, at).map(drop);
            }
            "slice" => (Op::Slice, Some((3, "value start [end]"))),
            "str" => (Op::Str, Some((1, "value"))),
            "reverse" => (Op::Reverse, Some((1, "array"))),
            "flatten" => (Op::Flatten, Some((1, "array"))),
            "assoc" => (Op::Assoc, Some((3, "object \"key\" value"))),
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
            _ if self.scope.iter().any(|(n, _)| n == name) => {
                return Err((
                    format!("{name} is a variable; there are no user-defined functions"),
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
        self.emit(op, at).map(drop)
    }
}
