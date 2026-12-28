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
