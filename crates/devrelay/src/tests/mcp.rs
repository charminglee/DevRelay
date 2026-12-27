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
