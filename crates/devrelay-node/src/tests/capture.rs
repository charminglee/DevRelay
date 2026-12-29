use serde_json::json;

use super::*;

#[tokio::test]
async fn missing_window_id_never_selects_the_screen() {
    let capture = Capture::default();
    let request = Request::new("capture_window", json!({}));

    assert!(
        capture
            .run(&request)
            .await
            .unwrap_err()
            .to_string()
            .contains("window_id")
    );
    assert!(capture.worker.lock().unwrap().is_none());
}

#[tokio::test]
async fn failed_captures_reuse_one_worker_until_shutdown() {
    let capture = Capture::default();
    let request = Request::new("capture_window", json!({"window_id":"invalid-window"}));

    capture.run(&request).await.unwrap_err();

    let sender = capture.worker.lock().unwrap().as_ref().unwrap().jobs.clone();

    capture.run(&request).await.unwrap_err();

    assert!(
        capture
            .worker
            .lock()
            .unwrap()
            .as_ref()
            .unwrap()
            .jobs
            .same_channel(&sender)
    );

    drop(sender);
    capture.shutdown().await.unwrap();

    assert!(capture.run(&request).await.is_err());
    assert!(capture.worker.lock().unwrap().is_none());
}

#[tokio::test]
async fn cancelled_waiter_does_not_release_a_running_capture() {
    let capture = Capture::default();
    let request = Request::new("capture_window", json!({"window_id":"invalid-window"}));
    let (jobs, mut incoming) = mpsc::channel(1);
    let (done, finished) = oneshot::channel();
    *capture.worker.lock().unwrap() = Some(Worker { jobs, finished });

    let job = {
        let pending = capture.run(&request);
        tokio::pin!(pending);
        tokio::select! {
            biased;
            _ = &mut pending => panic!("截图尚未完成"),
            _ = tokio::task::yield_now() => incoming.try_recv().unwrap(),
        }
    };

    assert!(job.reply.is_closed());
    assert!(
        capture
            .run(&request)
            .await
            .unwrap_err()
            .to_string()
            .contains("上次捕获尚未结束")
    );

    drop(job);
    assert_eq!(capture.slot.available_permits(), 1);
    done.send(()).unwrap();
    capture.shutdown().await.unwrap();
}
