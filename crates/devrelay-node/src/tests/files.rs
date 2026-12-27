use super::*;

struct Sample(PathBuf);

impl Drop for Sample {
    fn drop(&mut self) {

        fs::remove_dir_all(&self.0).unwrap();
    }
}

fn sample() -> Sample {

    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(relay_core::new_id());

    fs::create_dir_all(&path).unwrap();

    Sample(path)
}

#[test]

fn paging_and_unicode() {

    let dir = sample();

    let file = dir.0.join("u.log");

    let req = Request::new("read_file", json!({"start_line":2,"line_count":1}));

    let cancel = CancellationToken::new();

    fs::write(&file, "head\r\n中文\r\nlast").unwrap();

    let value = read(&file, &req, &cancel).unwrap();

    assert_eq!(value["text"], "中文\r\n");

    assert_eq!(value["next_line"], 3);

    let data = "\u{feff}head\r\n中文\r\nlast"
        .encode_utf16()
        .flat_map(u16::to_le_bytes)
        .collect::<Vec<_>>();

    fs::write(&file, data).unwrap();

    assert_eq!(read(&file, &req, &cancel).unwrap()["text"], "中文\r\n");

    fs::write(&file, [0xFF, 0xFE, 0x12]).unwrap();

    assert!(read(&file, &req, &cancel).is_err());
}

#[test]

fn search_tracks_bad_encoding_and_paginates() {

    let dir = sample();

    fs::write(dir.0.join("a.log"), [0x81]).unwrap();

    fs::write(dir.0.join("b.log"), "[LuaException] first\nok\n[LuaException] last\n").unwrap();

    let mut req = Request::new(
        "search_content",
        json!({"text":"[LuaException]","glob":"*.log","limit":1}),
    );

    let cancel = CancellationToken::new();

    let result = search(&dir.0, &req, &cancel).unwrap();

    assert_eq!(result["skipped"], 1);

    assert_eq!(result["items"][0]["line"], 1);

    req.args["cursor"] = result["next_cursor"].clone();

    let page = search(&dir.0, &req, &cancel).unwrap();

    assert_eq!(page["items"][0]["line"], 3);

    assert!(page["next_cursor"].is_null());
}

#[test]

fn byte_limit_never_claims_eof() {

    let dir = sample();

    let file = dir.0.join("u.log");

    fs::write(&file, "x\n".repeat(TEXT_MAX / 2 + 1)).unwrap();

    let value = read(&file, &Request::new("read_file", json!({})), &CancellationToken::new()).unwrap();

    assert_eq!(value["next_line"], TEXT_MAX / 2 + 1);

    assert_eq!(value["truncated"], true);

    assert_eq!(value["text"].as_str().unwrap().len(), TEXT_MAX);
}
