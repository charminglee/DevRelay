use super::*;

fn request(args: &[&str]) -> Request {
    Args::try_parse_from(["devrelay", "--project", "E:/sample"].iter().chain(args))
        .unwrap()
        .request()
        .unwrap()
}

#[test]

fn discovery_and_call_use_the_existing_mcp_routes() {
    let mut req = request(&["tools", "servers"]);

    assert_eq!(req.op, "list_servers");

    assert_eq!(req.args, json!({}));

    req = request(&["tools", "list", "ugc", "--cursor", "3", "--limit", "12"]);

    assert_eq!(req.op, "list_tools");

    assert_eq!(req.args, json!({"server":"ugc","cursor":"3","limit":12}));

    req = request(&["tools", "describe", "ugc", "pie"]);

    assert_eq!(req.op, "describe_tool");

    assert_eq!(req.args, json!({"server":"ugc","tool":"pie"}));

    req = request(&["tools", "call", "ugc", "pie"]);

    assert_eq!(req.args, json!({"server":"ugc","tool":"pie","arguments":{}}));

    req = request(&[
        "tools",
        "call",
        "ugc",
        "pie",
        "--args",
        r#"{"action":"start","options":{"wait":false}}"#,
        "--wait",
        "--timeout",
        "45",
    ]);

    assert_eq!(req.op, "call_tool");

    assert_eq!(
        req.args,
        json!({"server":"ugc","tool":"pie","arguments":{"action":"start","options":{"wait":false}},
        "wait":true,"timeout_s":45})
    );
}

#[test]

fn stdin_accepts_multiline_utf8_objects_only() {
    let input = JsonInput {
        args:  None,
        stdin: true,
    };

    assert_eq!(
        input
            .parse("\u{FEFF}{\r\n\"text\":\"第一行\\n第二行\"\r\n}".as_bytes())
            .unwrap(),
        json!({"text":"第一行\n第二行"})
    );

    for text in ["", "null", "[]", "true", "{}{}"] {
        assert!(input.parse(text.as_bytes()).is_err());
    }

    let cli = ["devrelay", "tools", "call", "ugc", "pie"];

    for bad in [
        vec!["--args", "{}", "--stdin"],
        vec!["--timeout", "5"],
        vec!["--wait", "--timeout", "0"],
    ] {
        assert!(Args::try_parse_from(cli.into_iter().chain(bad)).is_err());
    }
}

#[test]

fn observation_accepts_only_read_only_tools_and_valid_inputs() {
    let req = request(&[
        "observe",
        "read_file",
        "--args",
        r#"{"path":"notes.txt","line_count":42}"#,
    ]);

    assert_eq!(req.op, "read_file");

    assert_eq!(req.args, json!({"path":"notes.txt","line_count":42}));

    assert!(Args::try_parse_from(["devrelay", "observe", "run"]).is_err());

    for bad in [
        r#"{"path":"test","line_count":0}"#,
        r#"{"path":"test","project_root":"E:/other"}"#,
    ] {
        assert!(
            Args::try_parse_from([
                "devrelay",
                "--project",
                "E:/sample",
                "observe",
                "read_file",
                "--args",
                bad
            ])
            .unwrap()
            .request()
            .is_err()
        );
    }
}

#[test]
fn recording_requires_one_target_and_keeps_the_stop_guard() {
    let start = request(&[
        "record",
        "start",
        "--window-id",
        "window",
        "--fps",
        "30",
        "--duration-s",
        "600",
    ]);
    assert_eq!(start.op, "start_recording");
    assert_eq!(start.args, json!({"window_id":"window","fps":30,"duration_s":600}));
    assert_eq!(
        request(&["record", "start", "--display-id", "screen"]).args,
        json!({"display_id":"screen"})
    );
    assert_eq!(
        request(&["record", "start", "--primary"]).args,
        json!({"display_id":"primary"})
    );
    assert_eq!(request(&["record", "status"]).op, "recording_status");
    let stop = request(&["record", "stop", "--recording-id", "one"]);
    assert_eq!(stop.op, "stop_recording");
    assert_eq!(stop.args, json!({"recording_id":"one"}));
    assert_eq!(request(&["record", "stop"]).args, json!({}));

    for bad in [
        vec![],
        vec!["--window-id", ""],
        vec!["--window-id", "window", "--primary"],
        vec!["--window-id", "window", "--display-id", "screen"],
        vec!["--primary", "--fps", "0"],
        vec!["--primary", "--duration-s", "601"],
    ] {
        assert!(Args::try_parse_from(["devrelay", "record", "start"].into_iter().chain(bad)).is_err());
    }
    assert!(Args::try_parse_from(["devrelay", "record", "stop", "--recording-id", ""]).is_err());
    assert!(Args::try_parse_from(["devrelay", "observe", "start_recording"]).is_err());
}

#[test]

fn stop_with_conditions_does_not_fall_back_to_unconditional_stop() {
    assert_eq!(request(&["stop"]).op, "stop");

    let conditional = request(&["stop", "--if-idle", "--if-epoch", "one"]);

    assert_eq!(conditional.op, "stop_if");

    assert_eq!(conditional.args, json!({"if_idle":true,"if_epoch":"one"}));

    assert_eq!(request(&["stop", "--if-idle"]).op, "stop_if");

    assert_eq!(request(&["stop", "--if-epoch", "two"]).op, "stop_if");

    assert_eq!(request(&["stats"]).op, "stats");

    assert_eq!(request(&["verify"]).args, json!({}));

    assert!(Args::try_parse_from(["devrelay", "verify", "--path", "C:/editor"]).is_err());

    assert!(Args::try_parse_from(["devrelay", "verify", "--mapping", "src", "--relative", "UI"]).is_err());

    let check = request(&[
        "verify",
        "--mapping",
        "src",
        "--path",
        "C:/editor",
        "--relative",
        "Game",
    ]);

    assert_eq!(check.op, "verify");

    assert_eq!(
        check.args,
        json!({"mapping":"src","path":"C:/editor","relative":"Game"})
    );
}
