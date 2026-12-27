use std::fs::File;
use std::io::{Error, ErrorKind, Read, Seek, SeekFrom};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use anyhow::{Context, Result, ensure};
use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use encoding_rs::{DecoderResult, UTF_16BE, UTF_16LE};
use relay_core::Request;
use relay_core::config::Project;
use relay_core::error::{Fault, Stage};
use ring::digest::{SHA256, digest};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use windows_sys::Win32::Storage::FileSystem::{BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle};

use super::{Lines, TEXT_MAX, check, resolve};

#[derive(Serialize, Deserialize)]

struct Position {
    id:     (u32, u64),
    offset: u64,
    anchor: String,
}

#[derive(Serialize, Deserialize)]

struct Cursor {
    paths:     Vec<PathBuf>,
    positions: Vec<Option<Position>>,
    next:      usize,
}

impl Cursor {
    fn encode(&self) -> Result<String> {

        Ok(URL_SAFE_NO_PAD.encode(serde_json::to_vec(self)?))
    }

    fn open(paths: Vec<PathBuf>, token: Option<&str>) -> Result<Self> {

        let Some(token) = token else {

            return Ok(Self {
                positions: (0..paths.len()).map(|_| None).collect(),
                paths,
                next: 0,
            });
        };

        let cursor: Self = serde_json::from_slice(&URL_SAFE_NO_PAD.decode(token)?)?;

        ensure!(
            cursor.paths == paths && cursor.positions.len() == paths.len() && cursor.next < paths.len(),
            "游标与日志路径或顺序不匹配"
        );

        Ok(cursor)
    }
}

struct Log {
    file:     File,
    id:       (u32, u64),
    start:    u64,
    end:      u64,
    encoding: &'static encoding_rs::Encoding,
    newline:  &'static [u8],
}

impl Log {
    fn open(path: &Path, req: &Request) -> Result<Self> {

        let mut lines = Lines::open(path, req)?;

        let start = lines.file.stream_position()?;

        let file = lines.file.into_inner();

        let mut info = BY_HANDLE_FILE_INFORMATION::default();

        if unsafe {

            GetFileInformationByHandle(file.as_raw_handle(), &mut info)
        } == 0
        {

            return Err(Error::last_os_error().into());
        }

        let id = (
            info.dwVolumeSerialNumber,
            u64::from(info.nFileIndexHigh) << 32 | u64::from(info.nFileIndexLow),
        );

        let end = u64::from(info.nFileSizeHigh) << 32 | u64::from(info.nFileSizeLow);

        let newline: &[u8] = if lines.encoding == UTF_16LE {

            &[10, 0]
        } else if lines.encoding == UTF_16BE {

            &[0, 10]
        } else {

            &[10]
        };

        ensure!(start <= end, "读取时日志被截断，请重试");

        Ok(Self {
            file,
            id,
            start,
            end,
            encoding: lines.encoding,
            newline,
        })
    }

    // 路径可轮换，原文件也可能被清空后迅速写回。记录游标之前少量字节的摘要。
    fn position(&mut self, offset: u64) -> Result<Position> {

        let len = offset.min(64) as usize;

        let mut buf = [0; 64];

        self.file.seek(SeekFrom::Start(offset - len as u64))?;

        self.file.read_exact(&mut buf[..len])?;

        let anchor = URL_SAFE_NO_PAD.encode(digest(&SHA256, &buf[..len]));

        Ok(Position {
            id: self.id,
            offset,
            anchor,
        })
    }

    fn matches(&mut self, pos: &Position) -> Result<bool> {

        Ok(pos.id == self.id
            && pos.offset >= self.start
            && pos.offset <= self.end
            && self.position(pos.offset)?.anchor == pos.anchor)
    }

    fn window(&mut self, start: u64) -> Result<Vec<u8>> {

        let len = (self.end - start).min((TEXT_MAX + self.newline.len()) as u64) as usize;

        self.file.seek(SeekFrom::Start(start))?;

        let mut bytes = vec![0; len];

        self.file.read_exact(&mut bytes)?;

        Ok(bytes)
    }

    fn line_ends<'a>(&'a self, bytes: &'a [u8]) -> impl DoubleEndedIterator<Item=usize>+'a {

        let width = self.newline.len();

        bytes
            .chunks_exact(width)
            .enumerate()
            .filter_map(move |(i, c)| (c == self.newline).then_some((i + 1) * width))
    }

    fn suffix(&mut self) -> Result<(u64, Vec<u8>, usize)> {

        let width = self.newline.len() as u64;

        let start = self
            .start
            .max(self.end.saturating_sub(TEXT_MAX as u64 + width).next_multiple_of(width));

        let bytes = self.window(start)?;

        let complete = self.line_ends(&bytes).next_back().unwrap_or(0);

        ensure!(bytes.len() - complete <= TEXT_MAX, "日志末行超过 256 KiB");

        Ok((start, bytes, complete))
    }

    fn decode<'a>(&self, bytes: &'a [u8], offset: u64) -> Result<std::borrow::Cow<'a, str>> {

        self.encoding
            .decode_without_bom_handling_and_without_replacement(bytes)
            .ok_or_else(|| {

                Fault::new(
                    "ENCODING",
                    "file.decode",
                    format!("偏移 {offset} 的日志不符合 {} 编码", self.encoding.name()),
                )
                .into()
            })
    }
}

pub(super) fn tail(path: &Path, req: &Request) -> Result<Value> {

    let count = req.args["line_count"].as_u64().unwrap_or(50);

    ensure!(count > 0, "行数必须大于零");

    let mut log = Log::open(path, req)?;

    let (start, bytes, complete) = log.suffix()?;

    let partial = complete < bytes.len();

    let first = match log
        .line_ends(&bytes)
        .rev()
        .filter(|end| *end < bytes.len())
        .nth((count - 1) as usize)
    {
        Some(first) => first,
        None if start == log.start => 0,
        None => log
            .line_ends(&bytes)
            .next()
            .filter(|end| *end < bytes.len())
            .context("日志末行超过 256 KiB")?,
    };

    let mut text = log.decode(&bytes[first..complete], start + first as u64)?;

    if partial {

        // 末尾可能刚写入半个字符。只展示完整字符，游标仍留在未完成行的开头。
        let mut decoder = log.encoding.new_decoder_without_bom_handling();

        let output = text.to_mut();

        output.reserve(
            decoder
                .max_utf8_buffer_length_without_replacement(bytes.len() - complete)
                .context("日志末行过长")?,
        );

        let (result, _) = decoder.decode_to_string_without_replacement(&bytes[complete..], output, false);

        ensure!(
            result == DecoderResult::InputEmpty,
            Fault::new(
                "ENCODING",
                "file.decode",
                format!("日志末行不符合 {} 编码", log.encoding.name())
            )
        );
    }

    let mut tail = text.as_ref();

    while tail.len() > TEXT_MAX {

        tail = tail
            .split_once('\n')
            .map(|(_, rest)| rest)
            .filter(|s| !s.is_empty())
            .context("转换后末行超过 256 KiB")?;
    }

    let lines = tail.lines().count();

    let truncated = first > 0 || start > log.start || text.len() != tail.len();

    let cursor = Cursor {
        paths:     vec![path.to_owned()],
        positions: vec![Some(log.position(start + complete as u64)?)],
        next:      0,
    };

    Ok(
        json!({"path":path,"text":tail,"line_count":lines,"encoding":log.encoding.name(),"partial":partial,
        "cursor":cursor.encode()?,"truncated":truncated}),
    )
}

struct Page<'a> {
    patterns: Vec<&'a str>,
    limit:    usize,
    items:    Vec<Value>,
    total:    usize,
    deadline: Option<Instant>,
}

impl Page<'_> {
    // 只消费完整行。行尾跨轮写入或 UTF-8/UTF-16 字符未写完时保持游标。
    fn scan(&mut self, path: &Path, log: &mut Log, offset: &mut u64, cancel: &CancellationToken) -> Result<bool> {

        let start = *offset;

        let data = log.window(start)?;

        let mut previous = 0;

        for end in log.line_ends(&data) {

            check(cancel)?;

            if self.deadline.is_some_and(|deadline| Instant::now() >= deadline) {

                return Ok(true);
            }

            ensure!(end - previous <= TEXT_MAX, "日志单行超过 256 KiB");

            let line = log.decode(&data[previous..end], *offset)?;

            if self.patterns.is_empty() || self.patterns.iter().any(|pattern| line.contains(pattern)) {

                ensure!(line.len() <= TEXT_MAX, "日志单行转换为 UTF-8 后超过 256 KiB");

                if self.items.len() == self.limit || self.total + line.len() > TEXT_MAX {

                    return Ok(true);
                }

                self.items
                    .push(json!({"path":path,"offset":*offset,"text":line.trim_end_matches(['\r','\n'])}));

                self.total += line.len();
            }

            *offset = start + end as u64;

            previous = end;
        }

        ensure!(data.len() - previous <= TEXT_MAX, "日志单行超过 256 KiB");

        Ok(start + (data.len() as u64) < log.end)
    }
}

pub(super) fn changes(project: &Project, req: &Request, cancel: &CancellationToken) -> Result<Value> {

    let waiting = req.op == "wait_for_content";

    let paths = req.args["paths"].as_array().context("缺少 paths")?;

    ensure!((1..=16).contains(&paths.len()), "日志文件数量必须为 1 至 16");

    let paths = paths
        .iter()
        .map(|p| resolve(project, req, p.as_str().context("日志路径无效")?))
        .collect::<Result<Vec<_>>>()
        .stage("INVALID_ARGUMENT", "file.path")?;

    let token = req.args["cursor"].as_str();

    let mut cursor = Cursor::open(paths, token).stage("INVALID_ARGUMENT", "file.cursor")?;

    let mut skip = token.is_none() && req.args["from_end"] == true;

    let patterns = req.args["patterns"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|v| v.as_str().filter(|s| !s.is_empty()).context("空匹配条件"))
        .collect::<Result<Vec<_>>>()?;

    ensure!(
        (!waiting || !patterns.is_empty()) && patterns.len() <= 32,
        "等待时需提供 1 至 32 个字面量"
    );

    let limit = req.args["limit"].as_u64().unwrap_or(100) as usize;

    ensure!((1..=500).contains(&limit), "limit 必须为 1 至 500");

    let timeout = req.args["timeout_ms"].as_u64().unwrap_or(30000);

    ensure!((1..=300000).contains(&timeout), "timeout_ms 必须为 1 至 300000");

    let deadline = Instant::now() + Duration::from_millis(timeout);

    let mut page = Page {
        patterns,
        limit,
        items: Vec::new(),
        total: 0,
        deadline: waiting.then_some(deadline),
    };

    let mut reset = Vec::new();

    loop {

        let mut truncated = false;

        let mut missing = Vec::new();

        let start = cursor.next;

        for i in 0..cursor.paths.len() {

            check(cancel)?;

            let idx = (i + start) % cursor.paths.len();

            let path = &cursor.paths[idx];

            let mut log = match Log::open(path, req) {
                Ok(log) => log,
                Err(e)
                    if e.downcast_ref::<Error>()
                        .is_some_and(|io| io.kind() == ErrorKind::NotFound) =>
                {

                    missing.push(path);

                    continue;
                },
                Err(e) => return Err(e.context(format!("读取 {}", path.display()))),
            };

            let pos = &mut cursor.positions[idx];

            if skip {

                let (suffix, _, complete) = log.suffix()?;

                *pos = Some(log.position(suffix + complete as u64)?);

                continue;
            }

            let mut offset = log.start;

            if let Some(old) = pos {

                if log.matches(old)? {

                    offset = old.offset;
                } else if !reset.contains(path) {

                    reset.push(path.to_owned());
                }
            }

            if offset < log.end && page.scan(path, &mut log, &mut offset, cancel)? {

                if !truncated {

                    cursor.next = (start + 1) % cursor.paths.len();
                }

                truncated = true;
            }

            *pos = Some(log.position(offset)?);
        }

        skip = false;

        if !waiting || !page.items.is_empty() || Instant::now() >= deadline {

            return Ok(
                json!({"items":page.items,"cursor":cursor.encode()?,"truncated":truncated,
                "timed_out":waiting&&page.items.is_empty(),"reset":reset,"missing":missing}),
            );
        }

        if !truncated {

            std::thread::sleep(Duration::from_millis(60).min(deadline.saturating_duration_since(Instant::now())));
        }
    }
}
