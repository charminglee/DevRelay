use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use relay_core::config::{Project, key, under};
use relay_core::new_id;

use crate::fs::{checked_name, file_hash, pin, plain_file, reparse};
use crate::{Counts, Index, Manifest, Plan, Plans};

struct Area {
    dir:   PathBuf,
    files: Vec<PathBuf>,
    pins:  Vec<File>,
}

impl Drop for Area {
    fn drop(&mut self) {

        for path in &self.files {

            let _ = fs::remove_file(path);
        }

        self.pins.clear();

        let _ = fs::remove_dir(&self.dir);
    }
}

pub struct Stage {
    areas:   BTreeMap<String, Area>,
    project: Project,
    plans:   Plans,
}

impl Stage {
    pub fn new(project: Project, plans: Plans) -> Result<Self> {

        let mut areas = BTreeMap::new();

        for m in project.mapping.iter().filter(|m| m.sync) {

            let delta = plans.get(&m.name).context("缺少映射计划")?;

            if delta.send.is_empty() {

                continue;
            }

            let parent = m.remote.parent().context("无效目标")?;

            let _guard = pin(parent, true)?;

            let dir = parent.join(format!(".devrelay-stage-{}", new_id()));

            fs::create_dir(&dir)?;

            let pins = pin(&dir, false)?;

            areas.insert(
                m.name.clone(),
                Area {
                    dir,
                    files: Vec::new(),
                    pins,
                },
            );
        }

        Ok(Self { areas, project, plans })
    }

    pub fn file(&mut self, name: &str) -> Result<File> {

        let area = self.areas.get_mut(name).context("未知暂存区")?;

        let path = area.dir.join(area.files.len().to_string());

        let f = File::create_new(&path)?;

        area.files.push(path);

        Ok(f)
    }

    pub fn commit(self, source: &Manifest, state: &Path) -> Result<()> {

        self.commit_indexed(source, state, &Index::default()).map(|_| ())
    }

    pub fn commit_indexed(self, source: &Manifest, state: &Path, index: &Index) -> Result<Counts> {

        for (name, area) in &self.areas {

            let send = &self.plans[name].send;

            ensure!(send.len() == area.files.len(), "文件数不一致");

            for (entry, path) in send.iter().zip(&area.files) {

                let f = plain_file(path)?;

                ensure!(
                    f.metadata()?.len() == entry.size && Some(file_hash(f)?) == entry.hash,
                    "暂存内容与源不符 {}",
                    entry.path.display()
                );
            }
        }

        let mut guards = Vec::new();

        for mapping in self.project.mapping.iter().filter(|m| m.sync) {

            if !self.plans[&mapping.name].create_root {

                guards.push(pin(&mapping.remote, false)?);
            }
        }

        let (before, mut counts) = index.plan(&self.project, source, state)?;

        ensure!(before == self.plans, "目标在传输期间发生变化，请重新同步");

        for m in self.project.mapping.iter().filter(|m| m.sync) {

            let delta = &self.plans[&m.name];

            if !delta.changed() {

                continue;
            }

            let files = self.areas.get(&m.name).map(|a| a.files.as_slice()).unwrap_or_default();

            apply(&m.remote, delta, files).with_context(|| format!("提交映射 {}", m.name))?;
        }

        let (after, recheck) = index.plan(&self.project, source, state)?;

        ensure!(
            !after.values().any(Plan::changed),
            "目标落盘校验失败，请重新核对文件占用"
        );

        counts.hashed += recheck.hashed;

        counts.reused += recheck.reused;

        Ok(counts)
    }
}

fn remove(root: &Path, relative: &Path) -> Result<()> {

    checked_name(relative)?;

    let target = root.join(relative);

    let _guards = pin(target.parent().context("缺少父目录")?, false)?;

    let metadata = fs::symlink_metadata(&target)?;

    ensure!(!reparse(&metadata), "删除前检测到链接 {}", target.display());

    if metadata.is_dir() {

        fs::remove_dir(&target)
    } else {

        fs::remove_file(&target)
    }
    .with_context(|| format!("删除 {}", target.display()))
}

fn apply(root: &Path, delta: &Plan, files: &[PathBuf]) -> Result<()> {

    let _root = pin(root, true)?;

    for (from, to) in &delta.rename {

        let src = root.join(from);

        let _parent = pin(src.parent().context("缺少父目录")?, false)?;

        ensure!(!reparse(&fs::symlink_metadata(&src)?), "改名前检测到链接");

        fs::rename(&src, root.join(to))?;
    }

    // 类型互换需要先腾出相同路径，其余删除留在写入之后。
    let (first, last): (Vec<_>, Vec<_>) = delta.remove.iter().partition(|path| {

        delta.dirs.iter().any(|dir| key(dir) == key(path)) || delta.send.iter().any(|e| under(path, &e.path).is_some())
    });

    for path in first {

        remove(root, path)?;
    }

    for dir in &delta.dirs {

        checked_name(dir)?;

        pin(&root.join(dir), true)?;
    }

    for (entry, file) in delta.send.iter().zip(files) {

        checked_name(&entry.path)?;

        let target = root.join(&entry.path);

        let _parent = pin(target.parent().context("缺少父目录")?, false)?;

        match fs::symlink_metadata(&target) {
            Ok(m) => ensure!(m.is_file() && !reparse(&m), "拒绝覆盖非普通文件 {}", target.display()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {},
            Err(e) => return Err(e.into()),
        }

        fs::rename(file, &target).with_context(|| format!("写入 {}", target.display()))?;
    }

    for path in last {

        remove(root, path)?;
    }

    Ok(())
}
