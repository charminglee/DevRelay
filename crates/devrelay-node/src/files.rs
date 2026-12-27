use std::fs::{self, File, Metadata};
use std::io::{BufRead, BufReader, Read};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf, Prefix};
use std::time::UNIX_EPOCH;

use anyhow::{Context, Result, ensure};
use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use encoding_rs::{Encoding, UTF_8, UTF_16BE, UTF_16LE};
use globset::GlobBuilder;
use relay_core::Request;
use relay_core::config::{Project, safe_relative};
use relay_core::error::{Fault, Stage};
use serde_json::{Value, json};
use tokio_util::sync::CancellationToken;
use walkdir::WalkDir;
use windows_sys::Win32::Storage::FileSystem::{FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT};

use crate::page::Page;

mod logs;

const TEXT_MAX: usize = 256 * 1024;

const IMAGE_MAX: u64 = 8 * 1024 * 1024;

fn resolve(project: &Project, r: &Request, name: &str) -> Result<PathBuf> {

    let path = Path::new(name);

    if !path.is_absolute() {

        ensure!(
            r.args["path_origin"] != "local" && safe_relative(path),
            "远程相对路径不合法或缺少本地绝对路径"
        );

        return Ok(project.test.remote_workdir.join(path));
    }

    ensure!(
        matches!(path.components().next(),Some(Component::Prefix(p)) if matches!(p.kind(),Prefix::Disk(_)))
            && path
                .components()
                .skip(2)
                .all(|c| matches!(c,Component::Normal(s) if safe_relative(Path::new(s)))),
        "仅支持本地盘符的绝对路径"
    );

    if r.args["path_origin"] == "local" {

        return project.mapped(path).context("本地路径未命中映射");
    }

    Ok(path.to_owned())
}

fn link(m: &Metadata) -> bool {

    m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

fn info(path: &Path, m: &Metadata) -> Value {

    let kind = if link(m) {

        "link"
    } else if m.is_dir() {

        "directory"
    } else {

        "file"
    };

    let modified = m
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|t| t.as_millis());

    json!({"path":path,"name":path.file_name(),"type":kind,"link":link(m),"size":m.len(),"modified_ms":modified})
}

fn image(path: &Path, size: u64) -> Result<Value> {

    ensure!(size <= IMAGE_MAX, "图片大小 {size} 字节，超过 8 MiB，请先生成缩略图");

    let mut bytes = Vec::new();

    File::open(path)?.take(IMAGE_MAX + 1).read_to_end(&mut bytes)?;

    ensure!(bytes.len() as u64 == size, "读取期间图片大小发生变化");

    let mime = match bytes.as_slice() {
        [137, 80, 78, 71, 13, 10, 26, 10, ..] => "image/png",
        [255, 216, 255, ..] => "image/jpeg",
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => "image/gif",
        [b'R', b'I', b'F', b'F', _, _, _, _, b'W', b'E', b'B', b'P', ..] => "image/webp",
        [b'B', b'M', ..] => "image/bmp",
        _ => anyhow::bail!("不支持的图片格式"),
    };

    Ok(
        json!({"content":[{"type":"image","mimeType":mime,"data":STANDARD.encode(bytes)}],
        "structuredContent":{"path":path,"bytes":size,"mime_type":mime},"isError":false}),
    )
}

struct Lines {
    file:     BufReader<File>,
    encoding: &'static Encoding,
    buffer:   Vec<u8>,
    number:   u64,
}

impl Lines {
    fn open(path: &Path, req: &Request) -> Result<Self> {

        let file = File::options()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT)
            .open(path)?;

        let meta = file.metadata()?;

        ensure!(meta.is_file() && !link(&meta), "需要普通文件，不能进入重解析点");

        let mut file = BufReader::new(file);

        let bom = Encoding::for_bom(file.fill_buf()?);

        let encoding = if let Some(name) = req.args["encoding"].as_str() {

            Encoding::for_label(name.as_bytes()).context("不支持的文本编码")?
        } else {

            bom.map(|b| b.0).unwrap_or(UTF_8)
        };

        if let Some((detected, len)) = bom {

            ensure!(detected == encoding, "指定的编码与 BOM 不符");

            file.consume(len);
        }

        Ok(Self {
            file,
            encoding,
            buffer: vec![],
            number: 0,
        })
    }

    fn next(&mut self) -> Result<Option<String>> {

        self.buffer.clear();

        if self.encoding == UTF_16LE || self.encoding == UTF_16BE {

            let newline = if self.encoding == UTF_16LE { [10, 0] } else { [0, 10] };

            while !self.file.fill_buf()?.is_empty() && self.buffer.len() <= TEXT_MAX {

                let mut pair = [0; 2];

                self.file.read_exact(&mut pair)?;

                self.buffer.extend(pair);

                if pair == newline {

                    break;
                }
            }
        } else {

            self.file
                .by_ref()
                .take((TEXT_MAX + 1) as u64)
                .read_until(b'\n', &mut self.buffer)?;
        }

        if self.buffer.is_empty() {

            return Ok(None);
        }

        self.number += 1;

        ensure!(
            self.buffer.len() <= TEXT_MAX,
            "第 {} 行超过 256 KiB，请缩小日志单行大小",
            self.number
        );

        let line = self
            .encoding
            .decode_without_bom_handling_and_without_replacement(&self.buffer)
            .ok_or_else(|| {

                Fault::new(
                    "ENCODING",
                    "file.decode",
                    format!(
                        "第 {} 行不符合 {} 编码，请指定 encoding",
                        self.number,
                        self.encoding.name()
                    ),
                )
            })?;

        Ok(Some(line.into_owned()))
    }
}

fn check(cancel: &CancellationToken) -> Result<()> {

    ensure!(!cancel.is_cancelled(), Fault::new("CANCELLED", "file", "已取消读取"));

    Ok(())
}

fn read(path: &Path, req: &Request, cancel: &CancellationToken) -> Result<Value> {

    let start = req.args["start_line"].as_u64().unwrap_or(1);

    let count = req.args["line_count"].as_u64().unwrap_or(u32::MAX as u64);

    ensure!(start > 0 && count > 0, "起始行和行数必须大于零");

    let mut input = Lines::open(path, req)?;

    let mut text = String::new();

    let mut lines = 0;

    let mut next = None;

    loop {

        check(cancel)?;

        if lines == count {

            if !input.file.fill_buf()?.is_empty() {

                next = Some(input.number + 1);
            }

            break;
        }

        let Some(line) = input.next()? else {

            break;
        };

        if input.number < start {

            continue;
        }

        if text.len() + line.len() > TEXT_MAX {

            ensure!(lines > 0, "转换为 UTF-8 后该行超过 256 KiB");

            next = Some(input.number);

            break;
        }

        text.push_str(&line);

        lines += 1;
    }

    Ok(
        json!({"path":path,"text":text,"encoding":input.encoding.name(),"start_line":(lines>0).then_some(start),
        "end_line":(lines>0).then(||start+lines-1),"line_count":lines,"next_line":next,"truncated":next.is_some()}),
    )
}

fn snippet(line: &str, pos: usize, needle: &str) -> Value {

    let start = line.ceil_char_boundary(pos.saturating_sub(100));

    let end = line.floor_char_boundary((pos + needle.len() + 100).min(start + 1024).min(line.len()));

    json!({"text":line[start..end].trim_end_matches(['\r','\n']),"truncated":start>0||end<line.len()})
}

fn search(path: &Path, r: &Request, cancel: &CancellationToken) -> Result<Value> {

    let glob = r.args["glob"].as_str().unwrap_or("**/*");

    let matcher = GlobBuilder::new(glob)
        .case_insensitive(true)
        .literal_separator(true)
        .build()?
        .compile_matcher();

    let mut page = Page::new(r)?;

    let mut errors = Vec::new();

    let mut skipped = 0;

    let listing = r.op == "list_directory";

    let walk = WalkDir::new(path)
        .min_depth(1)
        .max_depth(if listing { 1 } else { usize::MAX })
        .follow_links(false)
        .follow_root_links(false)
        .sort_by_file_name()
        .into_iter();

    let mut walk = walk;

    'walk: while let Some(entry) = walk.next() {

        check(cancel)?;

        let entry = entry?;

        let target = entry.path();

        let m = fs::symlink_metadata(target)?;

        if link(&m) && entry.file_type().is_dir() {

            walk.skip_current_dir();
        }

        if listing {

            if !page.push(info(target, &m)) {

                break;
            }

            continue;
        }

        if link(&m) || !m.is_file() {

            continue;
        }

        let candidate = if glob.contains(['\\', '/']) {

            target.strip_prefix(path)?
        } else {

            Path::new(entry.file_name())
        };

        if !matcher.is_match(candidate) {

            continue;
        }

        if r.op == "search_files" {

            if !page.push(info(target, &m)) {

                break;
            }

            continue;
        }

        let needle = r.arg("text")?;

        let mut input = match Lines::open(target, r) {
            Ok(input) => input,
            Err(e) => {

                skipped += 1;

                if errors.len() < 10 {

                    errors.push(json!({"path":target,"message":e.to_string()}));
                }

                continue;
            },
        };

        loop {

            check(cancel)?;

            match input.next() {
                Ok(Some(line)) => {
                    if let Some(index) = line.find(needle) {

                        let mut found = snippet(&line, index, needle);

                        found["path"] = json!(target);

                        found["line"] = json!(input.number);

                        if !page.push(found) {

                            break 'walk;
                        }
                    }
                },
                Ok(None) => break,
                Err(e) => {

                    skipped += 1;

                    if errors.len() < 10 {

                        errors.push(json!({"path":target,"message":e.to_string()}));
                    }

                    break;
                },
            }
        }
    }

    let mut value = page.finish();

    value["skipped"] = json!(skipped);

    value["errors"] = json!(errors);

    Ok(value)
}

fn batch(project: &Project, req: &Request, cancel: &CancellationToken) -> Result<Value> {

    let requests = req.args["requests"].as_array().context("缺少 requests 数组")?;

    ensure!((1..=16).contains(&requests.len()), "一次允许 1 至 16 项只读操作");

    let mut results = Vec::with_capacity(requests.len());

    for item in requests {

        check(cancel)?;

        let tool = item["tool"].as_str().context("缺少 tool")?;

        ensure!(
            matches!(
                tool,
                "file_info" | "read_file" | "tail_file" | "list_directory" | "search_files" | "search_content"
            ),
            "不支持批量调用 {tool}"
        );

        let sub = Request::new(tool, item["arguments"].clone());

        results.push(match inspect(project, &sub, cancel) {
            Ok(result) => json!({"ok":true,"result":result}),
            Err(e) => json!({"ok":false,"error":Fault::wrap(&e, "FILE_ERROR", "file.read", &req.id)}),
        });
    }

    check(cancel)?;

    Ok(json!({"results":results}))
}

pub fn inspect(project: &Project, req: &Request, cancel: &CancellationToken) -> Result<Value> {

    check(cancel)?;

    match req.op.as_str() {
        "read_changes" | "wait_for_content" => {

            return logs::changes(project, req, cancel).stage("FILE_ERROR", "file.log");
        },
        "batch_read" => return batch(project, req, cancel).stage("INVALID_ARGUMENT", "file.batch"),
        _ => {},
    }

    let target = req
        .arg("path")
        .and_then(|name| resolve(project, req, name))
        .stage("INVALID_ARGUMENT", "file.path")?;

    let run = || -> Result<Value> {

        let m = fs::symlink_metadata(&target)?;

        if req.op == "file_info" {

            return Ok(info(&target, &m));
        }

        ensure!(!link(&m), "不能进入重解析点");

        match req.op.as_str() {
            "read_image" => image(&target, m.len()),
            "read_file" => read(&target, req, cancel),
            "tail_file" => logs::tail(&target, req),
            "list_directory" | "search_files" | "search_content" => {

                ensure!(m.is_dir(), "需要目录路径");

                search(&target, req, cancel)
            },
            _ => anyhow::bail!("未知文件操作 {}", req.op),
        }
    };

    run()
        .with_context(|| format!("读取 {}", target.display()))
        .stage("FILE_ERROR", "file.read")
}

#[cfg(test)]
#[path = "tests/files.rs"]
mod tests;
