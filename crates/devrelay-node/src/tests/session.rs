use relay_core::config::{Hooks, Test};

use super::*;

fn sample(policy: Disconnect) -> Session {
    let project = Project {
        root:          "E:/project".into(),
        device:        "legion".into(),
        test:          Test {
            remote_workdir:     "D:/work".into(),
            disconnect_policy:  policy,
            disconnect_timeout: 300,
            idle_timeout:       1800,
        },
        mapping:       vec![],
        excludes:      vec![],
        use_gitignore: false,
        hooks:         Hooks::default(),
    };

    Session::create("peer", "root", project)
}

#[test]

fn loss_is_not_idle() {
    for (policy, first, last) in [
        (Disconnect::Immediate, Some("disconnected"), Some("disconnected")),
        (Disconnect::Timeout, None, Some("disconnected")),
        (Disconnect::Keep, None, None),
    ] {
        let s = sample(policy);

        let time = Instant::now() + Duration::from_secs(16);

        assert_eq!(s.expiry(time), first);

        assert_eq!(s.expiry(time + Duration::from_secs(2000)), last);
    }
}

#[test]

fn idle_excludes_running_calls_and_respects_zero() {
    let mut session = sample(Disconnect::Timeout);

    session.state.lock().unwrap().active = Instant::now() - Duration::from_secs(1900);

    assert_eq!(session.expiry(Instant::now()), Some("idle"));

    let r = Request::new("run", json!({}));

    let guard = session.enter(&r, false, true).unwrap();

    assert_eq!(session.expiry(Instant::now()), None);

    session.cancel(&r.id);

    assert!(guard.cancel.is_cancelled());

    drop(guard);

    assert_eq!(session.expiry(Instant::now()), None);

    session.project.test.idle_timeout = 0;

    session.state.lock().unwrap().active = Instant::now() - Duration::from_secs(3000);

    assert_eq!(session.expiry(Instant::now()), None);
}

#[test]

fn execution_requires_committed_batch() {
    let session = sample(Disconnect::Timeout);

    let mut r = Request::new("run", json!({}));

    assert!(session.enter(&r, true, true).is_err());

    session.state.lock().unwrap().phase = Phase::Ready;

    r.batch = 1;

    assert!(session.enter(&r, true, true).is_err());

    session.state.lock().unwrap().batch = 1;

    assert!(session.enter(&r, true, true).is_ok());
}

#[test]

fn idle_stop_checks_and_closes_under_the_entry_lock() {
    let session = sample(Disconnect::Timeout);

    assert!(session.begin_stop("stop", true).is_err());

    session.state.lock().unwrap().phase = Phase::Ready;

    let req = Request::new("wait_for_content", json!({}));

    let active = session.enter(&req, false, true).unwrap();

    let err = session.begin_stop("stop", true).unwrap_err();

    assert_eq!(err.downcast_ref::<Fault>().unwrap().code, "BUSY");

    assert!(!active.cancel.is_cancelled());

    drop(active);

    assert!(session.begin_stop("stop", true).unwrap());

    assert!(session.enter(&req, false, true).is_err());
}

#[test]
fn recording_prevents_idle_stop_without_overriding_disconnect_policy() {
    let session = sample(Disconnect::Immediate);
    {
        let mut state = session.state.lock().unwrap();
        state.phase = Phase::Ready;
        state.active = Instant::now() - Duration::from_secs(2000);
    }
    let (_signal, progress) = session.recording.simulate();
    assert_eq!(session.status()["recording"], true);
    assert_eq!(session.expiry(Instant::now()), None);
    assert!(session.begin_stop("stop", true).is_err());
    assert_eq!(
        session.expiry(Instant::now() + Duration::from_secs(16)),
        Some("disconnected")
    );
    progress.send_modify(|v| v["state"] = json!("stopped"));
    assert_eq!(session.status()["recording"], false);
    assert!(session.begin_stop("stop", true).unwrap());
}

#[tokio::test]
async fn blocked_session_allows_recording_status_and_stop_but_rejects_start() -> Result<()> {
    let home = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(new_id());
    std::fs::create_dir_all(&home)?;
    let node = Node::new(home.clone(), new_id())?;
    let s = Arc::new(sample(Disconnect::Timeout));
    s.state.lock().unwrap().phase = Phase::Blocked;
    node.sessions
        .lock()
        .unwrap()
        .insert((s.peer.clone(), s.root.clone()), s.clone());
    let (tx, _rx) = tokio::sync::mpsc::channel(1);
    let mut req = Request::new("start_recording", json!({"window_id":"invalid-window"}));
    req.root = s.root.clone();
    req.epoch = s.epoch.clone();
    let error = node.session_op(&s.peer, &req, &tx).await.unwrap_err();
    assert_eq!(error.downcast_ref::<Fault>().unwrap().code, "SYNC_BLOCKED");
    let (_signal, progress) = s.recording.simulate();
    progress.send_modify(|v| {
        v["state"] = json!("failed");
        v["error"] = json!("保存失败");
    });
    req.op = "recording_status".into();
    assert_eq!(node.session_op(&s.peer, &req, &tx).await?["state"], "failed");
    req.op = "stop_recording".into();
    let error = node.session_op(&s.peer, &req, &tx).await.unwrap_err();
    assert_eq!(error.downcast_ref::<Fault>().unwrap().code, "RECORDING_FAILED");
    assert_eq!(s.end(&node, "stop").await?["state"], "closed");
    drop(node);
    std::fs::remove_dir_all(home)?;
    Ok(())
}

#[tokio::test]
async fn session_ends_recording_before_waiting_for_calls_and_reports_save_failure() -> Result<()> {
    let home = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(new_id());
    std::fs::create_dir_all(&home)?;
    let node = Node::new(home.clone(), new_id())?;
    let s = sample(Disconnect::Timeout);
    s.state.lock().unwrap().phase = Phase::Ready;
    let call = s.enter(&Request::new("run", json!({})), true, true)?;
    let (signal, progress) = s.recording.simulate();
    let (result, ()) = tokio::join!(s.end(&node, "stop"), async {
        call.cancel.cancelled().await;
        signal.try_recv().unwrap();
        drop(call);
        progress.send_modify(|v| {
            v["state"] = json!("failed");
            v["error"] = json!("保存失败");
        });
    });
    assert_eq!(
        result.unwrap_err().downcast_ref::<Fault>().unwrap().code,
        "CLEANUP_FAILED"
    );
    assert_eq!(s.status()["state"], "cleanup_failed");
    drop(node);
    std::fs::remove_dir_all(home)?;
    Ok(())
}
