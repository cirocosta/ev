//! Run-local recipes stay inert until explicit demand.

use super::value::Value;
use super::{Budget, DeferredCall, Host, MAX_RECIPE_ARGUMENTS, MAX_RESOLVED_BYTES, vm};
use ev_protocol::{CODEMODE_MAX_RECIPES, CODEMODE_READ_TOOLS};
use std::sync::atomic::{AtomicBool, Ordering};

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
        budget: &mut Budget,
    ) -> Result<Value, String> {
        let Value::Str(name) = name else {
            return Err("defer needs a tool name string".into());
        };
        if !CODEMODE_READ_TOOLS.contains(&name.as_ref()) {
            return Err(format!(
                "defer supports only local builtin reads, not {name:?}"
            ));
        }
        if !matches!(arguments, Value::Obj(_)) {
            return Err("defer needs an argument object".into());
        }
        arguments.concrete()?;
        let recipe = u32::try_from(self.entries.len()).expect("bounded recipe count");
        if recipe >= CODEMODE_MAX_RECIPES {
            return Err(format!("program exceeds {CODEMODE_MAX_RECIPES} recipes"));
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
        budget.values(1)?;
        self.entries.push(Recipe {
            call: DeferredCall {
                recipe,
                name: name.to_string(),
                arguments: encoded,
            },
            reply: None,
        });
        Ok(Value::Recipe(recipe))
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "one synchronous demand uses the VM's existing budgets"
    )]
    pub(super) fn resolve(
        &mut self,
        value: &Value,
        host: &mut dyn Host,
        cancel: &AtomicBool,
        budget: &mut Budget,
        calls: &mut u32,
        call_limit: u32,
        work: &mut u64,
        step_limit: u64,
    ) -> Result<Value, String> {
        let mut demanded = vec![false; self.entries.len()];
        collect(value, &mut demanded, budget, work, step_limit, cancel)?;
        let requests: Vec<_> = self
            .entries
            .iter()
            .zip(demanded)
            .filter(|(entry, demanded)| *demanded && entry.reply.is_none())
            .map(|(entry, _)| DeferredCall {
                recipe: entry.call.recipe,
                name: entry.call.name.clone(),
                arguments: entry.call.arguments.clone(),
            })
            .collect();
        let count = u32::try_from(requests.len()).expect("bounded recipe count");
        if count > call_limit.saturating_sub(*calls) {
            return Err(format!("program exceeds {call_limit} tool calls"));
        }
        if !requests.is_empty() {
            if cancel.load(Ordering::Acquire) {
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
        rebuild(value, &self.entries, budget, work, step_limit, cancel)
    }
}

fn charge(
    budget: &mut Budget,
    work: &mut u64,
    step_limit: u64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    if cancel.load(Ordering::Acquire) {
        return Err("cancelled".into());
    }
    *work = work.saturating_add(1);
    if *work > step_limit {
        return Err(format!("program exceeds {step_limit} steps"));
    }
    budget.values(1)
}

fn collect(
    value: &Value,
    demanded: &mut [bool],
    budget: &mut Budget,
    work: &mut u64,
    step_limit: u64,
    cancel: &AtomicBool,
) -> Result<(), String> {
    charge(budget, work, step_limit, cancel)?;
    match value {
        Value::Recipe(id) => {
            let id = usize::try_from(*id).map_err(|_| "invalid recipe identity")?;
            *demanded.get_mut(id).ok_or("invalid recipe identity")? = true;
        }
        Value::Arr(array) => {
            for item in &array.items {
                collect(item, demanded, budget, work, step_limit, cancel)?;
            }
        }
        Value::Obj(object) => {
            for (_, item) in &object.entries {
                collect(item, demanded, budget, work, step_limit, cancel)?;
            }
        }
        _ => {}
    }
    Ok(())
}

fn rebuild(
    value: &Value,
    entries: &[Recipe],
    budget: &mut Budget,
    work: &mut u64,
    step_limit: u64,
    cancel: &AtomicBool,
) -> Result<Value, String> {
    charge(budget, work, step_limit, cancel)?;
    Ok(match value {
        Value::Recipe(id) => {
            let id = usize::try_from(*id).map_err(|_| "invalid recipe identity")?;
            let reply = entries
                .get(id)
                .and_then(|entry| entry.reply.as_ref())
                .ok_or("missing resolved recipe reply")?;
            rebuild(reply, entries, budget, work, step_limit, cancel)?
        }
        Value::Arr(array) => Value::array(
            array
                .items
                .iter()
                .map(|item| rebuild(item, entries, budget, work, step_limit, cancel))
                .collect::<Result<_, _>>()?,
        )?,
        Value::Obj(object) => Value::object_sorted(
            object
                .entries
                .iter()
                .map(|(key, item)| {
                    budget.bytes(key.len())?;
                    Ok((
                        key.clone(),
                        rebuild(item, entries, budget, work, step_limit, cancel)?,
                    ))
                })
                .collect::<Result<_, String>>()?,
        )?,
        Value::Str(text) | Value::Big(text) => {
            budget.bytes(text.len())?;
            value.clone()
        }
        _ => value.clone(),
    })
}
