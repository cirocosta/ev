//! Run-local recipes stay inert until explicit demand.

use super::value::{Reference, Value};
use super::vm::{self, Meter};
use super::{
    Budget, DeferredCall, GraphDriver, GraphNode, Host, Limits, MAX_RECIPE_ARGUMENTS,
    MAX_RESOLVED_BYTES, ResolvedReply,
};
use std::collections::VecDeque;
use std::rc::Rc;

#[derive(Default)]
pub(super) struct Recipes {
    entries: Vec<Recipe>,
}

struct Recipe {
    call: DeferredCall,
    template: Option<Value>,
    dependencies: Vec<u32>,
    reply: Option<Value>,
}

impl Recipes {
    pub(super) fn defer(
        &mut self,
        name: &Value,
        arguments: &Value,
        host: &mut dyn Host,
        budget: &mut Budget,
        limits: &Limits,
    ) -> Result<Value, String> {
        let Value::Str(name) = name else {
            return Err("defer needs a tool name string".into());
        };
        if !host.can_defer(name, false)? {
            return Err(format!(
                "defer supports only local builtin reads or selected independent ev_github reads, not {name:?}"
            ));
        }
        if !matches!(arguments, Value::Obj(_)) {
            return Err("defer needs an argument object".into());
        }
        if self.entries.len() >= limits.recipes as usize {
            return Err(super::calls_exceeded(limits.recipes, "recipes"));
        }
        let encoded = encode_arguments(arguments, budget, arguments.unresolved())?;
        if !arguments.unresolved() {
            return self.register(name, encoded, false, budget);
        }
        let mut dependencies = vec![false; self.entries.len()];
        visit_refs(arguments, &mut |reference| {
            let (id, path) = reference.parts();
            if path.is_empty() {
                return Err(
                    "defer arguments cannot contain a whole unresolved recipe; use a data projection".into(),
                );
            }
            *dependencies
                .get_mut(id as usize)
                .ok_or("invalid recipe identity")? = true;
            Ok(())
        })?;
        let recipe = self.register(name, String::new(), false, budget)?;
        let entry = self.entries.last_mut().expect("registered recipe");
        entry.template = Some(arguments.clone());
        entry.dependencies = identities(&dependencies).collect();
        Ok(recipe)
    }

    pub(super) fn register(
        &mut self,
        name: &str,
        arguments: String,
        from_call: bool,
        budget: &mut Budget,
    ) -> Result<Value, String> {
        let recipe = u32::try_from(self.entries.len()).expect("bounded recipe count");
        budget.values(1)?;
        self.entries.push(Recipe {
            call: DeferredCall {
                recipe,
                name: name.to_string(),
                arguments,
                from_call,
            },
            template: None,
            dependencies: Vec::new(),
            reply: None,
        });
        Ok(Value::Recipe(Reference::Envelope(recipe)))
    }

    pub(super) fn resolve(
        &mut self,
        value: &Value,
        host: &mut dyn Host,
        budget: &mut Budget,
        calls: &mut u32,
        call_limit: u32,
        meter: &mut Meter,
    ) -> Result<Value, String> {
        let (mut output, mut demanded) = Output::prepare(value, &self.entries, budget, meter)?;
        // Edges only point to earlier identities, so one reverse pass closes
        // the demand without recursion, visiting each uncached recipe once.
        for id in (0..self.entries.len()).rev() {
            if demanded[id] && self.entries[id].reply.is_none() {
                for &dependency in &self.entries[id].dependencies {
                    demanded[dependency as usize] = true;
                }
            }
        }
        if identities(&demanded).any(|id| {
            let entry = &self.entries[id as usize];
            entry.reply.is_none()
                && (entry.template.is_some() || !output.selections[id as usize].is_empty())
        }) {
            let nodes = identities(&demanded)
                .filter_map(|recipe| {
                    let entry = &self.entries[recipe as usize];
                    entry.reply.is_none().then(|| GraphNode {
                        recipe,
                        name: entry.call.name.clone(),
                        dependencies: entry
                            .dependencies
                            .iter()
                            .copied()
                            .filter(|&id| self.entries[id as usize].reply.is_none())
                            .collect(),
                    })
                })
                .collect::<Vec<_>>();
            let count = u32::try_from(nodes.len()).expect("bounded recipe count");
            if count > call_limit.saturating_sub(*calls) {
                return Err(super::calls_exceeded(call_limit, "tool calls"));
            }
            if meter.cancelled() {
                return Err("cancelled".into());
            }
            *calls += count;
            return self.run_graph(&nodes, output, host, budget, meter);
        }
        let requests: Vec<_> = self
            .entries
            .iter()
            .zip(demanded)
            .filter(|(entry, demanded)| *demanded && entry.reply.is_none())
            .map(|(entry, _)| entry.call.clone())
            .collect();
        let count = u32::try_from(requests.iter().filter(|call| !call.from_call).count())
            .expect("bounded recipe count");
        if count > call_limit.saturating_sub(*calls) {
            return Err(super::calls_exceeded(call_limit, "tool calls"));
        }
        if !requests.is_empty() {
            if meter.cancelled() {
                return Err("cancelled".into());
            }
            *calls += count;
            let explicit = requests.iter().any(|call| !call.from_call);
            let limit = if explicit {
                budget.room().min(MAX_RESOLVED_BYTES)
            } else {
                budget.room()
            };
            let replies = host.resolve(&requests, limit)?;
            if replies.len() != requests.len() {
                return Err("resolver returned a different number of recipe replies".into());
            }
            let mut received = vec![false; self.entries.len()];
            let mut bytes = 0;
            for result in &replies {
                let id =
                    usize::try_from(result.recipe).map_err(|_| "invalid recipe reply identity")?;
                if !requests
                    .iter()
                    .any(|request| request.recipe == result.recipe)
                {
                    return Err("resolver returned an unexpected recipe identity".into());
                }
                if received[id] {
                    return Err("resolver returned a duplicate recipe identity".into());
                }
                received[id] = true;
                if explicit {
                    bytes += result.reply.retained_bytes(limit - bytes)?;
                }
            }
            // validate the complete identity set before publishing any reply.
            for result in replies {
                let id = usize::try_from(result.recipe).expect("validated recipe identity");
                self.entries[id].reply = Some(vm::envelope(result.reply, budget)?);
            }
        }
        output.rebuild(&self.entries, budget, meter)
    }

    fn run_graph(
        &mut self,
        nodes: &[GraphNode],
        requested: Output<'_>,
        host: &mut dyn Host,
        budget: &mut Budget,
        meter: &mut Meter,
    ) -> Result<Value, String> {
        let limit = budget.room().min(MAX_RESOLVED_BYTES);
        let arguments = Arguments::prepare(&self.entries, nodes)?;
        let mut driver = Driver {
            entries: &mut self.entries,
            nodes,
            issued: vec![false; nodes.len()],
            budget,
            meter,
            room: limit,
            requested,
            arguments,
            output: None,
        };
        for (id, entry) in driver.entries.iter().enumerate() {
            if let Some(reply) = &entry.reply {
                driver
                    .arguments
                    .select(id, reply, driver.entries, driver.meter)?;
            }
        }
        host.resolve_graph(nodes, limit, &mut driver)?;
        driver
            .output
            .ok_or_else(|| "resolver did not finish the demanded recipe graph".into())
    }
}

fn encode_arguments(
    arguments: &Value,
    budget: &mut Budget,
    template: bool,
) -> Result<String, String> {
    let limit = budget.room().min(MAX_RECIPE_ARGUMENTS);
    let mut encoded = String::new();
    let encode = if template {
        super::value::encode_template
    } else {
        super::value::encode_within
    };
    encode(arguments, &mut encoded, limit).map_err(|()| {
        if limit < MAX_RECIPE_ARGUMENTS {
            budget.overflow()
        } else {
            format!("recipe arguments exceed {MAX_RECIPE_ARGUMENTS} bytes")
        }
    })?;
    budget.bytes(encoded.len())?;
    Ok(encoded)
}

fn identities(set: &[bool]) -> impl Iterator<Item = u32> + '_ {
    set.iter()
        .enumerate()
        .filter(|(_, present)| **present)
        .map(|(id, _)| u32::try_from(id).expect("bounded recipe identity"))
}

// Called only after bounding the expanded template size (including shared
// collections), so this walk cannot grow with unbounded sharing.
fn visit_refs(
    value: &Value,
    visit: &mut impl FnMut(&Reference) -> Result<(), String>,
) -> Result<(), String> {
    if value.unresolved() {
        match value {
            Value::Recipe(reference) => visit(reference)?,
            Value::Arr(array) => {
                for item in &array.items {
                    visit_refs(item, visit)?;
                }
            }
            Value::Obj(object) => {
                for (_, item) in &object.entries {
                    visit_refs(item, visit)?;
                }
            }
            _ => unreachable!("unresolved value"),
        }
    }
    Ok(())
}

pub(super) fn project(
    id: u32,
    path: &[Value],
    keys: &[Value],
    budget: &mut Budget,
    meter: &mut Meter,
) -> Result<Value, String> {
    if path.is_empty() && !matches!(keys.first(), Some(Value::Str(key)) if &**key == "data") {
        return Err("unresolved recipe projections must start at \"data\"; use resolve to inspect the reply".into());
    }
    let len = path.len() + keys.len();
    if len > super::value::MAX_DEPTH as usize {
        return Err(format!(
            "recipe projection exceeds {} path segments",
            super::value::MAX_DEPTH
        ));
    }
    let mut bytes = 0;
    for key in path.iter().chain(keys) {
        bytes += match key {
            Value::Str(key) => key.len() + 1,
            Value::Num(index) if *index >= 0.0 && index.fract() == 0.0 => 8,
            _ => {
                return Err(
                    "recipe projection needs string keys or nonnegative whole-number indices"
                        .into(),
                );
            }
        };
        if bytes > MAX_RECIPE_ARGUMENTS {
            return Err(format!(
                "recipe projection exceeds {MAX_RECIPE_ARGUMENTS} path bytes"
            ));
        }
    }
    meter.charge(len as u64)?;
    budget.values(len + 1)?;
    budget.bytes(bytes)?;
    Ok(Value::Recipe(Reference::Projection(Rc::new((
        id,
        path.iter().chain(keys).cloned().collect(),
    )))))
}

struct ArgumentProjection {
    reference: Reference,
    consumer: u32,
    slot: usize,
}

struct Arguments {
    by_source: Vec<Vec<ArgumentProjection>>,
    selected: Vec<Vec<Option<Value>>>,
}

impl Arguments {
    fn prepare(entries: &[Recipe], nodes: &[GraphNode]) -> Result<Self, String> {
        let mut arguments = Self {
            by_source: (0..entries.len()).map(|_| Vec::new()).collect(),
            selected: vec![Vec::new(); entries.len()],
        };
        for node in nodes {
            let consumer = node.recipe;
            if let Some(template) = &entries[consumer as usize].template {
                let selected = &mut arguments.selected[consumer as usize];
                visit_refs(template, &mut |reference| {
                    let (id, _) = reference.parts();
                    arguments.by_source[id as usize].push(ArgumentProjection {
                        reference: reference.clone(),
                        consumer,
                        slot: selected.len(),
                    });
                    selected.push(None);
                    Ok(())
                })?;
            }
        }
        Ok(arguments)
    }

    fn select(
        &mut self,
        source: usize,
        reply: &Value,
        entries: &[Recipe],
        meter: &mut Meter,
    ) -> Result<(), String> {
        for ArgumentProjection {
            reference,
            consumer,
            slot,
        } in &self.by_source[source]
        {
            self.selected[*consumer as usize][*slot] =
                Some(select(reply, reference.parts().1, meter).map_err(|error| {
                    let name = &entries[*consumer as usize].call.name;
                    format!("{name} recipe {consumer} arguments: {error}")
                })?);
        }
        Ok(())
    }
}

struct Driver<'a, 'cancel> {
    entries: &'a mut [Recipe],
    nodes: &'a [GraphNode],
    issued: Vec<bool>,
    budget: &'a mut Budget,
    meter: &'a mut Meter<'cancel>,
    room: usize,
    requested: Output<'a>,
    arguments: Arguments,
    output: Option<Value>,
}

impl GraphDriver for Driver<'_, '_> {
    fn materialize(&mut self, recipe: u32) -> Result<DeferredCall, String> {
        let i = self
            .nodes
            .binary_search_by_key(&recipe, |node| node.recipe)
            .map_err(|_| "resolver requested an unexpected graph recipe")?;
        if self.issued[i] {
            return Err("resolver requested the same graph recipe twice".into());
        }
        let entry = &self.entries[recipe as usize];
        let mut call = entry.call.clone();
        if let Some(template) = &entry.template {
            // both walks visit the template in the same order. source
            // acceptance already checked and charged each projection path.
            let mut selected = self.arguments.selected[recipe as usize].iter_mut();
            let arguments = rebuild(template, self.budget, self.meter, &mut |_, _| {
                selected
                    .next()
                    .and_then(Option::take)
                    .ok_or_else(|| "missing resolved argument projection".into())
            })
            .map_err(|error| format!("{} recipe {recipe} arguments: {error}", call.name))?;
            call.arguments = encode_arguments(&arguments, self.budget, false)?;
        }
        self.issued[i] = true;
        Ok(call)
    }

    fn accept(&mut self, result: ResolvedReply) -> Result<bool, String> {
        let i = self
            .nodes
            .binary_search_by_key(&result.recipe, |node| node.recipe)
            .map_err(|_| "resolver returned an unexpected graph recipe")?;
        let id = result.recipe as usize;
        if !self.issued[i] || self.entries[id].reply.is_some() {
            return Err("resolver returned an unrequested or duplicate graph reply".into());
        }
        self.room -= result.reply.retained_bytes(self.room)?;
        let reply = vm::envelope(result.reply, self.budget)?;
        self.requested.select(result.recipe, &reply, self.meter)?;
        self.arguments
            .select(id, &reply, self.entries, self.meter)?;
        self.entries[id].reply = Some(reply);
        Ok(self.requested.exposes_file_content(id))
    }

    fn finish(&mut self) -> Result<(), String> {
        if self
            .nodes
            .iter()
            .any(|node| self.entries[node.recipe as usize].reply.is_none())
        {
            return Err("resolver did not complete the demanded recipe graph".into());
        }
        self.output = Some(
            self.requested
                .rebuild(self.entries, self.budget, self.meter)?,
        );
        Ok(())
    }
}

struct Selection<'a> {
    path: &'a [Value],
    selected: Option<Value>,
}

struct Output<'a> {
    value: &'a Value,
    selections: Vec<VecDeque<Selection<'a>>>,
    envelopes: Vec<bool>,
}

impl<'a> Output<'a> {
    fn prepare(
        value: &'a Value,
        entries: &[Recipe],
        budget: &mut Budget,
        meter: &mut Meter,
    ) -> Result<(Self, Vec<bool>), String> {
        let mut demanded = vec![false; entries.len()];
        let mut output = Self {
            value,
            selections: (0..entries.len()).map(|_| VecDeque::new()).collect(),
            envelopes: vec![false; entries.len()],
        };
        collect(value, &mut demanded, &mut output, budget, meter)?;
        for id in identities(&demanded) {
            if let Some(reply) = &entries[id as usize].reply {
                output.select(id, reply, meter)?;
            }
        }
        Ok((output, demanded))
    }

    fn exposes_file_content(&self, id: usize) -> bool {
        // plain read_file's exact window lives in data.content, not the
        // possibly capped presentation text. CSV replies never carry Seen.
        self.envelopes[id]
            || self.selections[id]
                .iter()
                .any(|selection| match selection.path {
                    [Value::Str(data)] => &**data == "data",
                    [Value::Str(data), Value::Str(content)] => {
                        &**data == "data" && &**content == "content"
                    }
                    _ => false,
                })
    }

    fn select(&mut self, id: u32, reply: &Value, meter: &mut Meter) -> Result<(), String> {
        for selection in &mut self.selections[id as usize] {
            selection.selected = Some(select(reply, selection.path, meter)?);
        }
        Ok(())
    }

    fn rebuild(
        &mut self,
        entries: &[Recipe],
        budget: &mut Budget,
        meter: &mut Meter,
    ) -> Result<Value, String> {
        // the final walk visits each recipe's projections in the same order as
        // collect, even if replies arrived out of order. Don't charge paths twice.
        rebuild(self.value, budget, meter, &mut |reference, _| {
            let (id, path) = reference.parts();
            if path.is_empty() {
                return Ok(reply(entries, id)?.clone());
            }
            self.selections[id as usize]
                .pop_front()
                .and_then(|selection| selection.selected)
                .ok_or_else(|| "missing resolved recipe projection".into())
        })
    }
}

fn collect<'a>(
    value: &'a Value,
    demanded: &mut [bool],
    output: &mut Output<'a>,
    budget: &mut Budget,
    meter: &mut Meter,
) -> Result<(), String> {
    meter.charge(1)?;
    budget.values(1)?;
    if !value.unresolved() {
        return Ok(());
    }
    match value {
        Value::Recipe(reference) => {
            let (id, path) = reference.parts();
            let id = usize::try_from(id).map_err(|_| "invalid recipe identity")?;
            *demanded.get_mut(id).ok_or("invalid recipe identity")? = true;
            if path.is_empty() {
                output.envelopes[id] = true;
            } else {
                output.selections[id].push_back(Selection {
                    path,
                    selected: None,
                });
            }
        }
        Value::Arr(array) => {
            for item in &array.items {
                collect(item, demanded, output, budget, meter)?;
            }
        }
        Value::Obj(object) => {
            for (_, item) in &object.entries {
                collect(item, demanded, output, budget, meter)?;
            }
        }
        _ => unreachable!("unresolved value"),
    }
    Ok(())
}

fn reply(entries: &[Recipe], id: u32) -> Result<&Value, String> {
    entries
        .get(id as usize)
        .and_then(|entry| entry.reply.as_ref())
        .ok_or_else(|| "missing resolved recipe reply".into())
}

fn select(mut reply: &Value, path: &[Value], meter: &mut Meter) -> Result<Value, String> {
    for (segment, key) in path.iter().enumerate() {
        reply = vm::get(reply, key, segment + 1, meter)?;
    }
    Ok(reply.clone())
}

fn rebuild(
    value: &Value,
    budget: &mut Budget,
    meter: &mut Meter,
    lookup: &mut impl FnMut(&Reference, &mut Meter) -> Result<Value, String>,
) -> Result<Value, String> {
    meter.charge(1)?;
    budget.values(1)?;
    if !value.unresolved() {
        return Ok(value.clone());
    }
    Ok(match value {
        Value::Recipe(reference) => {
            let selected = lookup(reference, meter)?;
            // a resolved reply value costs one visit in addition to the reference.
            meter.charge(1)?;
            budget.values(1)?;
            selected
        }
        Value::Arr(array) => Value::array(
            array
                .items
                .iter()
                .map(|item| rebuild(item, budget, meter, lookup))
                .collect::<Result<_, _>>()?,
        )?,
        Value::Obj(object) => Value::object_sorted(
            object
                .entries
                .iter()
                .map(|(key, item)| Ok((key.clone(), rebuild(item, budget, meter, lookup)?)))
                .collect::<Result<_, String>>()?,
        )?,
        _ => unreachable!("unresolved value"),
    })
}
