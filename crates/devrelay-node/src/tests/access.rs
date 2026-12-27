use std::path::Path;

use super::Access;

#[test]

fn invitation_is_single_use_and_revocable() {

    let home = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(relay_core::new_id());

    std::fs::create_dir_all(&home).unwrap();

    let mut access = Access::load(&home).unwrap();

    assert!(!access.allowed("pc"));

    let code = access.open().unwrap();

    for _ in 0..5 {

        assert!(access.pair(&home, "pc", "x").is_err());
    }

    assert!(access.pair(&home, "pc", &code).is_err());

    let code = access.open().unwrap();

    access.pair(&home, "pc", &code).unwrap();

    assert!(access.pair(&home, "other", &code).is_err());

    assert!(!access.allowed("other"));

    let mut access = Access::load(&home).unwrap();

    assert!(access.known("pc"));

    access.revoke(&home, "pc").unwrap();

    assert!(!Access::load(&home).unwrap().known("pc"));

    std::fs::remove_dir_all(home).unwrap();
}
