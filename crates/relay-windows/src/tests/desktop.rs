use super::*;

#[test]

fn black_image_is_not_reported_as_a_capture() {

    assert!(encode(1, 1, &[0, 0, 0, 255]).is_err());
}

#[test]

fn bgra_channels_are_converted_and_alpha_is_ignored() {

    let bytes = encode(2, 1, &[5, 4, 3, 255, 9, 8, 7, 0]).unwrap();

    let decoder = png::Decoder::new(std::io::Cursor::new(bytes));

    let mut reader = decoder.read_info().unwrap();

    let mut rgb = [0u8; 6];

    reader.next_frame(&mut rgb).unwrap();

    assert_eq!(rgb, [3, 4, 5, 7, 8, 9]);
}

#[test]

fn print_window_clears_stale_error_and_reports_missing_diagnostics() {

    unsafe {

        SetLastError(5);
    }

    let error = print_window(|| 0).unwrap_err().to_string();

    assert!(error.contains("GetLastError=0"));

    assert!(error.contains("未提供扩展错误信息"));
}

#[test]

fn print_window_preserves_error_as_a_clue_only() {

    let error = print_window(|| unsafe {

        SetLastError(5);

        0
    })
    .unwrap_err();

    unsafe {

        SetLastError(0);
    }

    let message = error.to_string();

    assert!(message.contains("PrintWindow"));

    assert!(message.contains("GetLastError=5"));

    assert!(message.contains("仅供诊断"));

    assert!(!message.contains("权限"));
}

#[test]

fn print_window_success_ignores_last_error() {

    print_window(|| unsafe {

        SetLastError(5);

        1
    })
    .unwrap();
}

#[test]

fn successful_print_window_skips_graphics_capture() {

    let mut meta = json!({});

    let bytes = window_image(&mut meta, Ok(vec![1]), || panic!("不应再次捕获")).unwrap();

    assert_eq!(bytes, [1]);

    assert_eq!(meta["capture_method"], "PrintWindow");

    assert!(meta.get("gdi_error").is_none());
}

#[test]

fn graphics_capture_reports_actual_frame_size_and_preserves_diagnostics() {

    let mut meta = json!({"width":1940,"height":1040});

    let bytes = window_image(&mut meta, Err(anyhow!("GetLastError=5")), || Ok((1920, 1020, vec![2]))).unwrap();

    assert_eq!(bytes, [2]);

    assert_eq!(meta["capture_method"], "Windows.Graphics.Capture");

    assert_eq!(meta["gdi_error"], "GetLastError=5");

    assert_eq!(meta["width"], 1920);

    assert_eq!(meta["height"], 1020);
}

#[test]

fn failed_window_capture_reports_both_errors() {

    let mut meta = json!({});

    let error = window_image(&mut meta, Err(anyhow!("GetLastError=5")), || bail!("等待窗口帧超时")).unwrap_err();

    let message = format!("{error:#}");

    assert!(message.contains("GetLastError=5"));

    assert!(message.contains("等待窗口帧超时"));

    assert!(meta.get("capture_method").is_none());
}

#[test]

fn capture_size_limits_apply_to_both_window_backends() {

    assert!(check_size(6000, 4000).is_ok());

    assert!(check_size(6001, 4000).is_err());

    assert!(check_size(0, 4000).is_err());

    assert!(check_size(i32::MAX, i32::MAX).is_err());
}
