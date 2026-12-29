use relay_core::config::Mapping;
use tokio::task::spawn_blocking;

use super::*;

#[test]
fn explicit_target_and_bounded_integer_settings_are_required() {
    let parse = |args| Options::parse(&Request::new("start_recording", args));
    for args in [
        json!({}),
        json!({"window_id":"w","display_id":"primary"}),
        json!({"window_id":"w","display_id":null}),
        json!({"window_id":""}),
        json!({"display_id":"  "}),
        json!({"window_id":"w","fps":0}),
        json!({"window_id":"w","fps":31}),
        json!({"window_id":"w","fps":1.5}),
        json!({"window_id":"w","duration_s":"1"}),
        json!({"window_id":"w","duration_s":0}),
        json!({"window_id":"w","duration_s":601}),
    ] {
        assert!(parse(args).is_err());
    }
    let default = parse(json!({"display_id":"primary"})).unwrap();
    assert_eq!(default.display.as_deref(), Some("primary"));
    assert_eq!(default.fps, 15);
    assert_eq!(default.duration.as_secs(), 60);
    let custom = parse(json!({"window_id":"w","fps":30,"duration_s":600})).unwrap();
    assert_eq!(custom.window.as_deref(), Some("w"));
    assert_eq!(custom.fps, 30);
    assert_eq!(custom.duration.as_secs(), 600);
}

#[test]
fn destination_is_local_to_workdir_and_outside_state_and_synced_mappings() {
    let home = Path::new("C:/state");
    let mut project: Project = serde_json::from_value(json!({
        "root":"D:/project","device":"local","test":{"remote_workdir":"C:/work"},
        "mapping":[],"hooks":{},"excludes":[],"use_gitignore":false,
    }))
    .unwrap();
    assert_eq!(
        destination(&project, home, "id").unwrap(),
        Path::new("C:/work/.tmp/recording-id.mp4")
    );
    assert!(destination(&project, Path::new("c:/WORK/.tmp"), "id").is_err());
    project.mapping.push(Mapping {
        name:    "test".into(),
        local:   "D:/project".into(),
        remote:  "c:/WORK".into(),
        sync:    true,
        exclude: vec![],
    });
    assert!(destination(&project, home, "id").is_err());
    project.mapping[0].sync = false;
    assert!(destination(&project, home, "id").is_ok());
    project.test.remote_workdir = "C:/work/../state".into();
    assert!(destination(&project, home, "id").is_err());
}

impl Recording {
    pub(crate) fn simulate(&self) -> (mpsc::Receiver<()>, watch::Sender<Value>) {
        let (stop, signal) = mpsc::channel();
        let (progress, status) = watch::channel(json!({"state":"recording","recording_id":"current"}));
        *self.0.lock().unwrap() = Some(Handle { stop, status });
        (signal, progress)
    }
}

#[tokio::test]
async fn stale_stop_does_not_interrupt_a_new_recording() {
    let recording = Recording::default();
    assert_eq!(recording.status()["state"], "idle");
    assert_eq!(recording.stop(None).await.unwrap()["state"], "idle");
    let (signal, progress) = recording.simulate();
    let err = recording.stop(Some("old")).await.unwrap_err();
    assert_eq!(err.downcast_ref::<Fault>().unwrap().code, "STALE_RECORDING");
    assert!(signal.try_recv().is_err());
    assert!(recording.active());
    let worker = spawn_blocking(move || {
        signal.recv_timeout(Duration::from_secs(2)).unwrap();
        progress.send_modify(|v| v["state"] = json!("stopped"));
    });
    let result = recording.stop(Some("current")).await.unwrap();
    worker.await.unwrap();
    assert_eq!(result["state"], "stopped");
    assert!(!recording.active());
    assert_eq!(recording.stop(None).await.unwrap(), result);
}

#[tokio::test]
async fn cancelled_and_busy_starts_leave_no_job_and_invalid_window_releases_slot() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join(".tmp")
        .join(new_id());
    let home = root.join("state");
    let project: Project = serde_json::from_value(json!({
        "root":root,"device":"local","test":{"remote_workdir":root},
        "mapping":[],"hooks":{},"excludes":[],"use_gitignore":false,
    }))?;
    let capture = Capture::default();
    let recording = Recording::default();
    let req = Request::new("start_recording", json!({"window_id":"invalid-window"}));
    let cancelled = CancellationToken::new();
    cancelled.cancel();
    let err = recording
        .start(&capture, &project, &home, &req, &cancelled)
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref::<Fault>().unwrap().code, "CANCELLED");
    let (finish, wait) = mpsc::channel();
    let worker = capture.spawn(move || {
        wait.recv_timeout(Duration::from_secs(5))?;
        Ok(Value::Null)
    })?;
    let token = CancellationToken::new();
    let err = recording
        .start(&capture, &project, &home, &req, &token)
        .await
        .unwrap_err();
    assert_eq!(err.downcast_ref::<Fault>().unwrap().code, "BUSY");
    assert_eq!(recording.status()["state"], "idle");
    assert!(!root.exists());
    finish.send(())?;
    worker.await??;
    for _ in 0..2 {
        let err = recording
            .start(&capture, &project, &home, &req, &token)
            .await
            .unwrap_err();
        assert_eq!(err.downcast_ref::<Fault>().unwrap().code, "RECORDING_FAILED");
        assert_eq!(recording.status()["state"], "failed");
        assert!(recording.status()["remote_path"].is_null());
        assert_eq!(root.join(".tmp").read_dir()?.count(), 0);
    }
    std::fs::remove_dir_all(root)?;
    Ok(())
}
