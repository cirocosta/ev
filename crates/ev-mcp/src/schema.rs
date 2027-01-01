//! The form of an MCP tool's schema that model providers accept.
use crate::ToolDefinition;
use serde_json::{Map, Value, json};
use std::collections::BTreeSet;

/// Keywords that providers refuse at the top level of a tool's schema.
const REFUSED: [&str; 5] = ["oneOf", "anyOf", "allOf", "enum", "not"];
/// A longer rule is left out of the description; the server still checks it.
const MAX_RULE: usize = 4 << 10;
/// Keywords that give a schema a name, or refer to one by it.
const NAMES: [&str; 5] = [
    "$id",
    "$anchor",
    "$dynamicAnchor",
    "$dynamicRef",
    "$recursiveRef",
];

/// `tool` as a model is offered it. `OpenAI` and Anthropic refuse the whole
/// request, and so every later turn, over one tool whose schema doesn't say
/// `object` or that combines schemas at the top level, and `OpenAI` over one
/// without `properties`. MCP allows all three. The properties of each part
/// are offered together, and the description says how they combine.
pub(crate) fn offered(input: &ToolDefinition) -> ToolDefinition {
    let mut tool = input.clone();
    let mut wrapped = BTreeSet::new();
    let Some(mut root) = follow(&tool.parameters, &tool.parameters, &mut wrapped) else {
        return tool;
    };
    let mut rule = Map::new();
    for name in REFUSED {
        if let Some(part) = root.remove(name) {
            rule.insert(name.into(), part);
        }
    }
    for (name, parts) in &rule {
        if name == "not" || name == "enum" {
            continue;
        }
        // one branch is enough for `oneOf` and `anyOf`, so only what every
        // branch requires is required.
        let every = name == "allOf";
        let mut common: Option<Vec<Value>> = None;
        for part in parts.as_array().into_iter().flatten() {
            let Some(part) = follow(part, &tool.parameters, &mut BTreeSet::new()) else {
                continue;
            };
            offer(&mut root, &part, &mut wrapped);
            let required = required(&part);
            common = Some(match common {
                None => required,
                Some(mut common) if every => {
                    common.extend(required);
                    common
                }
                Some(mut common) => {
                    common.retain(|name| required.contains(name));
                    common
                }
            });
        }
        require(&mut root, common.unwrap_or_default());
    }
    root.insert("type".into(), json!("object"));
    if !root.get("properties").is_some_and(Value::is_object) {
        root.insert("properties".into(), json!({}));
    }
    let changed = !rule.is_empty() || input.parameters.get("$ref").is_some();
    let detached = changed && has_names(&input.parameters);
    if detached {
        detach(&mut root);
    }
    tool.parameters = Value::Object(root);
    let mut rule = Value::Object(rule);
    if detached || rule != json!({}) {
        let whole = detached.then(|| input.parameters.to_string());
        let description = whole
            .filter(|whole| whole.len() <= MAX_RULE)
            .unwrap_or_else(|| rule.to_string());
        if description.len() <= MAX_RULE && description != "{}" {
            tool.description
                .push_str("\n\nThe arguments must also match this JSON schema: ");
            tool.description.push_str(&description);
        }
    }
    if !detached && changed {
        // keep a removed branch reachable only if an offered schema refers
        // to it. moving the rule once also works for recursive definitions.
        let mut name = String::from("evRule");
        while tool.parameters["$defs"].get(&name).is_some() {
            name.push('_');
        }
        if redirect(&mut tool.parameters, &name, &wrapped) && rule != json!({}) {
            redirect(&mut rule, &name, &wrapped);
            if !tool.parameters["$defs"].is_object() {
                tool.parameters["$defs"] = json!({});
            }
            tool.parameters["$defs"][&name] = rule;
        }
    }
    tool
}
/// Whether a schema names its parts, or refers to them by more than a plain
/// pointer. What such a name means depends on where it stands, so a copy
/// elsewhere could mean something else, or nothing.
fn has_names(schema: &Value) -> bool {
    let named = |key: &str, text: &str| {
        NAMES.contains(&key)
            || key == "$ref" && (text != "#" && !text.starts_with("#/") || text.contains('%'))
    };
    // the document's own name is no trouble unless something uses it.
    schema.as_object().is_some_and(|fields| {
        fields.iter().any(|(key, value)| {
            key != "$id" && value.as_str().is_some_and(|text| named(key, text))
                || any_text(value, &named)
        })
    })
}
/// Whether `test` holds for a field with text, at any depth.
fn any_text(value: &Value, test: &impl Fn(&str, &str) -> bool) -> bool {
    match value {
        Value::Object(fields) => fields.iter().any(|(key, value)| {
            value.as_str().is_some_and(|text| test(key, text)) || any_text(value, test)
        }),
        Value::Array(items) => items.iter().any(|item| any_text(item, test)),
        _ => false,
    }
}
/// Leaves out every schema that refers to another or has a name. A property
/// keeps its own name and its description.
fn detach(root: &mut Map<String, Value>) {
    let linked = |value: &Value| any_text(value, &|key, _| key == "$ref" || NAMES.contains(&key));
    root.retain(|key, value| {
        let refers = matches!(key.as_str(), "$dynamicRef" | "$recursiveRef");
        key == "properties" || !refers && !linked(value)
    });
    let properties = root.get_mut("properties").and_then(Value::as_object_mut);
    for schema in properties.into_iter().flat_map(Map::values_mut) {
        if linked(schema) {
            *schema = match schema.get("description") {
                Some(Value::String(text)) => json!({"description":text}),
                _ => json!({}),
            };
        }
    }
}
/// Redirects local references into the removed top-level keywords, and those
/// into a property that is now the first of several choices. Says whether any
/// needs the removed keywords.
fn redirect(schema: &mut Value, name: &str, wrapped: &BTreeSet<String>) -> bool {
    let mut removed = false;
    match schema {
        Value::Object(fields) => {
            if let Some(Value::String(reference)) = fields.get_mut("$ref")
                && let Some(path) = reference.strip_prefix("#/")
            {
                let (first, rest) = path.split_once('/').unwrap_or((path, ""));
                let (key, _) = rest.split_once('/').unwrap_or((rest, ""));
                if REFUSED.contains(&first) {
                    *reference = format!("#/$defs/{name}/{path}");
                    removed = true;
                } else if first == "properties" && wrapped.contains(key) {
                    let inside = &rest[key.len()..];
                    *reference = format!("#/properties/{key}/anyOf/0{inside}");
                }
            }
            for (key, child) in fields {
                match (key.as_str(), child) {
                    // values, which only look like schemas.
                    ("const" | "default" | "enum" | "examples", _) => {}
                    // schemas by name, and a name may be that of a keyword.
                    (
                        "properties" | "patternProperties" | "$defs" | "definitions"
                        | "dependentSchemas" | "dependencies",
                        Value::Object(schemas),
                    ) => {
                        for schema in schemas.values_mut() {
                            removed |= redirect(schema, name, wrapped);
                        }
                    }
                    (_, child) => removed |= redirect(child, name, wrapped),
                }
            }
        }
        Value::Array(items) => {
            for item in items {
                removed |= redirect(item, name, wrapped);
            }
        }
        _ => {}
    }
    removed
}
/// The fields of a schema, with those of the definition it refers to.
fn follow(
    schema: &Value,
    document: &Value,
    wrapped: &mut BTreeSet<String>,
) -> Option<Map<String, Value>> {
    if schema == true {
        return Some(Map::new());
    }
    let mut fields = schema.as_object()?.clone();
    for _ in 0..8 {
        let Some(Value::String(reference)) = fields.remove("$ref") else {
            break;
        };
        let target = reference
            .strip_prefix('#')
            .and_then(|p| document.pointer(p));
        let Some(target) = target.and_then(Value::as_object) else {
            break;
        };
        offer(&mut fields, target, wrapped);
        require(&mut fields, required(target));
        for (name, value) in target {
            if !fields.contains_key(name) {
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    // the last target can point back into a cycle at the depth limit.
    fields.remove("$ref");
    Some(fields)
}
/// Adds the properties of `part`; one with two forms may take either. The
/// first form stays whole as choice zero, and `wrapped` gets the property's
/// name as a pointer has it.
fn offer(root: &mut Map<String, Value>, part: &Map<String, Value>, wrapped: &mut BTreeSet<String>) {
    let Some(added) = part.get("properties").and_then(Value::as_object) else {
        return;
    };
    let properties = root.entry("properties").or_insert_with(|| json!({}));
    let Some(properties) = properties.as_object_mut() else {
        return;
    };
    for (name, schema) in added {
        match properties.get_mut(name) {
            None => {
                properties.insert(name.clone(), schema.clone());
            }
            Some(known) if known == schema => {}
            Some(known) => {
                let key = name.replace('~', "~0").replace('/', "~1");
                let choices = known.as_object_mut().filter(|known| known.len() == 1);
                match choices.and_then(|known| known.get_mut("anyOf")) {
                    Some(Value::Array(choices)) if choices.contains(schema) => {}
                    // the property's own choices are not ours to extend.
                    Some(Value::Array(choices)) if wrapped.contains(&key) => {
                        choices.push(schema.clone());
                    }
                    _ => {
                        *known = json!({"anyOf":[known.take(), schema]});
                        wrapped.insert(key);
                    }
                }
            }
        }
    }
}
fn required(schema: &Map<String, Value>) -> Vec<Value> {
    let required = schema.get("required").and_then(Value::as_array);
    required.cloned().unwrap_or_default()
}
fn require(root: &mut Map<String, Value>, names: Vec<Value>) {
    if names.is_empty() {
        return;
    }
    let mut all = required(root);
    for name in names {
        if !all.contains(&name) {
            all.push(name);
        }
    }
    root.insert("required".into(), Value::Array(all));
}

#[cfg(test)]
mod tests {
    use super::*;
    fn offer_of(parameters: Value) -> ToolDefinition {
        offered(&ToolDefinition {
            name: "t".into(),
            description: "D".into(),
            parameters,
        })
    }
    #[test]
    fn an_accepted_schema_is_offered_as_it_is() {
        let schema = json!({"type":"object","$schema":"s","required":["a"],"additionalProperties":false,
            "properties":{"a":{"anyOf":[{"type":"string"},{"type":"null"}]},"b":{"$ref":"#/$defs/b"}},"$defs":{"b":{"enum":[1]}}});
        let offer = offer_of(schema.clone());
        assert_eq!(offer.parameters.to_string(), schema.to_string());
        assert_eq!(offer.description, "D");
    }
    #[test]
    fn a_tool_without_parameters_has_empty_properties() {
        let offer = offer_of(json!({"type":"object","additionalProperties":false}));
        assert_eq!(
            offer.parameters,
            json!({"type":"object","additionalProperties":false,"properties":{}})
        );
    }
    #[test]
    fn a_reference_is_followed_and_keeps_its_siblings() {
        let input = json!({"$ref":"#/$defs/a","$defs":{"a":{"$ref":"#/$defs/b"},"b":{"type":"object",
            "properties":{"text":{"type":"string"}},"required":["text"]}},"required":["more"]});
        let offer = offer_of(input.clone());
        assert_eq!(
            offer.parameters,
            json!({"type":"object","properties":{"text":{"type":"string"}},"required":["more","text"],"$defs":input["$defs"]})
        );
        // a loop ends, and a target that isn't here leaves any arguments.
        for reference in ["#", "#/$defs/none", "https://example.com/s"] {
            let offer = offer_of(json!({"$ref":reference})).parameters;
            assert_eq!(offer["type"], "object", "{offer}");
            assert!(offer["properties"].is_object(), "{offer}");
            assert!(offer.get("$ref").is_none(), "{offer}");
        }
    }
    #[test]
    fn alternatives_are_offered_together_and_described() {
        let branches = json!([
            {"properties":{"id":{"type":"string"},"kind":{"const":"a"}},"required":["id","kind"]},
            {"$ref":"#/$defs/b"},
        ]);
        let b = json!({"type":"object","properties":{"query":{"type":"string"},"kind":{"const":"b"}},"required":["query","kind"]});
        for name in ["oneOf", "anyOf"] {
            let offer = offer_of(json!({name:branches,"$defs":{"b":b}}));
            assert_eq!(
                offer.parameters,
                json!({"type":"object","$defs":{"b":b},"required":["kind"],"properties":{
                    "id":{"type":"string"},"query":{"type":"string"},"kind":{"anyOf":[{"const":"a"},{"const":"b"}]}}})
            );
            assert_eq!(
                offer.description,
                format!(
                    "D\n\nThe arguments must also match this JSON schema: {}",
                    json!({name:branches})
                )
            );
        }
    }
    /// What a local reference in an offered schema points to.
    fn target<'a>(schema: &'a Value, reference: &Value) -> Option<&'a Value> {
        schema.pointer(reference["$ref"].as_str()?.strip_prefix('#')?)
    }
    #[test]
    fn a_reference_into_a_property_survives_a_root_reference() {
        let schema = offer_of(json!({
            "type":"object", "$ref":"#/$defs/more",
            "$defs":{"more":{"properties":{"location":{"required":["id"]}}}},
            "properties":{
                "location":{"type":"object","properties":{
                    "id":{"type":"string"},
                    "parent":{"$ref":"#/properties/location"}
                }},
                "copy":{"$ref":"#/properties/location/properties/id"}
            }
        }))
        .parameters;
        let properties = &schema["properties"];
        assert_eq!(
            target(&schema, &properties["copy"]),
            Some(&json!({"type":"string"})),
            "{schema}"
        );
        let location = &properties["location"]["anyOf"][0];
        let parent = &location["properties"]["parent"];
        assert_eq!(target(&schema, parent), Some(location));
    }
    #[test]
    fn a_retained_rule_can_refer_to_a_property_with_its_own_choices() {
        let original = json!({"anyOf":[{"type":"string"},{"type":"number"}]});
        let schema = offer_of(json!({
            "type":"object",
            "properties":{"a/b~":original,"alias":{"$ref":"#/oneOf/0/properties/copy"}},
            "oneOf":[{"properties":{
                "a/b~":{"type":"boolean"},
                "copy":{"$ref":"#/properties/a~1b~0"}
            }}]
        }))
        .parameters;
        let copy = target(&schema, &schema["properties"]["alias"]).unwrap();
        assert_eq!(target(&schema, copy), Some(&original), "{schema}");
    }
    #[test]
    fn redirect_leaves_values_alone() {
        let literal = json!({"$ref":"#/properties/x"});
        let payload = json!({
            "const":literal, "default":literal, "examples":[literal], "enum":[literal]
        });
        let schema = offer_of(json!({
            "properties":{"x":{"type":"string"}, "payload":payload, "const":literal},
            "oneOf":[{"properties":{"x":{"type":"number"}}}]
        }))
        .parameters;
        assert_eq!(schema["properties"]["payload"], payload);
        assert_eq!(
            schema["properties"]["const"]["$ref"],
            "#/properties/x/anyOf/0"
        );
    }
    #[test]
    fn a_schema_that_names_its_parts_is_offered_without_references() {
        let x = json!({"type":"string","description":"the x"});
        for (part, reference) in [
            (
                json!({"$id":"https://example.org/x","type":"string"}),
                "https://example.org/x",
            ),
            (json!({"$id":"x","type":"string"}), "x"),
            (json!({"$anchor":"x","type":"string"}), "#x"),
            (json!({"type":"string"}), "tool#/properties/x"),
            (json!({"type":"string"}), "#/allOf/0/properties/%70art"),
        ] {
            for id in [json!("https://example.org/tool"), json!("tool")] {
                let input = json!({
                    "$id":id, "$defs":{"x":part},
                    "properties":{"x":x, "named":{"$ref":reference,"description":"a name"}},
                    "allOf":[{"properties":{"part":part,"n":{"type":"integer"}},"required":["n"]}],
                    "additionalProperties":{"$ref":reference}
                });
                let offer = offer_of(input.clone());
                let mut expected = json!({
                    "$id":id, "type":"object", "required":["n"],
                    "properties":{
                        "x":x, "named":{"description":"a name"}, "n":{"type":"integer"},
                        "part":{}
                    }
                });
                // a part without a name can stay.
                if part == json!({"type":"string"}) {
                    expected["$defs"] = json!({"x":part});
                    expected["properties"]["part"] = part.clone();
                }
                assert_eq!(offer.parameters, expected);
                assert!(offer.description.ends_with(&input.to_string()));
            }
        }
    }
    #[test]
    fn a_dependency_named_like_a_keyword_keeps_its_reference() {
        for name in ["default", "enum", "const", "examples", "properties"] {
            let schema = offer_of(json!({
                "oneOf":[{"properties":{"a":{"type":"string"}}}],
                "dependencies":{(name):{"$ref":"#/oneOf/0"}}
            }))
            .parameters;
            let branch = target(&schema, &schema["dependencies"][name]).unwrap();
            assert_eq!(branch["properties"]["a"]["type"], "string", "{name}");
        }
    }
    #[test]
    fn a_root_that_refers_by_name_loses_that_too() {
        for keyword in ["$dynamicRef", "$recursiveRef"] {
            let schema = offer_of(json!({
                (keyword):"#n", "$defs":{"n":{"$dynamicAnchor":"n"}},
                "allOf":[{"properties":{"a":{"type":"string"}}}]
            }))
            .parameters;
            assert_eq!(
                schema,
                json!({"type":"object","properties":{"a":{"type":"string"}}})
            );
        }
    }
    #[test]
    fn a_rule_is_described_when_the_whole_schema_is_too_long() {
        let rule = json!({"anyOf":[{"required":["a"]},{"required":["b"]}]});
        let mut input = rule.clone();
        input["properties"] =
            json!({"a":{"$ref":"#name"},"b":{"description":"x".repeat(MAX_RULE)}});
        let offer = offer_of(input);
        assert!(offer.description.ends_with(&rule.to_string()));
    }
    #[test]
    fn names_alone_do_not_change_an_accepted_schema() {
        let schema = json!({
            "$id":"https://example.org/tool", "type":"object",
            "properties":{"x":{"$ref":"#x"}}, "$defs":{"x":{"$anchor":"x","type":"string"}}
        });
        let offer = offer_of(schema.clone());
        assert_eq!(offer.parameters, schema);
        assert_eq!(offer.description, "D");
    }
    #[test]
    fn a_property_can_refer_to_a_removed_branch() {
        let offer = offer_of(json!({
            "type":"object", "$defs":{"evRule":{"type":"number"}},
            "allOf":[{"properties":{
                "a":{"type":"string"},
                "b":{"$ref":"#/allOf/0/properties/a"},
                "c":{"$ref":"#/$defs/evRule"}
            }}]
        }));
        let schema = offer.parameters;
        assert!(schema.get("allOf").is_none());
        for (name, kind) in [("b", "string"), ("c", "number")] {
            let reference = schema["properties"][name]["$ref"].as_str().unwrap();
            let target = schema.pointer(reference.strip_prefix('#').unwrap());
            assert_eq!(target, Some(&json!({"type":kind})), "{schema}");
        }
    }
    #[test]
    fn a_recursive_branch_remains_reachable_with_no_definitions_map() {
        for defs in [json!(null), json!([])] {
            let schema = offer_of(json!({
                "type":"object","$defs":defs,
                "oneOf":[{"properties":{"next":{"$ref":"#/oneOf/0"}}}]
            }))
            .parameters;
            let path = schema["properties"]["next"]["$ref"].as_str().unwrap();
            let target = schema.pointer(path.strip_prefix('#').unwrap()).unwrap();
            assert_eq!(target["properties"]["next"]["$ref"], path);
        }
    }
    #[test]
    fn an_unconstrained_alternative_requires_nothing() {
        let offer = offer_of(json!({"type":"object","anyOf":[
            true, {"properties":{"a":{"type":"string"}}, "required":["a"]}
        ]}));
        assert!(offer.parameters.get("required").is_none());
        assert_eq!(offer.parameters["properties"]["a"]["type"], "string");
    }
    #[test]
    fn every_part_of_all_of_is_required() {
        let offer = offer_of(
            json!({"type":"object","properties":{"a":{}},"required":["a"],"allOf":[
            {"properties":{"b":{}},"required":["b"]},{"properties":{"c":{}},"required":["c"]}]}),
        );
        assert_eq!(
            offer.parameters,
            json!({"type":"object","properties":{"a":{},"b":{},"c":{}},"required":["a","b","c"]})
        );
    }
    #[test]
    fn a_long_rule_is_left_to_the_server() {
        let long = "x".repeat(MAX_RULE);
        let offer = offer_of(json!({"type":"object","not":{"required":[long]}}));
        assert_eq!(offer.description, "D");
        assert_eq!(offer.parameters, json!({"type":"object","properties":{}}));
    }
}
