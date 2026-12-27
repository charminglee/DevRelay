use std::path::Path;

use relay_core::storage;

use super::Access;

#[test]

fn invitation_is_single_use_revocable_and_tracks_device_names() {

    let home = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(relay_core::new_id());

    std::fs::create_dir_all(&home).unwrap();

    // Legacy array controllers.json compatibility check
    storage::write(&home.join("controllers.json"), &vec!["legacy_pc"]).unwrap();

    let mut access = Access::load(&home).unwrap();

    assert!(access.known("legacy_pc"));

    assert_eq!(access.peers(), vec![("legacy_pc".to_owned(), String::new())]);

    access.note_device(&home, "legacy_pc", Some("LEGACY-DESKTOP")).unwrap();

    assert_eq!(
        access.peers(),
        vec![("legacy_pc".to_owned(), "LEGACY-DESKTOP".to_owned())]
    );

    assert!(!access.allowed("pc"));

    let code = access.open().unwrap();

    for _ in 0..5 {

        assert!(access.pair(&home, "pc", "x", None).is_err());
    }

    assert!(access.pair(&home, "pc", &code, None).is_err());

    let code = access.open().unwrap();

    access.pair(&home, "pc", &code, Some("MAIN-WORKSTATION")).unwrap();

    assert!(access.pair(&home, "other", &code, None).is_err());

    assert!(!access.allowed("other"));

    let mut access = Access::load(&home).unwrap();

    assert!(access.known("pc"));

    assert!(
        access
            .peers()
            .contains(&("pc".to_owned(), "MAIN-WORKSTATION".to_owned()))
    );

    access.revoke(&home, "pc").unwrap();

    assert!(!Access::load(&home).unwrap().known("pc"));

    std::fs::remove_dir_all(home).unwrap();
}
