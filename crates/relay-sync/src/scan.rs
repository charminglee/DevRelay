use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result, ensure};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use rayon::prelude::*;
use relay_core::config::{Mapping, Project, key, under};
use serde::{Deserialize, Serialize};

use crate::fs::{checked_name, dir_id, ntfs, open_dir, pin, plain_file, present, reparse};
use crate::index::{Counts, Index, Scan};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]

pub struct Entry {
    pub path: PathBuf,
    pub size: u64,
    pub hash: Option<String>,
}

impl Entry {
    pub fn dir(&self) -> bool {

        self.hash.is_none()
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]

pub struct Tree {
    pub id:        Option<(u32, u64)>,
    pub entries:   BTreeMap<String, Entry>,
    pub protected: BTreeSet<PathBuf>,
    pub rules:     BTreeMap<String, String>,
}

pub type Manifest = BTreeMap<String, Tree>;

struct Filter {
    layers: Vec<Gitignore>,
    nested: Vec<PathBuf>,
}

fn patterns<'a>(lines: impl IntoIterator<Item=&'a str>) -> Result<Gitignore> {

    let mut builder = GitignoreBuilder::new("");

    builder.case_insensitive(true)?;

    for line in lines {

        builder.add_line(None, line)?;
    }

    Ok(builder.build()?)
}

impl Filter {
    fn new(p: &Project, m: &Mapping) -> Result<Self> {

        let mut layers = Vec::new();

        for lines in p.excludes.iter().chain([&m.exclude]) {

            layers.push(patterns(lines.iter().map(String::as_str))?);
        }

        let mut nested = Vec::new();

        for other in &p.mapping {

            if other.name == m.name {

                continue;
            }

            nested.extend(under(&other.local, &m.local));

            nested.extend(under(&other.remote, &m.remote));
        }

        Ok(Self { layers, nested })
    }

    fn ignored(&self, path: &Path, dir: bool, git: &[(PathBuf, Gitignore)]) -> bool {

        if path.file_name().is_some_and(|s| {

            s.eq_ignore_ascii_case(".git") || s.to_string_lossy().to_ascii_lowercase().starts_with(".devrelay-stage-")
        }) || self.nested.iter().any(|p| under(path, p).is_some())
            || self.layers.iter().any(|rules| rules.matched(path, dir).is_ignore())
        {

            return true;
        }

        for (base, ignore) in git.iter().rev() {

            if let Ok(rest) = path.strip_prefix(base) {

                let rule = ignore.matched(rest, dir);

                if !rule.is_none() {

                    return rule.is_ignore();
                }
            }
        }

        false
    }
}

struct Scanner<'a> {
    root:          &'a Path,
    source:        Option<&'a Tree>,
    protected:     BTreeSet<String>,
    filter:        Filter,
    data:          Mutex<Tree>,
    use_gitignore: bool,
    indexed:       bool,
}

impl Scanner<'_> {
    fn collect(mut self, scan: &Scan<'_>) -> Result<Tree> {

        let guards = pin(self.root, false)?;

        let root = guards.last().context("不支持盘根映射")?;

        self.data.get_mut().unwrap().id = Some(dir_id(root)?);

        self.indexed = ntfs(root);

        self.visit(Path::new(""), scan, &[])?;

        Ok(self.data.into_inner().unwrap())
    }

    fn visit(&self, relative: &Path, scan: &Scan<'_>, rules: &[(PathBuf, Gitignore)]) -> Result<()> {

        let parent = self.root.join(relative);

        // 递归时祖先目录已由上层持有，当前层只需锁定新进入的目录。
        let _guard = (!relative.as_os_str().is_empty())
            .then(|| open_dir(&parent))
            .transpose()?;

        let mut git = Cow::Borrowed(rules);

        if self.use_gitignore {

            if let Some(source) = self.source {

                if let Some(lines) = source.rules.get(&key(relative)) {

                    git.to_mut().push((relative.to_owned(), patterns(lines.lines())?));
                }
            } else {

                let file = parent.join(".gitignore");

                match std::fs::symlink_metadata(&file) {
                    Ok(meta) if meta.is_file() && !reparse(&meta) => {

                        let mut text = String::new();

                        plain_file(&file)?.read_to_string(&mut text)?;

                        git.to_mut().push((relative.to_owned(), patterns(text.lines())?));

                        self.data.lock().unwrap().rules.insert(key(relative), text);
                    },
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {},
                }
            }
        }

        let items = std::fs::read_dir(&parent)
            .with_context(|| format!("枚举 {}", parent.display()))?
            .collect::<std::io::Result<Vec<_>>>()?;

        items.into_par_iter().try_for_each(|item| {

            let name = item.file_name();

            checked_name(Path::new(&name))?;

            let path = relative.join(name);

            let metadata = item.metadata()?;

            let dir = metadata.is_dir();

            let index = key(&path);

            if reparse(&metadata) || self.filter.ignored(&path, dir, &git) || self.protected.contains(&index) {

                self.data.lock().unwrap().protected.insert(path);

                return Ok(());
            }

            let (size, hash) = if dir {

                self.visit(&path, scan, &git)?;

                (0, None)
            } else {

                let (len, hash) = scan.digest(item.path(), self.indexed)?;

                (len, Some(hash))
            };

            let entry = Entry { path, size, hash };

            ensure!(
                self.data.lock().unwrap().entries.insert(index, entry).is_none(),
                "存在文件名大小写冲突"
            );

            Ok(())
        })
    }
}

pub fn source(p: &Project) -> Result<Manifest> {

    Ok(Index::default().source(p)?.0)
}

impl Index {
    pub fn source(&self, p: &Project) -> Result<(Manifest, Counts)> {

        self.scan(|scan| {

            let mut trees = BTreeMap::new();

            for m in p.mapping.iter().filter(|m| m.sync) {

                let scanner = Scanner {
                    root:          &m.local,
                    source:        None,
                    protected:     BTreeSet::new(),
                    filter:        Filter::new(p, m)?,
                    data:          Mutex::default(),
                    use_gitignore: p.use_gitignore,
                    indexed:       false,
                };

                let data = scanner
                    .collect(scan)
                    .with_context(|| format!("映射 {} 源目录 {}", m.name, m.local.display()))?;

                trees.insert(m.name.clone(), data);
            }

            Ok(trees)
        })
    }
}

pub fn destination(p: &Project, m: &Mapping, source: &Tree, scan: &Scan<'_>) -> Result<Tree> {

    if !present(&m.remote)? {

        return Ok(Tree::default());
    }

    let scanner = Scanner {
        root:          &m.remote,
        source:        Some(source),
        protected:     source.protected.iter().map(|p| key(p)).collect(),
        filter:        Filter::new(p, m)?,
        data:          Mutex::default(),
        use_gitignore: p.use_gitignore,
        indexed:       false,
    };

    scanner
        .collect(scan)
        .with_context(|| format!("映射 {} 目标目录 {}", m.name, m.remote.display()))
}
