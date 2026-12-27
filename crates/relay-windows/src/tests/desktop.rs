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
