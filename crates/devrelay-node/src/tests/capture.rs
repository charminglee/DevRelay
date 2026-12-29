use serde_json::json;

use super::*;

#[tokio::test]
async fn invalid_targets_never_select_the_screen() {
    let capture = Capture::default();
    for request in [
        Request::new("capture_window", json!({})),
        Request::new("capture_screen", json!({"display_id":123})),
    ] {
        assert!(capture.run(&request).await.is_err());
        assert_eq!(capture.0.available_permits(), 1);
    }
}

#[tokio::test]
async fn cancelled_waiter_leaves_the_capture_busy_until_native_work_finishes() {
    let capture = Capture::default();
    let (finish, signal) = std::sync::mpsc::channel();
    let worker = capture
        .spawn(move || {
            signal.recv_timeout(Duration::from_secs(5))?;
            Ok(Value::Null)
        })
        .unwrap();
    drop(worker);
    let request = Request::new("capture_window", json!({"window_id":"invalid-window"}));
    let error = capture.run(&request).await.unwrap_err();
    assert_eq!(error.downcast_ref::<Fault>().unwrap().code, "BUSY");
    finish.send(()).unwrap();
    drop(
        timeout(Duration::from_secs(2), capture.0.acquire())
            .await
            .unwrap()
            .unwrap(),
    );
    assert!(capture.run(&request).await.is_err());
    assert_eq!(capture.0.available_permits(), 1);
}
