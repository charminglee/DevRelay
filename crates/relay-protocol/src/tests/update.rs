use super::*;

#[test]

fn rejects_wrong_binary_version_and_corrupt_bytes() {

    let mut bytes = vec![0; 2048];

    bytes[0..2].copy_from_slice(b"MZ");

    bytes[60..64].copy_from_slice(&128u32.to_le_bytes());

    bytes[128..134].copy_from_slice(b"PE\0\0\x64\x86");

    let marker = b"DevRelayNode/win-x64/v1/0.1.0/";

    bytes[300..300 + marker.len()].copy_from_slice(marker);

    let mut manifest = Manifest {
        product:     "DevRelayNode".into(),
        version:     "0.1.0".into(),
        target:      "windows-x86_64".into(),
        protocol:    PROTOCOL_MAJOR,
        maintenance: MAINTENANCE,
        bytes:       bytes.len(),
        sha256:      fingerprint(&bytes),
    };

    assert!(manifest.verify(&bytes).is_ok());

    manifest.version = "0.2.0".into();

    assert!(manifest.verify(&bytes).is_err());

    manifest.version = "0.1.0".into();

    bytes[1000] = 1;

    assert!(manifest.verify(&bytes).is_err());

    manifest.product = "DevRelay".into();

    assert!(manifest.validate().is_err());
}

#[test]

fn limited_input_rejects_oversize_sources() {

    assert!(read_limited(b"ok".as_slice(), 2).is_ok());

    assert!(read_limited(b"not".as_slice(), 2).is_err());
}
