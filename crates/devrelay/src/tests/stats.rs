use super::*;

#[test]

fn session_totals_are_distinct_from_rolling_latency() {

    let metrics = Statistics::default();

    for t in 1..=1030 {

        let mut sample = Timing {
            total_ms: t,
            operation: "run".into(),
            sync_ms: 5,
            ..Default::default()
        };

        sample.synced(&json!({"bytes":8,"files":1,"private":"ignore"}));

        if t == 42 {

            sample.error = Some("BUSY".into());
        }

        metrics.record("root", "first", sample);
    }

    let result = metrics.report("root").unwrap();

    assert_eq!(result["calls"], 1030);

    assert_eq!(result["window"], 1024);

    assert_eq!(result["p50_ms"], 518);

    assert_eq!(result["p95_ms"], 979);

    assert_eq!(result["failures"], 1);

    assert_eq!(result["bytes"], 8240);

    assert_eq!(result["by_operation"]["run"]["sync_ms"], 5150);

    assert_eq!(result["recent"][0]["total_ms"], 1030);

    assert!(!result.to_string().contains("private"));

    metrics.record(
        "root",
        "second",
        Timing {
            operation: "start".into(),
            ..Default::default()
        },
    );

    metrics.record("root", "first", Timing::default());

    let result = metrics.report("root").unwrap();

    assert_eq!(result["epoch"], "second");

    assert_eq!(result["calls"], 1);

    assert!(metrics.report("other").is_err());
}

#[test]

fn stats_omit_command_arguments_and_tool_output() {

    let req = Request::new(
        "call_tool",
        json!({"server":"fixture","tool":"probe","arguments":{"message":"private"}}),
    );

    let sample = Timing::default().finish(&req, Instant::now(), &Ok(json!({"isError":true,"content":"private"})));

    assert_eq!(sample.error.as_deref(), Some("TOOL_ERROR"));

    assert!(!serde_json::to_string(&sample).unwrap().contains("private"));
}

#[test]

fn sync_failure_reports_stage_without_error_text() {

    let result = Err(Fault::new("SYNC_BLOCKED", "sync.scan", "private").into());

    let sample = Timing::default().finish(&Request::new("run", json!({})), Instant::now(), &result);

    assert_eq!(sample.error.as_deref(), Some("SYNC_BLOCKED"));

    assert_eq!(sample.error_stage.as_deref(), Some("sync.scan"));

    assert!(!serde_json::to_string(&sample).unwrap().contains("private"));
}
