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
