use std::path::Path;
use std::sync::Mutex;

use anyhow::{Result, ensure};
use relay_core::error::Fault;
use relay_core::{Request, now};
use relay_protocol::identity::fingerprint;
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};

#[cfg(test)]
#[path = "tests/journal.rs"]
mod tests;

pub struct Journal(Mutex<Connection>);

impl Journal {
    pub fn open(home: &Path) -> Result<Self> {

        let db = Connection::open(home.join("operations.db"))?;

        db.execute_batch(
            "PRAGMA journal_mode=WAL;
            CREATE TABLE IF NOT EXISTS calls(
                peer TEXT NOT NULL,id TEXT NOT NULL,epoch TEXT NOT NULL,
                digest TEXT NOT NULL,created INTEGER NOT NULL,outcome TEXT, PRIMARY KEY(peer,id)
            );
            CREATE TABLE IF NOT EXISTS projects(
                peer TEXT NOT NULL,root TEXT NOT NULL,epoch TEXT NOT NULL,
                state TEXT NOT NULL,updated INTEGER NOT NULL, PRIMARY KEY(peer,root)
            );
            UPDATE projects SET state='interrupted' WHERE state NOT IN ('closed','cleanup_failed');",
        )?;

        db.execute(
            "DELETE FROM calls WHERE created < ?1 AND epoch NOT IN
          (SELECT epoch FROM projects WHERE state <> 'closed' OR updated >= ?1)",
            [now().saturating_sub(86_400) as i64],
        )?;

        Ok(Self(Mutex::new(db)))
    }

    pub fn claim(&self, peer: &str, req: &Request) -> Result<()> {

        let digest = fingerprint(&serde_json::to_vec(req)?);

        let db = self.0.lock().unwrap();

        let rows = db.execute(
            "INSERT OR IGNORE INTO calls(peer,id,epoch,digest,created) VALUES (?1,?2,?3,?4,?5)",
            params![peer, req.id, req.epoch, digest, now() as i64],
        )?;

        if rows == 0 {

            let old: String = db.query_row(
                "SELECT digest FROM calls WHERE peer=?1 AND id=?2",
                params![peer, req.id],
                |row| row.get(0),
            )?;

            ensure!(
                old == digest,
                Fault::new("INVALID_ARGUMENT", "journal", "请求标识已被其他参数使用")
            );

            return Err(Fault::new("OUTCOME_UNKNOWN", "journal", "重复请求已阻止，请核对执行状态").into());
        }

        Ok(())
    }

    pub fn complete(&self, peer: &str, req: &Request, result: &Result<Value>) -> Result<()> {

        let summary = match result {
            Ok(v) => {

                json!({"state":"completed","exit_code":v.get("exit_code"),"batch":v.get("batch"),"duration_ms":v.get("duration_ms")})
            },
            Err(e) => {

                let fault = Fault::wrap(e, "NODE_ERROR", "node", &req.id);

                json!({"state":fault.outcome,"code":fault.code})
            },
        };

        self.0.lock().unwrap().execute(
            "UPDATE calls SET outcome=?3 WHERE peer=?1 AND id=?2",
            params![peer, req.id, summary.to_string()],
        )?;

        Ok(())
    }

    pub fn inspect(&self, peer: &str, id: &str) -> Result<Value> {

        let outcome: Option<Option<String>> = self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT outcome FROM calls WHERE peer=?1 AND id=?2",
                params![peer, id],
                |row| row.get(0),
            )
            .optional()?;

        Ok(match outcome {
            Some(Some(s)) => serde_json::from_str(&s)?,
            _ => json!({"state":"unknown"}),
        })
    }

    pub fn record(&self, peer: &str, root: &str, epoch: &str, state: &str) -> Result<()> {

        self.0.lock().unwrap().execute(
            "INSERT OR REPLACE INTO projects(peer,root,epoch,state,updated) VALUES (?1,?2,?3,?4,?5)",
            params![peer, root, epoch, state, now() as i64],
        )?;

        Ok(())
    }

    pub fn last(&self, peer: &str, root: &str) -> Result<Option<(String, String)>> {

        Ok(self
            .0
            .lock()
            .unwrap()
            .query_row(
                "SELECT epoch,state FROM projects WHERE peer=?1 AND root=?2",
                params![peer, root],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }
}
