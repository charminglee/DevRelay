use super::*;

#[test]

fn request_claims_are_durable_and_peer_scoped() {

    let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(relay_core::new_id());

    std::fs::create_dir_all(&dir).unwrap();

    let mut req = Request::new("run", json!({"program":"hostname"}));

    {

        let journal = Journal::open(&dir).unwrap();

        journal.claim("node1", &req).unwrap();

        journal.claim("node2", &req).unwrap();

        assert!(journal.claim("node1", &req).is_err());

        journal.complete("node1", &req, &Ok(json!({"exit_code":37}))).unwrap();
    }

    {

        let journal = Journal::open(&dir).unwrap();

        assert!(journal.claim("node1", &req).is_err());

        assert_eq!(journal.inspect("node1", &req.id).unwrap()["exit_code"], 37);

        assert_eq!(journal.inspect("node2", &req.id).unwrap()["state"], "unknown");

        req.args = json!({"program":"echo"});

        assert_eq!(
            journal
                .claim("node1", &req)
                .unwrap_err()
                .downcast::<Fault>()
                .unwrap()
                .code,
            "INVALID_ARGUMENT"
        );
    }

    std::fs::remove_dir_all(dir).unwrap();
}
