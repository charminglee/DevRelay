use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Component, Path, PathBuf};

use anyhow::{Context, Result, bail, ensure};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

#[derive(Default, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]

struct FileConfig {
    version: Option<u32>,
    device:  Option<String>,
    sync:    Rules,
    test:    Option<Test>,
    hooks:   Option<Hooks>,
    mapping: Vec<Mapping>,
}

#[derive(Default, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]

struct Rules {
    exclude:       Vec<String>,
    use_gitignore: Option<bool>,
}

#[derive(Clone, Debug, Deserialize, Serialize, Default)]
#[serde(deny_unknown_fields)]

pub struct Hooks {
    pub before_test: Option<PathBuf>,
    pub after_test:  Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, Deserialize, Serialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]

pub enum Disconnect {
    Immediate,
    #[default]
    Timeout,
    Keep,
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]

pub struct Test {
    pub remote_workdir:     PathBuf,
    #[serde(default)]
    pub disconnect_policy:  Disconnect,
    #[serde(default = "disconnect_time")]
    pub disconnect_timeout: u64,
    #[serde(default = "idle_time")]
    pub idle_timeout:       u64,
}

fn disconnect_time() -> u64 {

    300
}

fn idle_time() -> u64 {

    1800
}

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]

pub struct Mapping {
    pub name:    String,
    pub local:   PathBuf,
    pub remote:  PathBuf,
    pub sync:    bool,
    #[serde(default)]
    pub exclude: Vec<String>,
}

#[derive(Clone, Debug, Deserialize, Serialize)]

pub struct Project {
    pub root:          PathBuf,
    pub device:        String,
    pub test:          Test,
    pub hooks:         Hooks,
    pub mapping:       Vec<Mapping>,
    pub excludes:      Vec<Vec<String>>,
    pub use_gitignore: bool,
}

pub fn parse<T: DeserializeOwned>(path: &Path) -> Result<T> {

    let s = fs::read_to_string(path).with_context(|| format!("读取 {}", path.display()))?;

    toml::from_str(s.trim_start_matches('\u{feff}')).with_context(|| format!("解析 {}", path.display()))
}

fn load_file(file: &Path) -> Result<FileConfig> {

    let mut cfg: FileConfig = parse(file)?;

    ensure!(cfg.version == Some(1), "{} 需要 version = 1", file.display());

    let mut names = HashSet::new();

    for m in &mut cfg.mapping {

        ensure!(
            !m.name.trim().is_empty() && names.insert(m.name.to_lowercase()),
            "映射名为空或重复 {}",
            m.name
        );
    }

    Ok(cfg)
}

pub fn default_device(home: &Path) -> Result<String> {

    let config = home.join("config.toml");

    if !config.try_exists()? {

        return Ok(String::new());
    }

    Ok(load_file(&config)?.device.unwrap_or_default())
}

pub fn project_root(start: &Path, explicit: bool) -> Result<PathBuf> {

    let p = std::path::absolute(start)?;

    if explicit {

        return Ok(p);
    }

    for dir in p.ancestors() {

        if dir.join("devrelay.toml").try_exists()? {

            return Ok(dir.to_path_buf());
        }
    }

    bail!("未找到 devrelay.toml，请在项目中运行或指定 --project")
}

pub fn key(path: &Path) -> String {

    path.components()
        .map(|c| c.as_os_str().to_string_lossy().to_lowercase())
        .collect::<Vec<_>>()
        .join("/")
}

pub fn under(path: &Path, base: &Path) -> Option<PathBuf> {

    let mut path = path.components();

    for c in base.components() {

        if c.as_os_str().to_string_lossy().to_lowercase() != path.next()?.as_os_str().to_string_lossy().to_lowercase() {

            return None;
        }
    }

    Some(path.as_path().to_path_buf())
}

pub fn safe_relative(p: &Path) -> bool {

    !p.as_os_str().is_empty()
        && p.components().all(|c| match c {
            Component::Normal(s) => s.to_str().is_some_and(|s| !s.contains(':') && !s.ends_with(['.', ' '])),
            Component::CurDir => true,
            _ => false,
        })
}

pub fn resolve(p: &Path, base: Option<&Path>) -> Result<PathBuf> {

    if p.is_absolute() {

        ensure!(
            matches!(p.components().next(),Some(Component::Prefix(pref)) if matches!(pref.kind(),std::path::Prefix::Disk(_))),
            "仅支持本地盘符 {}",
            p.display()
        );

        ensure!(
            p.components()
                .skip(2)
                .all(|c| matches!(c,Component::Normal(s) if safe_relative(Path::new(s)))),
            "路径不合法 {}",
            p.display()
        );

        return Ok(p.components().collect());
    }

    ensure!(safe_relative(p), "相对路径不合法 {}", p.display());

    Ok(base
        .context("全局路径及远程工作目录必须为绝对路径")?
        .join(p)
        .components()
        .collect())
}

impl Project {
    pub fn load(home: &Path, root: &Path, device: &str) -> Result<Self> {

        let file = home.join("config.toml");

        let global = if file.try_exists()? {

            load_file(&file)?
        } else {

            FileConfig::default()
        };

        ensure!(
            global.test.is_none() && global.hooks.is_none(),
            "请将 test 和 hooks 放在项目配置中"
        );

        let local = load_file(&root.join("devrelay.toml"))?;

        let mut test = local.test.context("缺少 [test]")?;

        test.remote_workdir = resolve(&test.remote_workdir, None)?;

        ensure!(test.disconnect_timeout > 0, "disconnect_timeout 必须大于 0");

        let mut hooks = local.hooks.unwrap_or_default();

        for path in [&mut hooks.before_test, &mut hooks.after_test].into_iter().flatten() {

            *path = resolve(path, Some(&test.remote_workdir))?;
        }

        let mut table = BTreeMap::new();

        for (list, is_project) in [(global.mapping, false), (local.mapping, true)] {

            for mut m in list {

                m.local = resolve(&m.local, is_project.then_some(root))?;

                m.remote = resolve(&m.remote, is_project.then_some(&test.remote_workdir))?;

                if m.sync {

                    ensure!(
                        m.remote.parent().is_some() && m.local.parent().is_some(),
                        "不能镜像盘根目录"
                    );
                }

                table.insert(m.name.to_lowercase(), m);
            }
        }

        let mut mapping: Vec<_> = table.into_values().collect();

        mapping.sort_by_key(|m| std::cmp::Reverse(m.local.components().count()));

        for (i, a) in mapping.iter().enumerate() {

            for b in &mapping[i + 1..] {

                ensure!(key(&a.local) != key(&b.local), "映射源重复 {} 和 {}", a.name, b.name);

                if a.sync && b.sync {

                    ensure!(
                        under(&a.remote, &b.remote).is_none() && under(&b.remote, &a.remote).is_none(),
                        "镜像目标重叠 {} 和 {}",
                        a.name,
                        b.name
                    );
                }

                ensure!(
                    key(&a.remote) != key(&b.remote),
                    "映射目标重复 {} 和 {}",
                    a.name,
                    b.name
                );
            }
        }

        let device = if !device.is_empty() {

            device.into()
        } else {

            local.device.or(global.device).unwrap_or_default()
        };

        Ok(Self {
            root: root.to_path_buf(),
            device,
            test,
            hooks,
            mapping,
            excludes: vec![global.sync.exclude, local.sync.exclude],
            use_gitignore: local.sync.use_gitignore.or(global.sync.use_gitignore).unwrap_or(false),
        })
    }

    pub fn mapped(&self, path: &Path) -> Option<PathBuf> {

        self.mapping
            .iter()
            .find_map(|m| under(path, &m.local).map(|rest| m.remote.join(rest)))
    }

    pub fn map_arg(&self, arg: &mut String) {

        let path = Path::new(arg);

        if path.is_absolute()
            && !path.components().any(|c| matches!(c, Component::ParentDir))
            && let Some(target) = self.mapped(path)
        {

            *arg = target.to_string_lossy().into_owned();
        }
    }

    pub fn digest(&self) -> Result<String> {

        Ok(blake3::hash(&serde_json::to_vec(self)?).to_hex().to_string())
    }
}
