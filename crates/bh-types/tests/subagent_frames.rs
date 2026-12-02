use bh_types::ipc::StreamFrame;

#[test]
fn a_nested_approval_round_trips_without_changing_legacy_parent_frames() {
    let legacy = serde_json::json!({"type":"approval","call_id":"root-call","name":"write_file","preview":{"title":"Write file"}});
    let parent: StreamFrame = serde_json::from_value(legacy.clone()).unwrap();
    assert_eq!(serde_json::to_value(parent).unwrap(), legacy);
    let nested = serde_json::json!({"type":"batch","events":[{
        "type":"subagent","run_id":"child-1","parent_call_id":"delegate-1","role":"implementer",
        "frame":{"type":"approval","call_id":"child-1:call-1","name":"write_file","preview":{"title":"Write file"}}
    }]});
    let frame: StreamFrame = serde_json::from_value(nested.clone()).unwrap();
    assert_eq!(serde_json::to_value(frame).unwrap(), nested);
}

#[test]
fn a_subagent_started_event_round_trips() {
    let started = serde_json::json!({"type":"batch","events":[{
        "type":"subagent_started","run_id":"child-1","parent_call_id":"delegate-1","role":"reviewer",
        "provider":"anthropic","model":"claude-opus","task":"Review the diff."
    }]});
    let frame: StreamFrame = serde_json::from_value(started.clone()).unwrap();
    assert_eq!(serde_json::to_value(frame).unwrap(), started);
}
