use std::fs;
use std::io::Write;
use std::os::windows::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::{Duration, Instant};

use relay_core::config::Project;
use relay_sync::{Index, Plans, Stage, plan, source};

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

#[test]

fn warm_index_detects_same_length_edits_with_restored_write_time() {

    let t = TestDir::new();

    let path = t.src.join("card.lua");

    fs::write(&path, b"before").unwrap();

    fs::write(t.src.join("other.lua"), b"stable").unwrap();

    let original = path.metadata().unwrap().modified().unwrap();

    let index = Index::default();

    let (before, cold) = index.source(&t.project).unwrap();

    assert!(cold.full);

    assert_eq!(cold.hashed, 2);

    let (_, warm) = index.clone().source(&t.project).unwrap();

    assert_eq!(warm.reused, 2);

    fs::write(&path, b"update").unwrap();

    fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(original)
        .unwrap();

    let (updated, stats) = index.source(&t.project).unwrap();

    assert_ne!(before, updated);

    assert_eq!(updated, source(&t.project).unwrap());

    assert_eq!((stats.hashed, stats.reused), (1, 1));

    let locked = fs::File::options().write(true).share_mode(0).open(&path).unwrap();

    assert!(index.source(&t.project).is_err());

    drop(locked);

    assert!(index.source(&t.project).unwrap().1.full);

    index.clone().invalidate();

    assert_eq!(index.source(&t.project).unwrap().1.hashed, 2);
}

#[test]

fn indexed_destination_reports_and_repairs_unexpected_changes() {

    let t = TestDir::new();

    for name in ["stable", "missing", "modified"] {

        fs::write(t.src.join(name), b"123").unwrap();
    }

    t.mirror().unwrap();

    let manifest = source(&t.project).unwrap();

    let index = Index::default();

    let (before, _) = index.plan(&t.project, &manifest, &t.state).unwrap();

    assert_eq!(before["test"].matched, 3);

    fs::remove_file(t.dst.join("missing")).unwrap();

    fs::write(t.dst.join("modified"), b"456").unwrap();

    fs::write(t.dst.join("extra"), b"789").unwrap();

    fs::write(t.dst.join("protected.log"), b"keep").unwrap();

    let (delta, stats) = index.plan(&t.project, &manifest, &t.state).unwrap();

    assert_eq!((stats.reused, stats.hashed), (1, 2));

    let m = &delta["test"];

    assert_eq!(
        (
            m.local_files,
            m.remote_files,
            m.matched,
            m.modified,
            m.missing,
            m.unexpected
        ),
        (3, 3, 1, 1, 1, 1)
    );

    assert_eq!(delta, plan(&t.project, &manifest, &t.state).unwrap());

    let mut stage = Stage::new(t.project.clone(), delta).unwrap();

    for _ in 0..2 {

        stage.file("test").unwrap().write_all(b"123").unwrap();
    }

    stage.commit_indexed(&manifest, &t.state, &index).unwrap();

    let (after, stats) = index.plan(&t.project, &manifest, &t.state).unwrap();

    assert!(!after["test"].changed());

    assert_eq!((stats.reused, stats.hashed), (3, 0));

    assert!(t.dst.join("protected.log").exists());
}

#[test]

fn confirmed_batch_only_covers_calls_already_queued_before_the_scan() {

    let t = TestDir::new();

    let index = Index::default();

    let started = Instant::now() - Duration::from_secs(2);

    let waiting = started - Duration::from_millis(1);

    let later = started + Duration::from_millis(1);

    assert!(!index.confirmed_since(waiting, 1));

    index.confirm(started, 1);

    assert!(index.clone().confirmed_since(waiting, 1));

    assert!(index.changes_confirmed(1));

    assert!(!index.confirmed_since(waiting, 2));

    assert!(!index.confirmed_since(later, 1));

    index.mark_changed();

    assert!(!index.changes_confirmed(1));

    assert!(!index.confirmed_since(waiting, 1));

    index.confirm(later, 2);

    assert!(!index.changes_confirmed(2));

    assert!(!index.confirmed_since(waiting, 2));

    index.invalidate();

    index.source(&t.project).unwrap();

    index.confirm(started, 1);

    assert!(!index.confirmed_since(waiting, 1));

    let fresh = Instant::now();

    index.confirm(fresh, 3);

    assert!(index.confirmed_since(waiting, 3));

    fs::remove_dir_all(&t.src).unwrap();

    assert!(index.source(&t.project).is_err());

    assert!(!index.confirmed_since(waiting, 3));
}

#[test]

fn cached_manifest_is_session_local_and_does_not_mask_target_drift() {

    let t = TestDir::new();

    fs::write(t.src.join("entry.lua"), "111").unwrap();

    t.mirror().unwrap();

    let source = Arc::new(source(&t.project).unwrap());

    let controller = Index::default();

    let node = Index::default();

    let tag = controller.remember_manifest(source.clone()).unwrap();

    assert!(node.last_manifest().is_none());

    assert_eq!(node.remember_manifest(source.clone()).unwrap(), tag);

    node.plan(&t.project, &source, &t.state).unwrap();

    fs::write(t.dst.join("entry.lua"), "222").unwrap();

    let (saved_tag, saved) = node.last_manifest().unwrap();

    assert_eq!(saved_tag, tag);

    let (plan, _) = node.plan(&t.project, &saved, &t.state).unwrap();

    assert_eq!(plan["test"].modified, 1);

    node.invalidate();

    assert!(node.last_manifest().is_none());

    assert_eq!(controller.last_manifest().unwrap().0, tag);

    controller.source(&t.project).unwrap();

    controller.confirm(Instant::now(), 1);

    controller.clear();

    assert!(controller.last_manifest().is_none());

    assert!(!controller.changes_confirmed(1));

    assert_eq!(controller.source(&t.project).unwrap().1.hashed, 1);
}

#[test]

fn dirty_paths_evict_files_and_subtrees_without_matching_sibling_prefixes() {

    let t = TestDir::new();

    fs::create_dir_all(t.src.join("ui/sub")).unwrap();

    fs::create_dir_all(t.src.join("uikit")).unwrap();

    for name in ["a.lua", "ui/b.lua", "ui/sub/c.lua", "uikit/d.lua"] {

        fs::write(t.src.join(name), b"123").unwrap();
    }

    let index = Index::default();

    let (first, _) = index.source(&t.project).unwrap();

    index.mark_paths(&[t.src.join("A.lua"), t.src.join("ui")]);

    let (second, counts) = index.source(&t.project).unwrap();

    assert_eq!(first, second);

    assert_eq!((counts.hashed, counts.reused), (3, 1));

    assert_eq!(index.source(&t.project).unwrap().1.reused, 4);

    index.mark_paths(&[]);

    assert!(index.source(&t.project).unwrap().1.full);

    index.mark_paths(&(0..1025).map(|i| t.src.join(i.to_string())).collect::<Vec<_>>());

    assert_eq!(index.source(&t.project).unwrap().1.hashed, 4);
}
