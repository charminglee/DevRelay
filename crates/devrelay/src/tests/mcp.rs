use super::*;

#[test]

fn command_tail_preserves_utf8_and_reports_bytes() {
    let mut capture = Capture::default();

    capture.push(&vec![b'A'; TAIL]);

    capture.push("你好".as_bytes());

    let mut out = json!({});

    capture.append(&mut out, "stdout");

    assert_eq!(out["stdout_bytes"], TAIL + 6);

    assert_eq!(out["stdout_truncated"], true);

    assert_eq!(out["stdout_encoding_error"], false);

    assert!(out["stdout"].as_str().unwrap().ends_with("你好"));
}

#[test]

fn schema_enforces_explicit_project_and_foreground_only() {
    let catalog = catalog().unwrap();

    let run = &catalog["run"].validator;

    let mut args = json!({"program":"mcdk","args":["run"]});

    assert!(!run.is_valid(&args));

    args["project_root"] = json!("E:/project");

    assert!(run.is_valid(&args));

    args["background"] = json!(true);

    assert!(!run.is_valid(&args));

    assert!(catalog["get_status"].validator.is_valid(&json!({})));

    assert!(request("run", json!({"project_root":"."})).is_err());

    assert!(!catalog.contains_key("pair"));
}

#[test]
fn file_transfer_schemas_require_the_correct_source_and_boolean_overwrite() {
    let tools = catalog().unwrap();
    for (op, source, target) in [
        ("upload_file", "local_path", "remote_path"),
        ("download_file", "remote_path", "local_path"),
    ] {
        let validator = &tools[op].validator;
        let mut args = json!({"project_root":"E:/project"});
        assert!(!validator.is_valid(&args));
        args[source] = json!(".tmp/input.bin");
        assert!(validator.is_valid(&args));
        args[target] = json!("out/data.bin");
        args["overwrite"] = json!(true);
        assert!(validator.is_valid(&args));
        args["overwrite"] = json!("false");
        assert!(!validator.is_valid(&args));
    }
}

#[test]
fn recording_schemas_require_an_explicit_target_and_bounded_settings() {
    let tools = catalog().unwrap();
    let start = &tools["start_recording"].validator;
    let mut args = json!({"project_root":"E:/project"});
    assert!(!start.is_valid(&args));
    assert!(tools["recording_status"].validator.is_valid(&args));
    assert!(tools["stop_recording"].validator.is_valid(&args));

    args["display_id"] = json!("primary");
    assert!(start.is_valid(&args));
    args["window_id"] = json!("window");
    assert!(!start.is_valid(&args));
    args.as_object_mut().unwrap().remove("display_id");
    args["duration_s"] = json!(1);
    args["fps"] = json!(1);
    assert!(start.is_valid(&args));
    args["duration_s"] = json!(0);
    assert!(!start.is_valid(&args));
    args["duration_s"] = json!(600);
    args["fps"] = json!(31);
    assert!(!start.is_valid(&args));

    for (op, read_only) in [
        ("start_recording", false),
        ("recording_status", true),
        ("stop_recording", false),
    ] {
        let tool = serde_json::to_value(&tools[op].tool).unwrap();
        assert_eq!(tool["annotations"]["readOnlyHint"], read_only);
    }
}

#[test]

fn conditional_stop_cannot_be_mistaken_for_plain_stop() {
    let tools = catalog().unwrap();

    assert_eq!(tools.len(), 30);

    assert!(
        !tools["verify"]
            .validator
            .is_valid(&json!({"project_root":"E:/proj","path_origin":"local"}))
    );

    for args in [json!({"if_epoch":"id"}), json!({"if_idle":true})] {
        assert_eq!(request("end_test", args).unwrap().op, "stop_if");
    }

    assert_eq!(request("end_test", json!({})).unwrap().op, "stop");

    let mut args =
        json!({"project_root":"E:/proj","server":"fixture","tool":"probe","arguments":{},"wait":true,"timeout_s":90});

    assert!(tools["call_tool"].validator.is_valid(&args));

    args["timeout_s"] = json!(3601);

    assert!(!tools["call_tool"].validator.is_valid(&args));
}
