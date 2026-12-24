use ev_protocol::{Assistant, assistants::AssistantId};
use serde_json::{from_value, json, to_value};

#[test]
fn named_assistants_require_an_explicit_valid_owner_without_changing_default_wire() {
    let legacy = json!({"chapter":1,"title":"Assistant"});
    let folded = from_value::<Assistant>(legacy.clone()).unwrap();
    assert_eq!(folded.owner, AssistantId::Default);
    assert_eq!(to_value(folded).unwrap(), legacy);
    for invalid in [
        json!(null),
        json!("default"),
        json!("../escape"),
        json!("A".repeat(32)),
        json!(true),
        json!({}),
    ] {
        assert!(from_value::<Assistant>(json!({"chapter":1,"owner":invalid})).is_err());
    }
    let raw = json!({"chapter":2,"owner":"b".repeat(32)});
    let chapter = from_value::<Assistant>(raw.clone()).unwrap();
    assert!(matches!(chapter.owner, AssistantId::Named(_)));
    assert_eq!(to_value(chapter).unwrap(), raw);
}
