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

impl Sample {
    fn project(&self) -> Project {

        serde_json::from_value(json!({
            "root": self.0, "device":"local", "test":{"remote_workdir":self.0}, "hooks":{},
            "mapping":[], "excludes":[], "use_gitignore":false
        }))
        .unwrap()
    }

    fn query(&self, op: &str, args: Value) -> Result<Value> {

        inspect(&self.project(), &Request::new(op, args), &CancellationToken::new())
    }

    fn append(&self, path: &str, data: impl AsRef<[u8]>) {

        use std::io::Write;

        File::options()
            .append(true)
            .open(self.0.join(path))
            .unwrap()
            .write_all(data.as_ref())
            .unwrap();
    }
}

#[test]

fn tail_reads_bounded_suffix_and_resumes_unfinished_line() {

    let dir = sample();

    let file = dir.0.join("a.log");

    let mut data = vec![0xFF; TEXT_MAX + 10];

    data.extend("ignored\n商店\n甲\r\n乙\r\n按钮".as_bytes());

    fs::write(&file, &data).unwrap();

    let tail = dir.query("tail_file", json!({"path":"a.log","line_count":3})).unwrap();

    assert_eq!(tail["text"], "甲\r\n乙\r\n按钮");

    assert_eq!(tail["line_count"], 3);

    assert_eq!(tail["partial"], true);

    assert_eq!(tail["truncated"], true);

    dir.append("a.log", "已点击\r\n");

    let next = dir
        .query("read_changes", json!({"paths":["a.log"],"cursor":tail["cursor"]}))
        .unwrap();

    assert_eq!(next["items"][0]["text"], "按钮已点击");

    assert_eq!(next["items"].as_array().unwrap().len(), 1);

    let latest = dir.query("tail_file", json!({"path":"a.log","line_count":1})).unwrap();

    assert_eq!(latest["text"], "按钮已点击\r\n");

    assert_eq!(latest["partial"], false);
}

#[test]

fn changes_follow_files_independently_with_filter_paging_and_rotation() {

    let dir = sample();

    let client = dir.0.join("client.log");

    let server = dir.0.join("ds.log");

    fs::write(&client, "ok\nhit1\nhit2\n").unwrap();

    fs::write(&server, "未匹配\nDS 成功\n").unwrap();

    let mut args = json!({"paths":["client.log","ds.log"],"patterns":["hit","成功"],"limit":1});

    for (text, more) in [("hit1", true), ("DS 成功", true), ("hit2", false)] {

        let page = dir.query("read_changes", args.clone()).unwrap();

        assert_eq!(page["items"][0]["text"], text);

        assert_eq!(page["truncated"], more);

        args["cursor"] = page["cursor"].clone();
    }

    let end = dir.query("read_changes", args.clone()).unwrap();

    assert_eq!(end["items"], json!([]));

    assert!(
        dir.query(
            "read_changes",
            json!({"paths":["ds.log","client.log"],"cursor":end["cursor"]})
        )
        .is_err()
    );

    fs::rename(&server, dir.0.join("old.log")).unwrap();

    fs::write(&server, "DS 成功\n").unwrap();

    fs::write(&client, "hit replacement\n").unwrap();

    args["limit"] = json!(10);

    let changed = dir.query("read_changes", args).unwrap();

    assert_eq!(changed["reset"].as_array().unwrap().len(), 2);

    assert_eq!(changed["items"].as_array().unwrap().len(), 2);

    assert!(changed["items"].as_array().unwrap().iter().all(|v| v["offset"] == 0));
}

#[test]

fn changes_preserve_partial_utf8_utf16_and_handle_truncation() {

    let dir = sample();

    let path = dir.0.join("log.txt");

    for encoded in [
        "\u{feff}新行\r\n".as_bytes().to_vec(),
        "\u{feff}新行\r\n".encode_utf16().flat_map(u16::to_le_bytes).collect(),
    ] {

        fs::write(&path, &encoded[..5]).unwrap();

        let partial = dir.query("tail_file", json!({"path":"log.txt"})).unwrap();

        assert_eq!(partial["partial"], true);

        let prior = dir
            .query("read_changes", json!({"paths":["log.txt"],"from_end":true}))
            .unwrap();

        assert_eq!(partial["cursor"], prior["cursor"]);

        let pending = dir.query("read_changes", json!({"paths":["log.txt"]})).unwrap();

        assert_eq!(pending["items"], json!([]));

        dir.append("log.txt", &encoded[5..]);

        let page = dir
            .query("read_changes", json!({"paths":["log.txt"],"cursor":pending["cursor"]}))
            .unwrap();

        assert_eq!(page["items"][0]["text"], "新行");

        let tail = dir.query("tail_file", json!({"path":"log.txt"})).unwrap();

        assert_eq!(tail["text"], "新行\r\n");

        assert_eq!(tail["line_count"], 1);

        fs::write(&path, "a\n").unwrap();

        let changed = dir
            .query("read_changes", json!({"paths":["log.txt"],"cursor":page["cursor"]}))
            .unwrap();

        assert_eq!(changed["items"][0]["text"], "a");

        assert_eq!(changed["reset"].as_array().unwrap().len(), 1);
    }
}

#[test]

fn wait_skips_history_matches_later_creation_and_reports_timeout() {

    use std::time::Duration;

    let dir = sample();

    fs::write(dir.0.join("client.log"), "existing ready\n").unwrap();

    let mut args = json!({"paths":["client.log","ds.log"],"patterns":["ready"],"from_end":true,"timeout_ms":15});

    let timeout = dir.query("wait_for_content", args.clone()).unwrap();

    assert_eq!(timeout["timed_out"], true);

    assert_eq!(timeout["missing"].as_array().unwrap().len(), 1);

    assert_eq!(timeout["items"], json!([]));

    args["cursor"] = timeout["cursor"].clone();

    args["timeout_ms"] = json!(1500);

    let ds = dir.0.join("ds.log");

    let writer = std::thread::spawn(move || {

        std::thread::sleep(Duration::from_millis(25));

        fs::write(ds, "server ready\n").unwrap();
    });

    let result = dir.query("wait_for_content", args).unwrap();

    writer.join().unwrap();

    assert_eq!(result["timed_out"], false);

    assert_eq!(result["items"][0]["text"], "server ready");

    assert_eq!(result["missing"], json!([]));
}

#[test]

fn filtered_changes_resume_across_byte_budget_without_skipping_a_row() {

    let dir = sample();

    let file = dir.0.join("large.log");

    let prefix = "a".repeat(TEXT_MAX - 4);

    fs::write(&file, format!("{prefix}\n命中1\n命中2\n")).unwrap();

    let mut args = json!({"paths":["large.log"],"patterns":["命中"]});

    let first = dir.query("read_changes", args.clone()).unwrap();

    assert_eq!(first["items"], json!([]));

    assert_eq!(first["truncated"], true);

    args["cursor"] = first["cursor"].clone();

    let second = dir.query("read_changes", args.clone()).unwrap();

    assert_eq!(second["items"][0]["offset"], TEXT_MAX - 3);

    assert_eq!(second["items"][0]["text"], "命中1");

    assert_eq!(second["items"][1]["text"], "命中2");

    assert_eq!(second["truncated"], false);

    args["cursor"] = second["cursor"].clone();

    assert_eq!(dir.query("read_changes", args).unwrap()["items"], json!([]));

    let wait = dir
        .query(
            "wait_for_content",
            json!({"paths":["large.log"],"patterns":["命中"],"timeout_ms":1500}),
        )
        .unwrap();

    assert_eq!(wait["items"], second["items"]);

    assert_eq!(wait["timed_out"], false);
}

#[test]

fn wait_cancels_and_rejects_unsafe_inputs() {

    let dir = sample();

    let request = Request::new(
        "wait_for_content",
        json!({"paths":["client.log"],"patterns":["ready"],"timeout_ms":1000}),
    );

    let cancel = CancellationToken::new();

    let signal = cancel.clone();

    let task = std::thread::spawn(move || {

        std::thread::sleep(std::time::Duration::from_millis(20));

        signal.cancel();
    });

    let err = inspect(&dir.project(), &request, &cancel).unwrap_err();

    task.join().unwrap();

    assert_eq!(err.downcast_ref::<Fault>().unwrap().code, "CANCELLED");

    assert!(dir.query("read_changes", json!({"paths":["../foo"]})).is_err());

    assert!(
        dir.query("read_changes", json!({"paths":["sample"],"cursor":"invalid"}))
            .is_err()
    );

    assert!(
        dir.query("wait_for_content", json!({"paths":["sample"],"patterns":[]}))
            .is_err()
    );
}

#[test]

fn batch_returns_independent_results_and_denies_nested_or_mutating_calls() {

    let dir = sample();

    fs::write(dir.0.join("a.txt"), "abc\nnext\n").unwrap();

    let response = dir
        .query(
            "batch_read",
            json!({"requests":[
                {"tool":"file_info","arguments":{"path":"absent"}},
                {"tool":"read_file","arguments":{"path":"a.txt","line_count":1}},
                {"tool":"search_content","arguments":{"path":".","text":"next"}},
                {"tool":"tail_file","arguments":{"path":"a.txt","line_count":1}}
            ]}),
        )
        .unwrap();

    let items = &response["results"];

    assert_eq!(items[0]["ok"], false);

    assert_eq!(items[0]["error"]["code"], "FILE_ERROR");

    assert_eq!(items[1]["result"]["text"], "abc\n");

    assert_eq!(items[2]["result"]["items"][0]["line"], 2);

    assert_eq!(items[3]["result"]["text"], "next\n");

    for tool in ["run", "call_tool", "batch_read", "read_image", "wait_for_content"] {

        assert!(
            dir.query(
                "batch_read",
                json!({"requests":[{"tool":tool,"arguments":{"path":"."}}]})
            )
            .is_err()
        );
    }
}
