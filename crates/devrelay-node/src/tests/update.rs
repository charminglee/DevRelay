use std::path::PathBuf;

use relay_core::new_id;

use super::*;

struct Lab {
    root:    PathBuf,
    install: PathBuf,
    home:    PathBuf,
}

impl Lab {
    fn new() -> Result<Self> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../.tmp")
            .join(format!("update-{}", new_id()));
        let install = root.join("install");
        let home = root.join("home");
        fs::create_dir_all(&install)?;
        fs::create_dir_all(&home)?;
        Ok(Self { root, install, home })
    }

    fn stage(&self, id: &str) -> Result<PathBuf> {
        let dir = self.install.join(folder(id)?);
        fs::create_dir(&dir)?;
        fs::write(dir.join("previous.exe"), b"old")?;
        fs::write(dir.join("plan.json"), b"{}")?;
        Ok(dir)
    }
}

impl Drop for Lab {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

#[test]
fn cleanup_removes_completed_update_folders_and_keeps_unrelated_entries() -> Result<()> {
    let lab = Lab::new()?;
    let first = lab.stage(&new_id())?;
    let second = lab.stage(&new_id())?;
    fs::write(second.join("restore.exe"), b"restore")?;
    let unrelated = lab.install.join(".devrelay-update-manual");
    fs::create_dir(&unrelated)?;
    fs::write(unrelated.join("keep.txt"), b"keep")?;
    let exe = lab.install.join(NAME);
    fs::write(&exe, b"node")?;
    storage::write(
        &lab.home.join("update.json"),
        &json!({"id":new_id(),"state":"succeeded"}),
    )?;

    assert!(matches!(
        cleanup_dir(&lab.install, &lab.home, &Mutex::new(false))?,
        Cleanup::Done
    ));
    assert!(!first.exists());
    assert!(!second.exists());
    assert!(unrelated.join("keep.txt").exists());
    assert!(exe.exists());
    Ok(())
}

#[test]
fn cleanup_preserves_pending_and_rollback_failed_recovery_folders() -> Result<()> {
    let lab = Lab::new()?;
    let pending_id = new_id();
    let failed_id = new_id();
    let finished_id = new_id();
    let pending_dir = lab.stage(&pending_id)?;
    let failed_dir = lab.stage(&failed_id)?;
    let finished_dir = lab.stage(&finished_id)?;
    storage::write(&lab.home.join("update.pending"), &pending_id)?;
    storage::write(
        &lab.home.join("update.json"),
        &json!({"id":failed_id,"state":"rollback_failed"}),
    )?;

    assert!(matches!(
        cleanup_dir(&lab.install, &lab.home, &Mutex::new(false))?,
        Cleanup::Done
    ));
    assert!(pending_dir.join("previous.exe").exists());
    assert!(failed_dir.join("previous.exe").exists());
    assert!(!finished_dir.exists());
    Ok(())
}

#[test]
fn cleanup_defers_while_switching_or_locked_and_refuses_nested_directories() -> Result<()> {
    let lab = Lab::new()?;
    let dir = lab.stage(&new_id())?;

    assert!(matches!(
        cleanup_dir(&lab.install, &lab.home, &Mutex::new(true))?,
        Cleanup::Done
    ));
    assert!(dir.exists());

    let gate = storage::lock(&lab.home.join("update.lock"))?;
    assert!(matches!(
        cleanup_dir(&lab.install, &lab.home, &Mutex::new(false))?,
        Cleanup::Busy(_)
    ));
    assert!(dir.exists());
    drop(gate);

    let nested = dir.join("nested");
    fs::create_dir(&nested)?;
    fs::write(nested.join("keep.txt"), b"keep")?;
    assert!(matches!(
        cleanup_dir(&lab.install, &lab.home, &Mutex::new(false))?,
        Cleanup::Busy(_)
    ));
    assert!(nested.join("keep.txt").exists());

    fs::remove_file(nested.join("keep.txt"))?;
    fs::remove_dir(&nested)?;
    assert!(matches!(
        cleanup_dir(&lab.install, &lab.home, &Mutex::new(false))?,
        Cleanup::Done
    ));
    assert!(!dir.exists());
    Ok(())
}
