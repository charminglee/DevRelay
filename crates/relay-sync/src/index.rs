use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{Arc, LazyLock, Mutex};
use std::time::Instant;

use anyhow::{Result, anyhow};
use rayon::{ThreadPool, ThreadPoolBuildError, ThreadPoolBuilder};
use relay_core::config::key;

use crate::Manifest;
use crate::fs::{Stamp, file_hash, probe};

// 所有项目共享线程预算，给游戏和编辑器留出计算资源。
static POOL: LazyLock<Result<ThreadPool, ThreadPoolBuildError>> = LazyLock::new(|| {

    let cpus = std::thread::available_parallelism().map_or(1, usize::from);

    ThreadPoolBuilder::new().num_threads((cpus / 2).clamp(1, 8)).build()
});

struct Record {
    stamp: Stamp,
    hash:  String,
    seen:  bool,
}

#[derive(Clone, Copy, Default)]

pub struct Counts {
    pub hashed: usize,
    pub reused: usize,
    pub full:   bool,
}

#[derive(Default)]

struct Barrier {
    full:        bool,
    invalidated: Option<Instant>,
    confirmed:   Option<(Instant, u64)>,
    manifest:    Option<(String, Arc<Manifest>)>,
    dirty:       HashSet<String>,
}

impl Barrier {
    fn changed(&mut self) {

        self.confirmed = None;

        self.invalidated = Some(Instant::now());
    }

    fn reset(&mut self) {

        self.changed();

        self.full = true;

        self.manifest = None;

        self.dirty.clear();
    }
}

#[derive(Default)]

struct State {
    entries: Mutex<HashMap<PathBuf, Record>>,
    barrier: Mutex<Barrier>,
}

/// 仅在同一会话内复用摘要。每次扫描仍检查文件可读、路径保护和文件标识。
#[derive(Clone, Default)]

pub struct Index(Arc<State>);

struct Working<'a> {
    entries: &'a mut HashMap<PathBuf, Record>,
    counts:  Counts,
}

pub(crate) struct Scan<'a>(Mutex<Working<'a>>);

impl Index {
    pub fn remember_manifest(&self, manifest: Arc<Manifest>) -> Result<String> {

        let digest = blake3::hash(&serde_json::to_vec(manifest.as_ref())?)
            .to_hex()
            .to_string();

        let mut barrier = self.0.barrier.lock().unwrap();

        if !barrier.full {

            barrier.manifest = Some((digest.clone(), manifest));
        }

        Ok(digest)
    }

    pub fn last_manifest(&self) -> Option<(String, Arc<Manifest>)> {

        self.0.barrier.lock().unwrap().manifest.clone()
    }

    pub fn mark_changed(&self) {

        self.0.barrier.lock().unwrap().changed();
    }

    pub fn mark_paths(&self, paths: &[PathBuf]) {

        const LIMIT: usize = 1024;

        let mut barrier = self.0.barrier.lock().unwrap();

        if paths.is_empty() || paths.len() > LIMIT || paths.iter().any(|p| !p.is_absolute()) {

            barrier.reset();

            return;
        }

        barrier.changed();

        if !barrier.full {

            barrier.dirty.extend(paths.iter().map(|p| key(p)));

            if barrier.dirty.len() > LIMIT {

                barrier.reset();
            }
        }
    }

    pub fn clear(&self) {

        let mut entries = self.0.entries.lock().unwrap();

        *entries = HashMap::new();

        *self.0.barrier.lock().unwrap() = Barrier::default();
    }

    pub fn invalidate(&self) {

        self.0.barrier.lock().unwrap().reset();
    }

    pub fn confirm(&self, started: Instant, batch: u64) {

        let mut barrier = self.0.barrier.lock().unwrap();

        // 扫描期间出现的变化不能被这次扫描的迟到确认覆盖。
        if batch != 0
            && !barrier.full
            && barrier.invalidated.is_none_or(|at| at < started)
            && barrier.confirmed.is_none_or(|(previous, _)| previous <= started)
        {

            barrier.confirmed = Some((started, batch));
        }
    }

    pub fn confirmed_since(&self, arrived: Instant, batch: u64) -> bool {

        self.0
            .barrier
            .lock()
            .unwrap()
            .confirmed
            .is_some_and(|(started, committed)| arrived <= started && batch == committed)
    }

    pub fn changes_confirmed(&self, batch: u64) -> bool {

        // 普通目录通知会先清除确认，因此仅能合并最后一次通知之后的成功核对。

        self.0
            .barrier
            .lock()
            .unwrap()
            .confirmed
            .is_some_and(|(_, committed)| committed == batch)
    }

    pub(crate) fn scan<T: Send>(&self, visit: impl FnOnce(&Scan<'_>) -> Result<T>+Send) -> Result<(T, Counts)> {

        let pool = POOL.as_ref().map_err(|error| anyhow!("启动同步线程失败 {error}"))?;

        let mut entries = self.0.entries.lock().unwrap();

        // 只取走本次扫描开始前的通知，扫描期间到达的变化留给下一轮复核。
        let (full, dirty) = {

            let mut barrier = self.0.barrier.lock().unwrap();

            (std::mem::take(&mut barrier.full), std::mem::take(&mut barrier.dirty))
        };

        if full {

            entries.clear();
        } else if !dirty.is_empty() {

            entries.retain(|path, _| {

                let normalized = key(path);

                let mut candidate = normalized.as_str();

                while !dirty.contains(candidate) {

                    let Some((parent, _)) = candidate.rsplit_once('/') else {

                        return true;
                    };

                    candidate = parent;
                }

                false
            });
        }

        let counts = Counts {
            full: entries.is_empty(),
            ..Counts::default()
        };

        let scan = Scan(Mutex::new(Working {
            entries: &mut entries,
            counts,
        }));

        let result = pool.install(|| visit(&scan)).inspect_err(|_| self.invalidate())?;

        let counts = scan.0.into_inner().unwrap().counts;

        entries.retain(|_, record| std::mem::take(&mut record.seen));

        Ok((result, counts))
    }
}

impl Scan<'_> {
    pub fn digest(&self, path: PathBuf, indexed: bool) -> Result<(u64, String)> {

        let (file, size, stamp) = probe(&path, indexed)?;

        if let Some(stamp) = &stamp {

            let mut state = self.0.lock().unwrap();

            if let Some(record) = state.entries.get_mut(&path)
                && &record.stamp == stamp
            {

                record.seen = true;

                let hash = record.hash.clone();

                state.counts.reused += 1;

                return Ok((size, hash));
            }
        }

        let hash = file_hash(file)?;

        let mut state = self.0.lock().unwrap();

        state.counts.hashed += 1;

        if let Some(stamp) = stamp {

            state.entries.insert(
                path,
                Record {
                    stamp,
                    hash: hash.clone(),
                    seen: true,
                },
            );
        }

        Ok((size, hash))
    }
}
