use std::path::{Path, PathBuf};

use anyhow::{Context, Result, ensure};
use relay_core::config::{Project, safe_relative};
use serde_json::{Value, json};

pub fn check_path(project: &Project, options: &Value) -> Result<Value> {

    let mapping = project
        .mapping
        .iter()
        .find(|m| m.sync && options["mapping"] == m.name)
        .context("路径核验需要指定同步映射")?;

    let actual = Path::new(options["path"].as_str().context("缺少实际目录")?);

    relay_core::config::resolve(actual, None)?;

    let relative = Path::new(options["relative"].as_str().unwrap_or("."));

    ensure!(safe_relative(relative), "子目录不能越过映射根目录");

    let expected = mapping.remote.join(relative);

    // 仅解析联接并比较真实目录，始终按原映射盘点文件。
    let resolve = |path: &Path| -> Result<Option<PathBuf>> {

        match path.canonicalize() {
            Ok(dir) if dir.is_dir() => Ok(Some(dir)),
            Ok(_) => Ok(None),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
    };

    let target = resolve(&expected)?;

    let resolved = resolve(actual)?;

    let root = resolve(&mapping.remote)?;

    let same = target == resolved
        && target
            .as_ref()
            .zip(root.as_ref())
            .is_some_and(|(p, base)| p.starts_with(base));

    Ok(json!({"matches":same, "expected":expected, "actual":actual, "resolved":resolved}))
}
