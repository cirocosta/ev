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
    TryCall,
    Defer,
    Resolve,
    Concat(u32),
    Split,
    Join,
    Trim,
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

enum Node {
    Const(Const),
    Name(String),
    List(Vec<Spanned>),
}
struct Spanned {
    node: Node,
    at: u32,
}

pub fn compile(source: &str, limits: &Limits) -> Result<Program, Error> {
    let lines = std::iter::once(0)
        .chain(source.match_indices('\n').map(|(i, _)| to_u32(i + 1)))
        .collect();
    let fail = |message: String, at: u32| Error::at(message, source, at);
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
        argc: 0,
    };
    if let Some((m, at)) = overfull(&root).filter(|_| reader.closed) {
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
                        // inside it, which reorders nothing. A bracket's own
                        // collection consumes it.
                        None | Some(b']' | b'}') => {
                            self.closed = true;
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
                while self.bytes.get(self.at).is_some_and(|&b| {
                    !matches!(
                        b,
                        b' ' | b'\n'
                            | b'\r'
                            | b'\t'
                            | b'('
                            | b')'
                            | b'"'
                            | b';'
                            | b','
                            | b':'
                            | b'['
                            | b']'
                            | b'{'
                            | b'}'
                    )
                }) {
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
        Ok(Spanned { node, at })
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
        }];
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
                    });
                    items.push(self.node(depth + 1)?);
                }
                Some(_) => items.push(self.node(depth + 1)?),
            }
        }
        Ok(Spanned {
            node: Node::List(items),
            at,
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
                Some(b'\\') => self.at += 2,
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
        | "ceil" | "flatten" | "trim" => 1,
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
    let Some(Spanned {
        node: Node::Name(head),
        ..
    }) = items.first()
    else {
        return None;
    };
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

/// A short name for a node: a variable, a literal, or `(head ...)`.
fn brief(node: &Spanned) -> String {
    match &node.node {
        Node::Name(name) => name.clone(),
        Node::Const(Const::Str(s)) => format!("{:?}", s.chars().take(20).collect::<String>()),
        Node::Const(Const::Num(n)) => n.to_string(),
        Node::Const(_) => "a literal".into(),
        Node::List(items) => match items.first() {
            Some(Spanned {
                node: Node::Name(head),
                ..
            }) => format!("({head} ...)"),
            _ => "(...)".into(),
        },
    }
}

struct Compiler {
    ops: Vec<Op>,
    at: Vec<u32>,
    consts: Vec<Const>,
    scope: Vec<(String, u32)>,
    slots: u32,
    max_ops: usize,
    /// Arguments of the form being compiled, for arity errors.
    argc: usize,
}

impl Compiler {
    fn emit(&mut self, op: Op, at: u32) -> Result<usize, Fail> {
        if self.ops.len() >= self.max_ops {
            return Err((format!("program exceeds {} instructions", self.max_ops), at));
        }
        self.ops.push(op);
        self.at.push(at);
        Ok(self.ops.len() - 1)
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
            Node::Const(c) => {
                let index = to_u32(self.consts.len());
                self.consts.push(c.clone());
                self.emit(Op::Const(index), e.at).map(drop)
            }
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

    fn arity(&self, name: &str, ok: bool, shape: &str, at: u32) -> Result<(), Fail> {
        if ok {
            Ok(())
        } else {
            let n = self.argc;
            Err((
                format!(
                    "({name} {shape}); got {n} argument{}",
                    if n == 1 { "" } else { "s" }
                ),
                at,
            ))
        }
    }

    #[expect(
        clippy::too_many_lines,
        reason = "one match maps every form to bytecode"
    )]
    fn form(&mut self, name: &str, args: &[Spanned], at: u32) -> Result<(), Fail> {
        let n = args.len();
        self.argc = n;
        let builtin = match name {
            "let" => {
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
                self.arity(
                    name,
                    n >= 3 && n % 2 == 1,
                    "name value [name value]... body",
                    at,
                )?;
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
                self.arity(name, n >= 1, "expression...", at)?;
                return self.sequence(args, at);
            }
            "if" => {
                self.arity(name, n == 3, "condition then else", at)?;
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
                self.arity(name, n == 2, "left right", at)?;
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
                let index = to_u32(self.consts.len());
                self.consts.push(Const::Bool(name == "or"));
                self.emit(Op::Const(index), at)?;
                self.patch(end);
                return Ok(());
            }
            "map" | "filter" | "sort-by" | "group-by" | "sum" => {
                self.arity(name, n == 3, "item array expression", at)?;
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
                self.arity(
                    name,
                    n == 5,
                    "accumulator initial item array expression",
                    at,
                )?;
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
                self.arity(name, n.is_multiple_of(2), "\"key\" value ...", at)?;
                (Op::Object(to_u32(n / 2)), None)
            }
            "get" => {
                self.arity(name, n >= 2, "container key...", at)?;
                (Op::Get(to_u32(n - 1)), None)
            }
            "concat" => {
                self.arity(name, n >= 1, "value...", at)?;
                (Op::Concat(to_u32(n)), None)
            }
            "+" | "*" if n == 1 => {
                // (+ x) is x, still checked as a number.
                self.expr(&args[0])?;
                let index = to_u32(self.consts.len());
                self.consts
                    .push(Const::Num(if name == "+" { 0.0 } else { 1.0 }));
                self.emit(Op::Const(index), at)?;
                return self
                    .emit(if name == "+" { Op::Add } else { Op::Mul }, at)
                    .map(drop);
            }
            "+" | "*" => {
                self.arity(name, n >= 2, "number number...", at)?;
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
                let index = to_u32(self.consts.len());
                self.consts.push(Const::Num(0.0));
                self.emit(Op::Const(index), at)?;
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
            "defer" => (Op::Defer, Some((2, "\"tool_name\" argument_object"))),
            "resolve" => (Op::Resolve, Some((1, "value"))),
            "split" => (Op::Split, Some((2, "string separator"))),
            "join" => (Op::Join, Some((2, "strings separator"))),
            "trim" => (Op::Trim, Some((1, "string"))),
            "contains" => (Op::Contains, Some((2, "haystack needle"))),
            "slice" if n == 2 => {
                // (slice v start) runs to the end; end is clamped.
                self.expr(&args[0])?;
                self.expr(&args[1])?;
                let index = to_u32(self.consts.len());
                self.consts.push(Const::Num(9_007_199_254_740_991.0));
                self.emit(Op::Const(index), at)?;
                return self.emit(Op::Slice, at).map(drop);
            }
            "slice" => (Op::Slice, Some((3, "value start [end]"))),
            "str" => (Op::Str, Some((1, "value"))),
            "reverse" => (Op::Reverse, Some((1, "array"))),
            "flatten" => (Op::Flatten, Some((1, "array"))),
            "assoc" => (Op::Assoc, Some((3, "object \"key\" value"))),
            "get-or" => (Op::GetOr, Some((3, "container key default"))),
            "round" => {
                self.arity(name, n == 1 || n == 2, "number [decimals]", at)?;
                (Op::Round(to_u32(n)), None)
            }
            "floor" => (Op::Floor, Some((1, "number"))),
            "ceil" => (Op::Ceil, Some((1, "number"))),
            "num" => {
                self.arity(name, n == 1 || n == 2, "value [default]", at)?;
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
        if let Some((arity, shape)) = shape {
            self.arity(name, n == arity, shape, at)?;
        }
        for arg in args {
            self.expr(arg)?;
        }
        self.emit(op, at).map(drop)
    }
}
