use std::fs;
use std::path::{Path, PathBuf};

use relay_core::config::{Disconnect, Project, project_root, safe_relative, under};

struct Root(PathBuf);

impl Root {
    fn create() -> Self {

        let dir = Path::new(env!("CARGO_MANIFEST_DIR"))
            .canonicalize()
            .unwrap()
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(".tmp")
            .join(relay_core::new_id());

        fs::create_dir_all(&dir).unwrap();

        Self(dir)
    }
}

impl Drop for Root {
    fn drop(&mut self) {

        fs::remove_dir_all(&self.0).unwrap();
    }
}

#[test]

fn nested_mapping_and_override() {

    let root = Root::create();

    fs::write(
        root.0.join("config.toml"),
        "version=1\ndevice='old'\n[[mapping]]\nname='editor'\nlocal='E:/App'\nremote='D:/Old'\nsync=false\n",
    )
    .unwrap();

    fs::write(
        root.0.join("devrelay.toml"),
        r#"version = 1
device='new'
[test]
remote_workdir='D:/work'
[[mapping]]
name='editor'
local='E:/App'
remote='D:/Editor'
sync=false
[[mapping]]
name='log'
local='E:/App/Logs'
remote='D:/Logs'
sync=false
"#,
    )
    .unwrap();

    let p = Project::load(&root.0, &root.0, "").unwrap();

    assert_eq!(p.device, "new");

    assert_eq!(p.mapping.len(), 2);

    assert_eq!(p.test.disconnect_policy, Disconnect::Timeout);

    assert_eq!(p.test.idle_timeout, 1800);

    assert_eq!(p.test.disconnect_timeout, 300);

    assert_eq!(
        p.mapped(Path::new("e:/app/logs/中文.log")).unwrap(),
        Path::new("D:/Logs/中文.log")
    );

    let mut cmd = "E:/app/File name.txt".to_owned();

    p.map_arg(&mut cmd);

    assert_eq!(Path::new(&cmd), Path::new("D:/Editor/File name.txt"));

    assert!(under(Path::new("E:/Apple"), Path::new("E:/App")).is_none());

    fs::create_dir(root.0.join("src")).unwrap();

    assert_eq!(project_root(&root.0.join("src"), false).unwrap(), root.0);
}

#[test]

fn reject_unsafe_mirror_paths() {

    for path in ["", "..", "x/../../y", "x:y", "C:/disk", "x/file:stream", "end."] {

        assert!(!safe_relative(Path::new(path)), "{path}");
    }

    assert!(safe_relative(Path::new("./脚本/file.txt")));

    let root = Root::create();

    for dst in ["D:/", "../outside", "//server/share/remote"] {

        fs::write(root.0.join("devrelay.toml"),format!("version=1\n[test]\nremote_workdir='D:/work'\n[[mapping]]\nname='s'\nlocal='./src'\nremote='{dst}'\nsync=true\n")).unwrap();

        assert!(Project::load(&root.0, &root.0, "").is_err());
    }
}
