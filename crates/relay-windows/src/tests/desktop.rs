use std::time::Duration;

use super::*;

#[test]
fn rejects_invalid_frame_sizes() {
    assert!(check_size(6000, 4000).is_ok());
    assert!(check_size(6001, 4000).is_err());
    assert!(check_size(0, 4000).is_err());
    assert!(check_size(i32::MAX, i32::MAX).is_err());
}

#[test]
fn ambiguous_or_missing_targets_cannot_fall_back_to_the_desktop() {
    assert!(capture(Some("window"), Some("primary")).is_err());
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp");
    for (window, display) in [(None, None), (Some("window"), Some("primary"))] {
        let (_, stop) = std::sync::mpsc::channel();
        let err = record(
            window,
            display,
            &path,
            15,
            Duration::from_secs(10),
            stop,
            |_, _, _, _| {},
        )
        .unwrap_err();
        assert!(err.to_string().contains("必须指定"));
    }
}

#[test]
fn cancelled_or_conflicting_recordings_never_touch_the_output() -> Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.tmp");
    std::fs::create_dir_all(&root)?;
    let path = root.join(format!("reserved-{}.mp4", std::process::id()));
    let attempt = |stop| {
        record(
            Some("invalid-window"),
            None,
            &path,
            15,
            Duration::from_secs(1),
            stop,
            |_, _, _, _| {},
        )
    };
    let (stop, signal) = std::sync::mpsc::channel();
    stop.send(())?;
    assert!(attempt(signal).unwrap_err().to_string().contains("取消"));
    assert!(!path.exists());
    std::fs::File::create_new(&path)?;
    std::fs::write(&path, b"existing")?;
    let (_stop, signal) = std::sync::mpsc::channel();
    assert!(attempt(signal).unwrap_err().to_string().contains("无法新建"));
    assert_eq!(std::fs::read(&path)?, b"existing");
    std::fs::remove_file(path)?;
    Ok(())
}
