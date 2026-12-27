use std::collections::BTreeSet;
use std::path::Path;
use std::time::{Duration, Instant};

use anyhow::{Result, ensure};
use relay_core::error::Fault;
use relay_core::storage;
use ring::rand::{SecureRandom, SystemRandom};

#[cfg(test)]
#[path = "tests/access.rs"]
mod tests;

struct Invitation {
    code:    String,
    expires: Instant,
    left:    u8,
}

pub struct Access {
    peers:  BTreeSet<String>,
    invite: Option<Invitation>,
}

impl Access {
    pub fn load(home: &Path) -> Result<Self> {

        Ok(Self {
            peers:  storage::read_or_default(&home.join("controllers.json"))?,
            invite: None,
        })
    }

    pub fn open(&mut self) -> Result<String> {

        let mut digits = [0; 8];

        SystemRandom::new()
            .fill(&mut digits)
            .map_err(|_| anyhow::anyhow!("无法创建一次性配对码"))?;

        let code = format!("{:08}", u64::from_le_bytes(digits) % 100_000_000);

        self.invite = Some(Invitation {
            code:    code.clone(),
            expires: Instant::now() + Duration::from_secs(120),
            left:    5,
        });

        Ok(code)
    }

    pub fn peers(&self) -> Vec<String> {

        self.peers.iter().cloned().collect()
    }

    pub fn close(&mut self) {

        self.invite = None;
    }

    pub fn invitation(&self) -> Option<(&str, u64, u8)> {

        let i = self.invite.as_ref()?;

        let remaining = i.expires.checked_duration_since(Instant::now())?;

        (i.left > 0).then_some((&i.code, remaining.as_secs() + 1, i.left))
    }

    pub fn known(&self, id: &str) -> bool {

        self.peers.contains(id)
    }

    pub fn allowed(&self, id: &str) -> bool {

        self.known(id)
            || self
                .invite
                .as_ref()
                .is_some_and(|i| i.left > 0 && i.expires > Instant::now())
    }

    pub fn pair(&mut self, home: &Path, id: &str, code: &str) -> Result<()> {

        let denied = || Fault::new("UNAUTHORIZED", "pair", "配对码错误、已失效或已用完");

        let invite = self.invite.as_mut().ok_or_else(denied)?;

        ensure!(invite.expires > Instant::now() && invite.left > 0, denied());

        invite.left -= 1;

        ensure!(code == invite.code, denied());

        self.invite = None;

        let mut next = self.peers.clone();

        next.insert(id.to_owned());

        storage::write(&home.join("controllers.json"), &next)?;

        self.peers = next;

        Ok(())
    }

    pub fn revoke(&mut self, home: &Path, id: &str) -> Result<()> {

        let mut next = self.peers.clone();

        next.remove(id);

        storage::write(&home.join("controllers.json"), &next)?;

        self.peers = next;

        Ok(())
    }
}
