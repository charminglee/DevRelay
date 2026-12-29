mod fs;
mod index;
mod scan;
mod stage;
pub mod transfer;

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
pub use fs::{pin, read_source};
pub use index::{Counts, Index};
use relay_core::config::{Project, key, under};
pub use scan::{Entry, Manifest, Tree, source};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
pub use stage::Stage;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]

pub struct Plan {
    pub create_root:  bool,
    target_digest:    String,
    pub dirs:         Vec<PathBuf>,
    pub send:         Vec<Entry>,
    pub remove:       Vec<PathBuf>,
    pub rename:       Vec<(PathBuf, PathBuf)>,
    pub protected:    BTreeSet<PathBuf>,
    #[serde(default)]
    pub local_files:  usize,
    #[serde(default)]
    pub remote_files: usize,
    #[serde(default)]
    pub matched:      usize,
    #[serde(default)]
    pub missing:      usize,
    #[serde(default)]
    pub modified:     usize,
    #[serde(default)]
    pub unexpected:   usize,
}

pub type Plans = BTreeMap<String, Plan>;

impl Plan {
    pub fn changed(&self) -> bool {
        self.create_root
            || !self.send.is_empty()
            || !self.remove.is_empty()
            || !self.dirs.is_empty()
            || !self.rename.is_empty()
    }

    fn compare(source: &Tree, dest: &Tree) -> Result<Self> {
        let mut plan = Self {
            target_digest: blake3::hash(&serde_json::to_vec(dest)?).to_hex().to_string(),
            local_files: source.entries.values().filter(|e| !e.dir()).count(),
            remote_files: dest.entries.values().filter(|e| !e.dir()).count(),
            ..Self::default()
        };

        plan.protected.extend(source.protected.iter().cloned());

        plan.protected.extend(dest.protected.iter().cloned());

        // 目标扫描已逐项检查名称和类型。无保护项且清单完全相同时无需再生成逐项差异。
        if plan.protected.is_empty() && source.entries == dest.entries {
            plan.matched = plan.local_files;

            return Ok(plan);
        }

        let protected: BTreeSet<_> = plan.protected.iter().map(|p| key(p)).collect();

        for (index, entry) in &source.entries {
            fs::checked_name(&entry.path)?;

            ensure!(index == &key(&entry.path), "清单路径不一致");

            ensure!(
                protected.is_empty() || !entry.path.ancestors().any(|p| protected.contains(&key(p))),
                "目标为链接或保护目录，无法覆盖 {}",
                entry.path.display()
            );

            let old = dest.entries.get(index);

            if let Some(before) = old
                && before.dir() == entry.dir()
            {
                if before.path.file_name() != entry.path.file_name() {
                    plan.rename.push((before.path.clone(), entry.path.clone()));
                }

                if before.hash == entry.hash && before.size == entry.size {
                    if !entry.dir() {
                        plan.matched += 1;
                    }

                    continue;
                }
            }

            if entry.dir() {
                plan.dirs.push(entry.path.clone());
            } else {
                plan.send.push(entry.clone());

                if old.is_some_and(|e| !e.dir()) {
                    plan.modified += 1;
                } else {
                    plan.missing += 1;
                }
            }
        }

        for (index, before) in &dest.entries {
            let after = source.entries.get(index);

            if after.is_some_and(|e| e.dir() == before.dir()) {
                continue;
            }

            if before.dir() && plan.protected.iter().any(|p| under(p, &before.path).is_some()) {
                ensure!(after.is_none(), "不能替换含保护文件的目录 {}", before.path.display());

                continue;
            }

            plan.remove.push(before.path.clone());

            if !before.dir() {
                plan.unexpected += 1;
            }
        }

        plan.remove.sort_by_key(|p| std::cmp::Reverse(p.components().count()));

        plan.dirs.sort_by_key(|p| p.components().count());

        plan.rename
            .sort_by_key(|(p, _)| std::cmp::Reverse(p.components().count()));

        Ok(plan)
    }
}

pub fn prepare_workdir(project: &Project, state: &Path) -> Result<()> {
    for m in project.mapping.iter().filter(|m| m.sync) {
        fs::check_target(&m.remote, state)?;

        fs::present(&m.remote)?;
    }

    fs::pin(&project.test.remote_workdir, true)?;

    Ok(())
}

pub fn plan(p: &Project, manifest: &Manifest, state: &Path) -> Result<Plans> {
    Ok(Index::default().plan(p, manifest, state)?.0)
}

impl Index {
    pub fn plan(&self, p: &Project, manifest: &Manifest, state: &Path) -> Result<(Plans, Counts)> {
        self.scan(|scan| {
            let mut plans = BTreeMap::new();

            for m in p.mapping.iter().filter(|m| m.sync) {
                fs::check_target(&m.remote, state)?;

                let source = manifest.get(&m.name).context("清单缺少映射")?;

                ensure!(source.id.is_some(), "缺少源目录标识，拒绝同步");

                let dest = scan::destination(p, m, source, scan)?;

                let mut plan = Plan::compare(source, &dest)?;

                plan.create_root = dest.id.is_none();

                plans.insert(m.name.clone(), plan);
            }

            Ok(plans)
        })
    }
}

pub fn summary(plans: &Plans, preview: bool) -> Value {
    let bytes: u64 = plans.values().flat_map(|p| p.send.iter().map(|e| e.size)).sum();

    let mut result = json!({
        "changed":plans.values().any(Plan::changed),
        "files":plans.values().map(|p|p.send.len()).sum::<usize>(),
        "directories":plans.values().map(|p|p.dirs.len()+usize::from(p.create_root)).sum::<usize>(),
        "deletions":plans.values().map(|p|p.remove.len()).sum::<usize>(),
        "renames":plans.values().map(|p|p.rename.len()).sum::<usize>(),
        "protected":plans.values().map(|p|p.protected.len()).sum::<usize>(),
        "bytes":bytes,"dry_run":preview
    });

    if preview {
        result["plans"] = json!(plans);
    }

    result
}
