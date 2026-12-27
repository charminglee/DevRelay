use super::*;

fn pending() -> Value {

    json!({"structuredContent":{
        "status":"pending",
        "alert":{"system":"available","blocking":false,"guidance":"continue"},
        "next":{"kind":"call","tool":"pie","arguments":{"action":"wait","token":"x"}}
    }})
}

#[test]

fn follow_only_same_tool_wait_and_keep_routing() {

    let mut request = Request::new(
        "call_tool",
        json!({
            "server":"editor","tool":"pie","arguments":{"action":"start","mode":1016}
        }),
    );

    request.epoch = "test".into();

    request.root = "E:/sample".into();

    request.device = "node".into();

    let id = request.id.clone();

    assert!(advance(&mut request, &pending()));

    assert_ne!(request.id, id);

    assert_eq!(
        request.args,
        json!({"server":"editor","tool":"pie","arguments":{"action":"wait","token":"x"}})
    );

    assert_eq!(request.epoch, "test");

    assert_eq!(request.device, "node");

    assert_eq!(request.root, "E:/sample");

    let id = request.id.clone();

    let text = pending()["structuredContent"].to_string();

    assert!(advance(&mut request, &json!({"content":[{"type":"text","text":text}]})));

    assert_ne!(request.id, id);
}

#[test]

fn alerts_errors_and_cross_tool_requests_are_not_executed() {

    let mut request = Request::new(
        "call_tool",
        json!({"server":"editor","tool":"pie","arguments":{"action":"start"}}),
    );

    let id = request.id.clone();

    for (field, value) in [
        ("/alert/blocking", json!(true)),
        ("/alert/system", json!("unknown")),
        ("/alert/guidance", json!("confirm")),
        ("/status", json!("unknown")),
        ("/status", json!("partial")),
        ("/status", json!("completed")),
        ("/next/kind", json!("confirm")),
        ("/next/tool", json!("other")),
        ("/next/arguments/action", json!("start")),
    ] {

        let mut result = pending();

        *result["structuredContent"].pointer_mut(field).unwrap() = value;

        assert!(!advance(&mut request, &result), "{field}");
    }

    let mut result = pending();

    result["structuredContent"]["next"]["server"] = json!("other");

    assert!(!advance(&mut request, &result));

    result = pending();

    result["isError"] = json!(true);

    assert!(!advance(&mut request, &result));

    result = pending();

    result["structuredContent"]["outcome"] = json!("unknown");

    assert!(!advance(&mut request, &result));

    assert!(!advance(
        &mut request,
        &json!({"content":[{"type":"text","text":"hello"}]})
    ));

    assert_eq!(request.id, id);

    assert_eq!(request.args["arguments"]["action"], "start");
}
