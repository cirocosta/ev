//! The form of an MCP tool's schema that model providers accept.
use crate::ToolDefinition;
use percent_encoding::{AsciiSet, NON_ALPHANUMERIC, percent_decode_str, utf8_percent_encode};
use serde_json::{Map, Value, json};
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use url::Url;

/// Keywords that providers refuse at the top level of a tool's schema.
const REFUSED: [&str; 5] = ["oneOf", "anyOf", "allOf", "enum", "not"];
/// A longer rule is left out of the description; the server still checks it.
const MAX_RULE: usize = 4 << 10;
/// Keep pointer separators, unreserved characters and `$defs` readable.
const ESCAPE: &AsciiSet = &NON_ALPHANUMERIC
    .remove(b'/')
    .remove(b'~')
    .remove(b'$')
    .remove(b'-')
    .remove(b'_')
    .remove(b'.');

#[derive(Default)]
struct Sources {
    inherited: BTreeMap<String, String>,
    keep_rule: bool,
}

/// `tool` as a model is offered it. `OpenAI` and Anthropic refuse the whole
/// request, and so every later turn, over one tool whose schema doesn't say
/// `object` or that combines schemas at the top level, and `OpenAI` over one
/// without `properties`. MCP allows all three. The properties of each part
/// are offered together, and the description says how they combine.
pub(crate) fn offered(input: &ToolDefinition) -> ToolDefinition {
    let mut tool = input.clone();
    let mut sources = Sources::default();
    let Some((mut root, mut wrapped)) = follow(&tool.parameters, "", &mut sources) else {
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
        let Some(branches) = parts.as_array() else {
            continue;
        };
        let source = sources.inherited.get(name).map_or("", String::as_str);
        let path = format!("{source}/{name}");
        // one branch is enough for `oneOf` and `anyOf`, so only what every
        // branch requires is required.
        let every = name == "allOf";
        let mut common: Option<Vec<Value>> = None;
        for index in 0..branches.len() {
            let path = format!("{path}/{index}");
            let Some((part, _)) = follow(&tool.parameters, &path, &mut sources) else {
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
    tool.parameters = Value::Object(root);
    if !rule.is_empty()
        && let Ok(description) = serde_json::to_string(&rule)
        && description.len() <= MAX_RULE
    {
        tool.description
            .push_str("\n\nThe arguments must also match this JSON schema: ");
        tool.description.push_str(&description);
    }
    if !rule.is_empty() || !wrapped.is_empty() {
        // keep referenced branches and named resources reachable. inherited
        // branches still have their original locations in the document.
        let mut name = String::from("evRule");
        while tool.parameters["$defs"].get(&name).is_some() {
            name.push('_');
        }
        let referenced = redirect(&mut tool.parameters, &name, &wrapped, &input.parameters);
        rule.retain(|key, _| !sources.inherited.contains_key(key));
        if !rule.is_empty() && (referenced || sources.keep_rule) {
            let mut rule = Value::Object(rule);
            redirect(&mut rule, &name, &wrapped, &input.parameters);
            if !tool.parameters["$defs"].is_object() {
                tool.parameters["$defs"] = json!({});
            }
            tool.parameters["$defs"][&name] = rule;
        }
    }
    tool
}
fn base_uri(schema: &Value) -> Option<Url> {
    let mut url = Url::parse(schema["$id"].as_str()?).ok()?;
    url.set_fragment(None);
    Some(url)
}
/// Return a fragment only if it points into the resource being changed.
fn local<'a>(reference: &'a str, from: Option<&Url>, target: Option<&Url>) -> Option<&'a str> {
    let (path, _) = reference.split_once('#')?;
    let matches = if path.is_empty() {
        from == target
    } else {
        from?.join(path).ok()? == *target?
    };
    matches.then_some(&reference[path.len()..])
}
/// URI fragments encode the pointer, including any JSON pointer escapes.
fn pointer(reference: &str) -> Option<Cow<'_, str>> {
    percent_decode_str(reference.strip_prefix('#')?)
        .decode_utf8()
        .ok()
}
/// Without a retrieval URL, a plain relative path still identifies its
/// own filename. Do not guess the directory of any other resource.
fn same_file<'a>(reference: &'a str, document: &Value) -> Option<&'a str> {
    let id = document["$id"].as_str()?;
    if id.starts_with("//") || id.contains([':', '?', '#']) {
        return None;
    }
    let file = id.rsplit('/').next()?;
    let (path, _) = reference.split_once('#')?;
    (!matches!(file, "" | "." | "..") && path.strip_prefix("./").unwrap_or(path) == file)
        .then_some(&reference[path.len()..])
}
/// Redirects local references and reports whether the removed rule is needed.
fn redirect(value: &mut Value, name: &str, wrapped: &BTreeSet<String>, document: &Value) -> bool {
    let Some(fields) = value.as_object_mut() else {
        return false;
    };
    let mut keep_rule = false;
    let base = base_uri(document);
    references(fields, base.as_ref(), &mut |reference, from| {
        let fragment =
            local(reference, from, base.as_ref()).or_else(|| same_file(reference, document));
        let Some(fragment) = fragment else {
            return;
        };
        let Some(mut path) = pointer(fragment) else {
            return;
        };
        let Some(first) = path.strip_prefix('/').and_then(|p| p.split('/').next()) else {
            return;
        };
        let start = reference.len() - fragment.len() + 1;
        if REFUSED.contains(&first) {
            reference.insert_str(start, &format!("/$defs/{name}"));
            keep_rule = true;
        } else if let Some(key) = path
            .strip_prefix("/properties/")
            .and_then(|p| p.split('/').next())
            && wrapped.contains(key)
        {
            let end = "/properties/".len() + key.len();
            path.to_mut().insert_str(end, "/anyOf/0");
            reference.replace_range(start.., &utf8_percent_encode(&path, ESCAPE).to_string());
        }
    });
    keep_rule
}
/// Visit references with their base URI. Without a base, stay in the same
/// resource. A literal in `const`, for example, is never a subschema.
fn references(
    fields: &mut Map<String, Value>,
    base: Option<&Url>,
    edit: &mut impl FnMut(&mut String, Option<&Url>),
) {
    for keyword in ["$ref", "$dynamicRef", "$recursiveRef"] {
        if let Some(Value::String(reference)) = fields.get_mut(keyword) {
            edit(reference, base);
        }
    }
    subschemas(fields, |child, _| {
        let Some(child) = child.as_object_mut() else {
            return;
        };
        if let Some(Value::String(id)) = child.get("$id") {
            if let Some(url) = base.and_then(|base| base.join(id).ok()) {
                references(child, Some(&url), edit);
            }
        } else {
            references(child, base, edit);
        }
    });
}
/// A lifted schema can contain further named resources at any depth. Leave
/// their definitions in place and point the lifted copy to those definitions.
fn link_resources(fields: &mut Map<String, Value>, base: Option<&Url>) -> bool {
    // anchors still designate the original schema. the lifted copy
    // must not register the same name in the enclosing resource.
    let mut linked = fields.remove("$anchor").is_some();
    linked |= fields.remove("$dynamicAnchor").is_some();
    subschemas(fields, |child, _| {
        if let Some(id) = child["$id"].as_str() {
            let target = base.and_then(|base| base.join(id).ok());
            *child = json!({"$ref":target.as_ref().map_or(id, Url::as_str)});
            linked = true;
        } else if let Some(fields) = child.as_object_mut() {
            linked |= link_resources(fields, base);
        }
    });
    linked
}
/// The path is only needed when a lifted field must point back to its source.
fn subschemas(
    fields: &mut Map<String, Value>,
    mut visit: impl FnMut(&mut Value, &dyn Fn() -> String),
) {
    for (key, child) in fields {
        match (key.as_str(), child) {
            (
                "properties" | "patternProperties" | "$defs" | "definitions" | "dependentSchemas"
                | "dependencies",
                Value::Object(map),
            ) => {
                for (name, value) in map {
                    visit(value, &|| format!("/{key}/{}", token(name)));
                }
            }
            ("allOf" | "oneOf" | "anyOf" | "prefixItems" | "items", Value::Array(items)) => {
                for (i, value) in items.iter_mut().enumerate() {
                    visit(value, &|| format!("/{key}/{i}"));
                }
            }
            (
                "additionalProperties"
                | "propertyNames"
                | "unevaluatedProperties"
                | "items"
                | "additionalItems"
                | "contains"
                | "unevaluatedItems"
                | "not"
                | "if"
                | "then"
                | "else"
                | "contentSchema",
                schema,
            ) => visit(schema, &|| format!("/{key}")),
            _ => {}
        }
    }
}
fn token(name: &str) -> String {
    name.replace('~', "~0").replace('/', "~1")
}
/// The same pointer can have a different meaning under a branch's base URI.
/// Keep its original target when lifting fields out of the branch.
fn projected<'a>(
    fields: &'a Map<String, Value>,
    document: &Value,
    path: &str,
    sources: &mut Sources,
) -> Cow<'a, Map<String, Value>> {
    if path.is_empty() {
        return Cow::Borrowed(fields);
    }
    // a reference can take us below several resources. each relative
    // identifier inherits the base of its enclosing resource.
    let mut resource = "";
    let mut base = None;
    for prefix in path
        .match_indices('/')
        .map(|(end, _)| &path[..end])
        .chain([path])
    {
        if let Some(id) = document
            .pointer(prefix)
            .and_then(|node| node["$id"].as_str())
        {
            resource = prefix;
            base = Url::options().base_url(base.as_ref()).parse(id).ok();
        }
    }
    if let Some(url) = &mut base {
        url.set_fragment(None);
    }
    let mut part = fields.clone();
    let removed = path
        .split('/')
        .nth(1)
        .is_some_and(|key| REFUSED.contains(&key));
    if resource.is_empty() {
        // a sibling can keep this branch in the document too.
        sources.keep_rule |= link_resources(&mut part, base.as_ref()) && removed;
        return Cow::Owned(part);
    }
    sources.keep_rule |= removed;
    let location = format!("#{}", utf8_percent_encode(resource, ESCAPE));
    part.remove("$id");
    // references still resolve in the original resource. copying its
    // definitions to the root would also declare their identifiers twice.
    part.remove("$defs");
    part.remove("definitions");
    references(&mut part, None, &mut |reference, _| {
        if let Some(fragment) = local(reference, base.as_ref(), base.as_ref())
            && pointer(fragment).is_some_and(|path| path.is_empty() || path.starts_with('/'))
        {
            reference.replace_range(..=(reference.len() - fragment.len()), &location);
        } else if let Some(base) = &base
            && let Ok(target) = base.join(reference)
        {
            *reference = target.into();
        }
    });
    link_resources(&mut part, base.as_ref());
    if base.is_none() {
        // a relative identifier in an anonymous document has no absolute
        // base. evaluate each lifted schema at its original location.
        subschemas(&mut part, |child, suffix| {
            if child.is_object() {
                let source = format!("{path}{}", suffix());
                *child = json!({"$ref":format!("#{}", utf8_percent_encode(&source, ESCAPE))});
            }
        });
    }
    Cow::Owned(part)
}
/// The fields of a schema, with those of the definition it refers to.
fn follow(
    document: &Value,
    location: &str,
    sources: &mut Sources,
) -> Option<(Map<String, Value>, BTreeSet<String>)> {
    let schema = document.pointer(location)?;
    let mut wrapped = BTreeSet::new();
    if schema == true {
        return Some((Map::new(), wrapped));
    }
    let mut fields = projected(schema.as_object()?, document, location, sources).into_owned();
    for _ in 0..8 {
        let Some(Value::String(reference)) = fields.remove("$ref") else {
            break;
        };
        let Some(path) = pointer(&reference) else {
            break;
        };
        let Some(target) = document.pointer(&path).and_then(Value::as_object) else {
            break;
        };
        let target = projected(target, document, &path, sources);
        offer(&mut fields, &target, &mut wrapped);
        require(&mut fields, required(&target));
        for (name, value) in target.iter() {
            if !fields.contains_key(name) {
                if location.is_empty() && REFUSED.contains(&name.as_str()) {
                    sources.inherited.insert(name.clone(), path.to_string());
                }
                fields.insert(name.clone(), value.clone());
            }
        }
    }
    // the last target can point back into a cycle at the depth limit.
    fields.remove("$ref");
    Some((fields, wrapped))
}
/// Adds the properties of `part`; one with two forms may take either.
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
                // keep the original schema intact as choice zero, even if it
                // already had choices. only extend an `anyOf` we added.
                let key = token(name);
                let choices = known.as_object_mut().filter(|known| known.len() == 1);
                match choices.and_then(|known| known.get_mut("anyOf")) {
                    Some(Value::Array(choices)) if choices.contains(schema) => {}
                    Some(Value::Array(choices)) if wrapped.contains(&key) => {
                        choices.push(schema.clone());
                    }
                    _ => {
                        wrapped.insert(key);
                        *known = json!({"anyOf":[known.take(), schema]});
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
        let reference = schema["properties"]["copy"]["$ref"].as_str().unwrap();
        assert_eq!(
            schema.pointer(reference.strip_prefix('#').unwrap()),
            Some(&json!({"type":"string"})),
            "{schema}"
        );
        let location = &schema["properties"]["location"]["anyOf"][0];
        let parent = location["properties"]["parent"]["$ref"].as_str().unwrap();
        assert_eq!(
            schema.pointer(parent.strip_prefix('#').unwrap()),
            Some(location)
        );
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
        let alias = schema["properties"]["alias"]["$ref"].as_str().unwrap();
        let copy = schema.pointer(alias.strip_prefix('#').unwrap()).unwrap();
        let reference = copy["$ref"].as_str().unwrap();
        assert_eq!(
            schema.pointer(reference.strip_prefix('#').unwrap()),
            Some(&original),
            "{schema}"
        );
    }
    #[test]
    fn a_reference_can_enter_a_resource_below_a_removed_branch() {
        let resource = json!({
            "$id":"https://example.org/t",
            "properties":{"x":{"$id":"name","type":"string"}}
        });
        let schema = offer_of(json!({
            "type":"object",
            "allOf":[{"$ref":"#/allOf/0/$defs/t","$defs":{"t":resource}}]
        }))
        .parameters;
        assert_eq!(
            schema["properties"]["x"]["$ref"],
            "https://example.org/name"
        );
        assert_eq!(
            schema["$defs"]["evRule"]["allOf"][0]["$defs"]["t"],
            resource
        );
    }
    #[test]
    fn an_inherited_pointer_keeps_one_copy_of_its_resource() {
        let child = json!({
            "$id":"https://example.org/child",
            "properties":{"x":{"type":"string"},"copy":{"$ref":"#/properties/x"}}
        });
        let schema = offer_of(json!({
            "$ref":"#/$defs/template",
            "$defs":{"template":{"allOf":[child]}}
        }))
        .parameters;
        assert_eq!(schema["$defs"], json!({"template":{"allOf":[child]}}));
        assert_eq!(
            schema["properties"]["copy"]["$ref"],
            "#/$defs/template/allOf/0/properties/x"
        );
    }
    #[test]
    fn an_anchor_or_relative_identifier_keeps_its_defining_resource() {
        for (target, reference) in [
            (json!({"$anchor":"name","type":"string"}), "#name"),
            (json!({"$id":"name","type":"string"}), "name"),
        ] {
            let child = json!({
                "$id":"https://example.org/sub/child",
                "properties":{"x":target,"copy":{"$ref":reference}}
            });
            for source in [
                json!({"allOf":[child]}),
                json!({"$ref":"#/$defs/t","$defs":{"t":{"allOf":[child]}}}),
            ] {
                let mut input = source;
                input["$id"] = json!("https://example.org/tool");
                let schema = offer_of(input).parameters;
                let copies = schema["$defs"]
                    .as_object()
                    .into_iter()
                    .flat_map(Map::values)
                    .filter(|d| d["allOf"][0] == child)
                    .count();
                assert_eq!(copies, 1, "{schema}");
                assert_eq!(
                    schema["properties"]["copy"]["$ref"],
                    base_uri(&child).unwrap().join(reference).unwrap().as_str()
                );
            }
        }
    }
    #[test]
    fn a_nested_schema_can_refer_back_to_the_root() {
        let schema = offer_of(json!({
            "$id":"https://example.org/tool",
            "properties":{
                "x":{"anyOf":[{"type":"string"},{"type":"number"}]},
                "child":{"$id":"https://example.org/child","properties":{
                    "parent":{"$ref":"tool#/properties/x/anyOf/0"},
                    "x":{"type":"integer"},
                    "local":{"$ref":"#/properties/x"}
                }}
            },
            "allOf":[{"properties":{"x":{"type":"boolean"}}}]
        }))
        .parameters;
        let child = &schema["properties"]["child"]["properties"];
        let (uri, path) = child["parent"]["$ref"]
            .as_str()
            .unwrap()
            .split_once('#')
            .unwrap();
        assert_eq!(uri, "tool");
        assert_eq!(schema.pointer(path), Some(&json!({"type":"string"})));
        assert_eq!(child["local"]["$ref"], "#/properties/x");
    }
    #[test]
    fn only_a_url_for_this_document_moves_with_its_target() {
        let schema = offer_of(json!({
            "$id":"https://example.org/tool",
            "properties":{
                "x":{"anyOf":[{"type":"string"},{"type":"number"}]},
                "copy":{"$ref":"https://example.org/tool#/properties/x/anyOf/0"},
                "local":{"$ref":"./tool#/properties/x/anyOf/0"},
                "other":{"$ref":"other#/properties/x/anyOf/0"}
            },
            "allOf":[{"properties":{"x":{"type":"boolean"}}}]
        }))
        .parameters;
        for name in ["copy", "local"] {
            let reference = schema["properties"][name]["$ref"].as_str().unwrap();
            let (_, path) = reference.split_once('#').unwrap();
            assert_eq!(schema.pointer(path), Some(&json!({"type":"string"})));
        }
        assert_eq!(
            schema["properties"]["other"]["$ref"],
            "other#/properties/x/anyOf/0"
        );
    }
    #[test]
    fn a_relative_root_can_refer_to_itself_by_name() {
        for (id, file, local) in [
            ("dir/form.json", "form.json", true),
            ("form.json", "./form.json", true),
            ("dir/form.json", "other/form.json", false),
            ("dir/form.json", "other.json", false),
            ("dir/form.json?next=/other.json", "other.json", false),
        ] {
            let link = format!("{file}#/properties/x/properties/id");
            let schema = offer_of(json!({
                "$id":id,
                "properties":{
                    "x":{"properties":{"id":{"type":"string"}}},
                    "copy":{"$ref":link}
                },
                "allOf":[{"properties":{"x":{"type":"boolean"}}}]
            }))
            .parameters;
            let reference = schema["properties"]["copy"]["$ref"].as_str().unwrap();
            if local {
                let (source, path) = reference.split_once('#').unwrap();
                assert_eq!(source, file);
                assert_eq!(schema.pointer(path), Some(&json!({"type":"string"})));
            } else {
                assert_eq!(reference, link);
            }
        }
    }
    #[test]
    fn an_inherited_rule_can_follow_a_branch_local_definition() {
        let schema = offer_of(json!({
            "$ref":"#/$defs/template",
            "$defs":{"template":{"allOf":[{
                "$id":"https://example.org/child",
                "$ref":"#/$defs/shape",
                "$defs":{"shape":{"properties":{"copy":{"type":"string"}},"required":["copy"]}}
            }]}}
        }))
        .parameters;
        assert_eq!(schema["properties"]["copy"], json!({"type":"string"}));
        assert_eq!(schema["required"], json!(["copy"]));
    }
    #[test]
    fn a_relative_branch_in_an_anonymous_document_keeps_its_anchors() {
        for anchor in ["$anchor", "$dynamicAnchor"] {
            let child = json!({
                "$id":"sub/child",
                "properties":{"x":{(anchor):"str","type":"string"},"a/b %":{"$ref":"#str"}}
            });
            let schema = offer_of(json!({"allOf":[child]})).parameters;
            let alias = &schema["properties"]["a/b %"]["$ref"];
            let path = pointer(alias.as_str().unwrap()).unwrap();
            assert_eq!(schema.pointer(&path), Some(&json!({"$ref":"#str"})));
            assert_eq!(schema["$defs"]["evRule"]["allOf"][0], child);
        }
    }
    #[test]
    fn anchors_in_a_retained_branch_are_not_declared_twice() {
        for anchor in ["$anchor", "$dynamicAnchor"] {
            let branch = json!({"properties":{
                "x":{(anchor):"str","type":"string"},
                "copy":{"$ref":"#str"},
                "y":{"$id":"https://example.org/name","type":"string"}
            }});
            let schema = offer_of(json!({"allOf":[branch]})).parameters;
            assert_eq!(schema["properties"]["x"], json!({"type":"string"}));
            assert_eq!(schema["properties"]["copy"]["$ref"], "#str");
            assert_eq!(schema["$defs"]["evRule"]["allOf"][0], branch);
        }
    }
    #[test]
    fn named_subschemas_are_declared_once_when_the_rule_is_retained() {
        let target = json!({"$id":"https://example.org/name","type":"string"});
        let literal = json!({"$id":"https://example.org/literal"});
        for named in [false, true] {
            let mut branch = json!({
                "properties":{"x":{"type":"array","items":target},"example":{"const":literal}}
            });
            if named {
                branch["$id"] = json!("https://example.org/child");
            }
            let schema = offer_of(json!({
                "allOf":[{"$id":"https://example.org/other"},branch]
            }))
            .parameters;
            assert_eq!(
                schema["properties"]["x"]["items"],
                json!({"$ref":"https://example.org/name"})
            );
            assert_eq!(schema["properties"]["example"]["const"], literal);
            assert_eq!(schema["$defs"]["evRule"]["allOf"][1], branch);
        }
    }
    #[test]
    fn a_relative_resource_keeps_the_document_base() {
        let schema = offer_of(json!({
            "$id":"https://example.org/api/tool",
            "allOf":[{
                "$id":"sub/child",
                "$defs":{"name":{"$id":"name","type":"string"}},
                "properties":{"copy":{"$ref":"name"}}
            }]
        }))
        .parameters;
        assert_eq!(
            schema["properties"]["copy"]["$ref"],
            "https://example.org/api/sub/name"
        );
    }
    #[test]
    fn a_relative_reference_retains_the_branch_base_after_projection() {
        for defs in ["$defs", "definitions"] {
            let child = json!({
                "$id":"https://example.org/child",
                (defs):{"name":{"$id":"https://example.org/name","type":"string"}},
                "properties":{"copy":{"$ref":"name"}}
            });
            let schema = offer_of(json!({"$ref":"#/allOf/0","allOf":[child]})).parameters;
            assert_eq!(
                schema["properties"]["copy"]["$ref"],
                "https://example.org/name"
            );
            assert_eq!(schema["$defs"]["evRule"]["allOf"][0], child);
            assert!(schema[defs].get("name").is_none(), "{schema}");
        }
    }
    #[test]
    fn a_projected_rule_and_its_siblings_keep_their_resource_scope() {
        let child = json!({
            "$id":"https://example.org/child",
            "properties":{"location":{"properties":{"id":{"type":"string"}}}},
            "$defs":{"more":{"properties":{"again":{"$ref":"#/properties/location/properties/id"}}}},
            "allOf":[
                {"properties":{"copy":{"$ref":"#/properties/location/properties/id"}}},
                {"$ref":"#/$defs/more"}
            ],
            "additionalProperties":{"$ref":"#/properties/location/properties/id"}
        });
        let schema = offer_of(json!({
            "$id":"https://example.org/tool", "$ref":"#/$defs/child",
            "$defs":{"child":child},
            "properties":{"location":{"type":"integer"}}
        }))
        .parameters;
        assert_eq!(schema["$defs"]["child"], child);
        for alias in [
            &schema["properties"]["copy"],
            &schema["properties"]["again"],
            &schema["additionalProperties"],
        ] {
            let path = pointer(alias["$ref"].as_str().unwrap()).unwrap();
            assert_eq!(
                schema.pointer(&path),
                Some(&json!({"type":"string"})),
                "{schema}"
            );
        }
    }
    #[test]
    fn a_property_projected_from_another_resource_keeps_its_scope() {
        let child = json!({
            "$id":"https://example.org/child",
            "properties":{
                "x":{"anyOf":[{"type":"integer"},{"type":"number"}]},
                "copy":{"$ref":"#/properties/x/anyOf/0"}
            },
            "required":["copy"]
        });
        for source in [
            json!({"allOf":[child]}),
            json!({"allOf":[{"$ref":"#/$defs/child"}], "$defs":{"child":child}}),
            json!({"$ref":"#/$defs/child", "$defs":{"child":child}}),
        ] {
            let mut input = source;
            input["properties"] = json!({"x":{"type":"integer"}});
            let schema = offer_of(input).parameters;
            let reference = schema["properties"]["copy"]["$ref"].as_str().unwrap();
            let path = pointer(reference).unwrap();
            assert_eq!(
                schema.pointer(&path),
                Some(&json!({"type":"integer"})),
                "{schema}"
            );
            let resource = path.strip_suffix("/properties/x/anyOf/0").unwrap();
            assert_eq!(schema.pointer(resource), Some(&child), "{schema}");
            assert_eq!(schema["required"], json!(["copy"]));
        }
    }
    #[test]
    fn moving_an_existing_union_preserves_dynamic_pointers_and_anchors() {
        let schema = offer_of(json!({
            "properties":{
                "x":{"anyOf":[{"properties":{"id":{"type":"string"}}},{"type":"null"}]},
                "copy":{"$dynamicRef":"#/properties/x/anyOf/0/properties/id"},
                "named":{"$dynamicRef":"#anchor"}
            },
            "allOf":[{"properties":{"x":{"type":"object"}}}]
        }))
        .parameters;
        let path = schema["properties"]["copy"]["$dynamicRef"]
            .as_str()
            .unwrap();
        assert_eq!(
            schema.pointer(&pointer(path).unwrap()),
            Some(&json!({"type":"string"}))
        );
        assert_eq!(schema["properties"]["named"]["$dynamicRef"], "#anchor");
    }
    #[test]
    fn redirect_leaves_instance_data_alone() {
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
    fn redirect_stays_in_the_root_resource() {
        let nested = json!({
            "$id":"https://example.org/sub",
            "properties":{"x":{"type":"boolean"}, "alias":{"$ref":"#/properties/x"}}
        });
        let schema = offer_of(json!({
            "$id":"https://example.org/tool",
            "properties":{"x":{"type":"string"}, "sub":nested},
            "allOf":[{"properties":{"x":{"maxLength":1}}}],
            "$defs":{"alias":{"items":{"$ref":"#/properties/x"}}}
        }))
        .parameters;
        assert_eq!(schema["properties"]["sub"], nested);
        assert_eq!(
            schema["$defs"]["alias"]["items"]["$ref"],
            "#/properties/x/anyOf/0"
        );
    }
    #[test]
    fn a_root_reference_uses_the_decoded_fragment() {
        let schema = offer_of(json!({
            "$ref":"#/$defs/%78",
            "$defs":{
                "x":{"properties":{"real":{"type":"string"}}},
                "%78":{"properties":{"other":{"type":"number"}}}
            }
        }))
        .parameters;
        assert_eq!(schema["properties"], json!({"real":{"type":"string"}}));
    }
    #[test]
    fn redirect_decodes_fragment_escapes_before_matching_property_names() {
        let schema = offer_of(json!({
            "properties":{
                "x":{"type":"boolean"}, "%78":{"type":"string"},
                "plain":{"$ref":"#/properties/%78"},
                "escaped":{"$ref":"#/properties/%2578"},
                "space here":{"type":"object","properties":{"id":{"type":"integer"}}},
                "copy":{"$ref":"#/properties/space%20here/properties/id"}
            },
            "allOf":[{"properties":{"%78":{"maxLength":1},"space here":{"required":["id"]}}}]
        }))
        .parameters;
        assert_eq!(schema["properties"]["plain"]["$ref"], "#/properties/%78");
        assert_eq!(
            schema["properties"]["escaped"]["$ref"],
            "#/properties/%2578/anyOf/0"
        );
        assert_eq!(
            schema["properties"]["copy"]["$ref"],
            "#/properties/space%20here/anyOf/0/properties/id"
        );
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
