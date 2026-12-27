//! Run-local recipes stay inert until explicit demand.

use super::value::Value;
use super::vm::{self, Meter};
use super::{Budget, DeferredCall, Host, MAX_RECIPE_ARGUMENTS, MAX_RESOLVED_BYTES};
use ev_protocol::CODEMODE_MAX_RECIPES;

#[derive(Default)]
pub(super) struct Recipes {
    entries: Vec<Recipe>,
}

struct Recipe {
    call: DeferredCall,
    reply: Option<Value>,
}

impl Recipes {
    pub(super) fn defer(
        &mut self,
        name: &Value,
        arguments: &Value,
        host: &dyn Host,
        budget: &mut Budget,
    ) -> Result<Value, String> {
        let Value::Str(name) = name else {
            return Err("defer needs a tool name string".into());
        };
        if !host.can_defer(name) {
            return Err(format!(
                "defer supports only local builtin reads or selected independent ev_github reads, not {name:?}"
            ));
        }
        if !matches!(arguments, Value::Obj(_)) {
            return Err("defer needs an argument object".into());
        }
        arguments.concrete()?;
        if self.entries.len() >= CODEMODE_MAX_RECIPES as usize {
            return Err(super::calls_exceeded(CODEMODE_MAX_RECIPES, "recipes"));
        }
        let limit = budget.room().min(MAX_RECIPE_ARGUMENTS);
        let mut encoded = String::new();
        super::value::encode_within(arguments, &mut encoded, limit).map_err(|()| {
            if limit < MAX_RECIPE_ARGUMENTS {
                budget.overflow()
            } else {
                format!("recipe arguments exceed {MAX_RECIPE_ARGUMENTS} bytes")
            }
        })?;
        budget.bytes(encoded.len())?;
        self.register(name, encoded, false, budget)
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
            reply: None,
        });
        Ok(Value::Recipe(recipe))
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
        let mut demanded = vec![false; self.entries.len()];
        collect(value, &mut demanded, budget, meter)?;
        let requests: Vec<_> = self
            .entries
            .iter()
            .zip(demanded)
            .filter(|(entry, demanded)| *demanded && entry.reply.is_none())
            .map(|(entry, _)| entry.call.clone())
            .collect();
        // generated recipes spent their call budget when compiled call ops ran.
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
            let limit = budget.room().min(MAX_RESOLVED_BYTES);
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
                bytes += result.reply.retained_bytes(limit - bytes)?;
            }
            // validate the complete identity set before publishing any reply.
            for result in replies {
                let id = usize::try_from(result.recipe).expect("validated recipe identity");
                self.entries[id].reply = Some(vm::envelope(result.reply, budget)?);
            }
        }
        rebuild(value, &self.entries, budget, meter)
    }
}

fn collect(
    value: &Value,
    demanded: &mut [bool],
    budget: &mut Budget,
    meter: &mut Meter,
) -> Result<(), String> {
    if !value.unresolved() {
        return Ok(());
    }
    meter.charge(1)?;
    budget.values(1)?;
    match value {
        Value::Recipe(id) => {
            let id = usize::try_from(*id).map_err(|_| "invalid recipe identity")?;
            *demanded.get_mut(id).ok_or("invalid recipe identity")? = true;
        }
        Value::Arr(array) => {
            for item in &array.items {
                collect(item, demanded, budget, meter)?;
            }
        }
        Value::Obj(object) => {
            for (_, item) in &object.entries {
                collect(item, demanded, budget, meter)?;
            }
        }
        _ => unreachable!("unresolved value"),
    }
    Ok(())
}

fn rebuild(
    value: &Value,
    entries: &[Recipe],
    budget: &mut Budget,
    meter: &mut Meter,
) -> Result<Value, String> {
    if !value.unresolved() {
        return Ok(value.clone());
    }
    meter.charge(1)?;
    budget.values(1)?;
    Ok(match value {
        Value::Recipe(id) => {
            let id = usize::try_from(*id).map_err(|_| "invalid recipe identity")?;
            let reply = entries
                .get(id)
                .and_then(|entry| entry.reply.as_ref())
                .ok_or("missing resolved recipe reply")?;
            rebuild(reply, entries, budget, meter)?
        }
        Value::Arr(array) => Value::array(
            array
                .items
                .iter()
                .map(|item| rebuild(item, entries, budget, meter))
                .collect::<Result<_, _>>()?,
        )?,
        Value::Obj(object) => Value::object_sorted(
            object
                .entries
                .iter()
                .map(|(key, item)| Ok((key.clone(), rebuild(item, entries, budget, meter)?)))
                .collect::<Result<_, String>>()?,
        )?,
        _ => unreachable!("unresolved value"),
    })
}
