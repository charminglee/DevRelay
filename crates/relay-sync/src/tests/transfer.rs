use super::*;

#[test]
fn project_paths_reject_escapes_and_device_names() {
    let root = Path::new("E:/project");
    for name in [
        "..\\outside",
        "E:/project2/a",
        "\\\\server\\share\\a",
        "a:stream",
        "aux.txt",
        ".git/config",
        "a/",
        "a.",
        "a\\..\\b",
        "C:/other",
        "file\0name",
        "d*/a",
        "COM¹.bin",
    ] {
        assert!(project_path(root, Path::new(name)).is_err(), "{name}");
    }
    assert_eq!(
        project_path(root, Path::new("e:/PROJECT/输出/动作.bin")).unwrap(),
        root.join("输出/动作.bin")
    );
}

#[test]
fn failed_or_interrupted_transfer_preserves_destination_and_cleans_staging() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .ancestors()
        .nth(2)
        .unwrap()
        .join(".tmp")
        .join(new_id());
    let dest = dir.join("original.bin");
    fs::create_dir_all(&dir).unwrap();
    fs::write(&dest, b"old").unwrap();
    let info = Info {
        bytes:  3,
        blake3: blake3::hash(b"new").to_hex().to_string(),
    };
    for (data, expected) in [
        (b"bad", "VERIFY_FAILED"),
        (b"new", "CANCELLED"),
        (b"new", "TARGET_CHANGED"),
    ] {
        let mut pending = Pending::prepare(dest.clone(), &info, true).unwrap().unwrap();
        pending.file.as_mut().unwrap().write_all(data).unwrap();
        let token = CancellationToken::new();
        match expected {
            "CANCELLED" => token.cancel(),
            "TARGET_CHANGED" => fs::write(&dest, b"changed").unwrap(),
            _ => {},
        }
        let err = pending.commit(&info, &token).unwrap_err();
        assert_eq!(err.downcast_ref::<Fault>().unwrap().code, expected);
        assert_eq!(
            fs::read_to_string(&dest).unwrap(),
            if expected == "TARGET_CHANGED" { "changed" } else { "old" }
        );
        assert_eq!(fs::read_dir(&dir).unwrap().count(), 1);
    }
    drop(Pending::prepare(dest.clone(), &info, true).unwrap());
    fs::remove_file(dest).unwrap();
    fs::remove_dir(dir).unwrap();
}
