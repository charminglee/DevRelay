use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use ignore::gitignore::{Gitignore, GitignoreBuilder};
use relay_core::config::{Mapping, Project, key, under};
use serde::{Deserialize, Serialize};

use crate::fs::{checked_name, file_hash, pin, plain_file, present, reparse};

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
    git:    Vec<(PathBuf, Gitignore)>,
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

        Ok(Self {
            layers,
            nested,
            git: Vec::new(),
        })
    }

    fn ignored(&self, path: &Path, dir: bool) -> bool {

        if path.file_name().is_some_and(|s| {

            s.eq_ignore_ascii_case(".git") || s.to_string_lossy().to_ascii_lowercase().starts_with(".devrelay-stage-")
        }) || self.nested.iter().any(|p| under(path, p).is_some())
            || self.layers.iter().any(|rules| rules.matched(path, dir).is_ignore())
        {

            return true;
        }

        for (base, ignore) in self.git.iter().rev() {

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
    data:          Tree,
    use_gitignore: bool,
}

impl Scanner<'_> {
    fn visit(&mut self, relative: &Path) -> Result<()> {

        let parent = self.root.join(relative);

        let _guards = pin(&parent, false)?;

        if relative.as_os_str().is_empty() {

            self.data.id = Some(crate::fs::dir_id(&parent)?);
        }

        let rule_count = self.filter.git.len();

        if self.use_gitignore {

            if let Some(source) = self.source {

                if let Some(lines) = source.rules.get(&key(relative)) {

                    self.filter.git.push((relative.to_owned(), patterns(lines.lines())?));
                }
            } else {

                let file = parent.join(".gitignore");

                match std::fs::symlink_metadata(&file) {
                    Ok(meta) if meta.is_file() && !reparse(&meta) => {

                        let mut text = String::new();

                        plain_file(&file)?.read_to_string(&mut text)?;

                        self.filter.git.push((relative.to_owned(), patterns(text.lines())?));

                        self.data.rules.insert(key(relative), text);
                    },
                    Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(e.into()),
                    _ => {},
                }
            }
        }

        for item in std::fs::read_dir(&parent).with_context(|| format!("枚举 {}", parent.display()))? {

            let item = item?;

            let path = relative.join(item.file_name());

            checked_name(&path)?;

            let metadata = item.metadata()?;

            let dir = metadata.is_dir();

            let index = key(&path);

            if reparse(&metadata) || self.filter.ignored(&path, dir) || self.protected.contains(&index) {

                self.data.protected.insert(path);

                continue;
            }

            let (size, hash) = if dir {

                self.visit(&path)?;

                (0, None)
            } else {

                let f = plain_file(&item.path())?;

                let len = f.metadata()?.len();

                (len, Some(file_hash(f)?))
            };

            let entry = Entry { path, size, hash };

            ensure!(self.data.entries.insert(index, entry).is_none(), "存在文件名大小写冲突");
        }

        self.filter.git.truncate(rule_count);

        Ok(())
    }
}

pub fn source(p: &Project) -> Result<Manifest> {

    let mut trees = BTreeMap::new();

    for m in p.mapping.iter().filter(|m| m.sync) {

        let mut scanner = Scanner {
            root:          &m.local,
            source:        None,
            protected:     BTreeSet::new(),
            filter:        Filter::new(p, m)?,
            data:          Tree::default(),
            use_gitignore: p.use_gitignore,
        };

        scanner
            .visit(Path::new(""))
            .with_context(|| format!("映射 {} 源目录 {}", m.name, m.local.display()))?;

        trees.insert(m.name.clone(), scanner.data);
    }

    Ok(trees)
}

pub fn destination(p: &Project, m: &Mapping, source: &Tree) -> Result<Tree> {

    let mut scanner = Scanner {
        root:          &m.remote,
        source:        Some(source),
        protected:     source.protected.iter().map(|p| key(p)).collect(),
        filter:        Filter::new(p, m)?,
        data:          Tree::default(),
        use_gitignore: p.use_gitignore,
    };

    if present(&m.remote)? {

        scanner
            .visit(Path::new(""))
            .with_context(|| format!("映射 {} 目标目录 {}", m.name, m.remote.display()))?;
    }

    Ok(scanner.data)
}
