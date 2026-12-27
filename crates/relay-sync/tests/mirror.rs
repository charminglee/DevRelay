use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

use relay_core::config::Project;
use relay_sync::{Plans, Stage, plan, source};

struct TestDir {
    root:    PathBuf,
    src:     PathBuf,
    dst:     PathBuf,
    state:   PathBuf,
    project: Project,
}

impl Drop for TestDir {
    fn drop(&mut self) {

        fs::remove_dir_all(&self.root).unwrap();
    }
}

impl TestDir {
    fn new() -> Self {

        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .unwrap()
            .parent()
            .unwrap()
            .join(".tmp")
            .join(relay_core::new_id());

        let src = root.join("src");

        let dst = root.join("copy");

        let state = root.join("node");

        fs::create_dir_all(&src).unwrap();

        fs::write(
            root.join("devrelay.toml"),
            format!(
                r#"version=1
[test]
remote_workdir='{}'
[sync]
exclude=[".idea/","*.log"]
use_gitignore=true
[[mapping]]
name="test"
local="src"
remote="./"
sync=true
exclude=["**/__pycache__/"]
"#,
                dst.display()
            ),
        )
        .unwrap();

        let project = Project::load(&root, &root, "").unwrap();

        Self {
            root,
            src,
            dst,
            state,
            project,
        }
    }

    fn mirror(&self) -> anyhow::Result<Plans> {

        let manifest = source(&self.project)?;

        let plans = plan(&self.project, &manifest, &self.state)?;

        let mut stage = Stage::new(self.project.clone(), plans.clone())?;

        for entry in &plans["test"].send {

            stage.file("test")?.write_all(&fs::read(self.src.join(&entry.path))?)?;
        }

        stage.commit(&manifest, &self.state)?;

        Ok(plans)
    }
}

#[test]

fn incremental_and_type_swap() {

    let t = TestDir::new();

    fs::create_dir_all(t.src.join("空 目录/sub")).unwrap();

    fs::write(t.src.join("user.lua"), "123").unwrap();

    let plans = t.mirror().unwrap();

    assert_eq!(plans["test"].send.len(), 1);

    assert!(t.dst.join("空 目录/sub").is_dir());

    assert!(!t.mirror().unwrap()["test"].changed());

    fs::write(t.dst.join("user.lua"), "456").unwrap();

    assert_eq!(t.mirror().unwrap()["test"].send.len(), 1);

    assert_eq!(fs::read_to_string(t.dst.join("user.lua")).unwrap(), "123");

    fs::remove_file(t.src.join("user.lua")).unwrap();

    fs::create_dir(t.src.join("user.lua")).unwrap();

    fs::write(t.src.join("user.lua/inner"), "data").unwrap();

    fs::remove_dir_all(t.src.join("空 目录")).unwrap();

    fs::write(t.src.join("空 目录"), "new").unwrap();

    t.mirror().unwrap();

    assert!(t.dst.join("user.lua/inner").is_file());

    assert!(t.dst.join("空 目录").is_file());

    fs::rename(t.src.join("user.lua"), t.src.join("User.lua")).unwrap();

    t.mirror().unwrap();

    assert!(!t.mirror().unwrap()["test"].changed());
}

#[test]

fn excluded_and_gitignored_remote_files_survive() {

    let t = TestDir::new();

    fs::create_dir_all(t.dst.join("child/.idea")).unwrap();

    fs::create_dir_all(t.dst.join("git")).unwrap();

    for file in ["child/.idea/work.xml", "child/old.log", "git/ignored.ini", "remove.txt"] {

        fs::write(t.dst.join(file), "keep").unwrap();
    }

    fs::write(t.src.join(".gitignore"), "git/*.ini\r\n").unwrap();

    fs::write(t.src.join("drop.log"), "skip").unwrap();

    t.mirror().unwrap();

    assert!(!t.dst.join("remove.txt").exists());

    assert!(!t.dst.join("drop.log").exists());

    for file in ["child/.idea/work.xml", "child/old.log", "git/ignored.ini"] {

        assert_eq!(fs::read_to_string(t.dst.join(file)).unwrap(), "keep");
    }
}

#[test]

fn invalid_or_changed_source_never_clears_target() {

    let t = TestDir::new();

    fs::write(t.src.join("p"), "new").unwrap();

    fs::create_dir(&t.dst).unwrap();

    fs::write(t.dst.join("old"), "keep").unwrap();

    let tree = source(&t.project).unwrap();

    let delta = plan(&t.project, &tree, &t.state).unwrap();

    let mut stage = Stage::new(t.project.clone(), delta).unwrap();

    stage.file("test").unwrap().write_all(b"bad").unwrap();

    assert!(stage.commit(&tree, &t.state).is_err());

    fs::remove_dir_all(&t.src).unwrap();

    assert!(t.mirror().is_err());

    assert!(t.dst.join("old").is_file());

    fs::create_dir(&t.src).unwrap();

    t.mirror().unwrap();

    assert!(!t.dst.join("old").exists());
}

#[test]

fn junctions_protect_both_directions() {

    let t = TestDir::new();

    let outside = t.root.join("external");

    fs::create_dir_all(&outside).unwrap();

    fs::write(outside.join("sentinel"), "keep").unwrap();

    fs::create_dir(&t.dst).unwrap();

    let junction = |link: &Path| {

        let ok=Command::new("pwsh").args(["-NonInteractive","-NoProfile","-Command",
            "New-Item -ItemType Junction -Path $env:LINK_PATH -Target $env:LINK_TARGET -ErrorAction Stop | Out-Null"])
            .env("LINK_PATH",link).env("LINK_TARGET",&outside).status().unwrap();

        assert!(ok.success());
    };

    junction(&t.dst.join("outside"));

    junction(&t.src.join("linked"));

    fs::write(t.dst.join("Linked"), "local-only").unwrap();

    t.mirror().unwrap();

    assert!(t.dst.join("linked").is_file());

    assert!(t.dst.join("outside/sentinel").is_file());

    fs::create_dir(t.src.join("outside")).unwrap();

    fs::write(t.src.join("outside/sentinel"), "cannot leak").unwrap();

    assert!(t.mirror().is_err());

    assert_eq!(fs::read_to_string(outside.join("sentinel")).unwrap(), "keep");
}

#[test]

fn changing_destination_during_transfer_stops_commit() {

    let t = TestDir::new();

    fs::create_dir(&t.dst).unwrap();

    fs::write(t.src.join("a"), "123").unwrap();

    let tree = source(&t.project).unwrap();

    let plans = plan(&t.project, &tree, &t.state).unwrap();

    let mut stage = Stage::new(t.project.clone(), plans).unwrap();

    stage.file("test").unwrap().write_all(b"123").unwrap();

    fs::write(t.dst.join("unexpected"), "new").unwrap();

    assert!(stage.commit(&tree, &t.state).is_err());

    assert!(t.dst.join("unexpected").is_file());
}

#[test]

fn replaced_root_or_new_contents_block_delete() {

    for swap in [true, false] {

        let t = TestDir::new();

        fs::create_dir(&t.dst).unwrap();

        fs::write(t.dst.join("obsolete"), "data").unwrap();

        let tree = source(&t.project).unwrap();

        let plans = plan(&t.project, &tree, &t.state).unwrap();

        let stage = Stage::new(t.project.clone(), plans).unwrap();

        if swap {

            fs::rename(&t.dst, t.root.join("original")).unwrap();

            fs::create_dir(&t.dst).unwrap();
        }

        fs::write(t.dst.join("obsolete"), if swap { "data" } else { "new!" }).unwrap();

        assert!(stage.commit(&tree, &t.state).is_err());

        assert!(t.dst.join("obsolete").is_file());
    }
}

#[test]

fn renamed_ignored_directory_keeps_target_data() {

    let t = TestDir::new();

    fs::create_dir_all(t.src.join("Build")).unwrap();

    fs::write(t.src.join("Build/.gitignore"), "local/\r\n").unwrap();

    fs::create_dir_all(t.dst.join("build/local")).unwrap();

    fs::write(t.dst.join("build/local/key"), "keep").unwrap();

    t.mirror().unwrap();

    assert_eq!(fs::read_to_string(t.dst.join("Build/local/key")).unwrap(), "keep");
}
