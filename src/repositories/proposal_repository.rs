//! Durable proposal state with duplicate protection (was `proposal_state.py`). Same table and file
//! (`state/proposals.sqlite3`) as the Python bot, so both can run against it during the move.
//! Every state change is a guarded UPDATE (`WHERE state = expected`), so two presses cannot both win.

use std::{
    path::Path,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::{
    error::{AppError, AppResult},
    models::proposal::{Proposal, ProposalState},
    support::{ascii_only, py_json},
};

/// A preview older than this cannot be confirmed.
pub const PREVIEW_MAX_AGE_SECS: f64 = 1800.0;

pub fn digest(text: &str) -> String {
    Sha256::digest(text.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

fn now() -> f64 {
    SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs_f64()
}

/// `json.dumps(data)` as Python stored it.
fn dumps(v: &Value) -> String {
    ascii_only(&py_json(v))
}

pub struct ProposalRepository {
    db: Connection,
}

impl From<rusqlite::Error> for AppError {
    fn from(e: rusqlite::Error) -> Self {
        AppError::Usage(format!("database: {e}"))
    }
}

impl ProposalRepository {
    pub fn open(path: &Path) -> AppResult<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(Duration::from_secs(10))?;
        db.execute(
            "CREATE TABLE IF NOT EXISTS proposals (id TEXT PRIMARY KEY, job TEXT NOT NULL, thread TEXT NOT NULL, version TEXT NOT NULL, state TEXT NOT NULL, updated REAL NOT NULL, data TEXT NOT NULL)",
            [],
        )?;
        Ok(Self { db })
    }

    /// After a restart: a submit that was running has an unknown result; a preview being built was interrupted.
    pub fn recover(&self) -> AppResult<()> {
        self.db
            .execute("UPDATE proposals SET state='unknown' WHERE state='submitting'", [])?;
        self.db
            .execute("UPDATE proposals SET state='interrupted' WHERE state='preparing'", [])?;
        Ok(())
    }

    /// A new proposal for a job, refused while another one for that job is active.
    pub fn create(&mut self, job: &str, thread: &str, version: &str, data: &Value) -> AppResult<String> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let active: Option<String> = tx
            .query_row(
                "SELECT state FROM proposals WHERE job=? AND state IN ('preparing','submitting','submitted','unknown') LIMIT 1",
                [job],
                |r| r.get(0),
            )
            .optional()?;
        if let Some(state) = active {
            return Err(AppError::Usage(format!(
                "Is job ka status {state} hai; duplicate operation roki gayi."
            )));
        }
        tx.execute(
            "UPDATE proposals SET state='superseded' WHERE job=? AND state='preview'",
            [job],
        )?;
        let key = uuid::Uuid::new_v4().simple().to_string();
        tx.execute(
            "INSERT INTO proposals VALUES (?,?,?,?,?,?,?)",
            params![
                key,
                job,
                thread,
                version,
                ProposalState::Preparing.as_str(),
                now(),
                dumps(data)
            ],
        )?;
        tx.commit()?;
        Ok(key)
    }

    fn row(r: &rusqlite::Row) -> rusqlite::Result<(String, String, String, String, String, f64, String)> {
        Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?, r.get(5)?, r.get(6)?))
    }

    pub fn get(&self, key: &str) -> AppResult<Option<Proposal>> {
        let row = self
            .db
            .query_row(
                "SELECT id, job, thread, version, state, updated, data FROM proposals WHERE id=?",
                [key],
                Self::row,
            )
            .optional()?;
        row.map(|(id, job, thread, version, state, updated, data)| {
            Ok(Proposal {
                id,
                job,
                thread,
                version,
                state: ProposalState::parse(&state).ok_or_else(|| AppError::Usage(format!("unknown proposal state {state}")))?,
                updated,
                data: serde_json::from_str(&data)?,
            })
        })
        .transpose()
    }

    pub fn latest(&self, job: &str) -> AppResult<Option<Proposal>> {
        let id: Option<String> = self
            .db
            .query_row(
                "SELECT id FROM proposals WHERE job=? ORDER BY updated DESC LIMIT 1",
                [job],
                |r| r.get(0),
            )
            .optional()?;
        match id {
            Some(id) => self.get(&id),
            None => Ok(None),
        }
    }

    /// Move `expected -> next` only if the row is still in `expected`. false = someone else moved it first.
    pub fn transition(&self, key: &str, expected: ProposalState, next: ProposalState, data: Option<&Value>) -> AppResult<bool> {
        if !expected.can_transition_to(next) {
            return Err(AppError::Usage(format!(
                "{} -> {} is not allowed",
                expected.as_str(),
                next.as_str()
            )));
        }
        let n = match data {
            None => self.db.execute(
                "UPDATE proposals SET state=?,updated=? WHERE id=? AND state=?",
                params![next.as_str(), now(), key, expected.as_str()],
            )?,
            Some(d) => self.db.execute(
                "UPDATE proposals SET state=?,updated=?,data=? WHERE id=? AND state=?",
                params![next.as_str(), now(), dumps(d), key, expected.as_str()],
            )?,
        };
        Ok(n == 1)
    }

    /// His Confirm press: the preview must belong to this thread, be unchanged and recent.
    pub fn claim(&mut self, key: &str, thread: &str, version: &str) -> AppResult<Proposal> {
        let tx = self.db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let row = tx
            .query_row(
                "SELECT id, job, thread, version, state, updated, data FROM proposals WHERE id=?",
                [key],
                Self::row,
            )
            .optional()?;
        let Some((_, _, row_thread, row_version, state, updated, _)) = row else {
            return Err(AppError::Usage(
                "Preview unavailable, cancelled, ya pehle use ho chuka hai.".into(),
            ));
        };
        if row_thread != thread || state != ProposalState::Preview.as_str() {
            return Err(AppError::Usage(
                "Preview unavailable, cancelled, ya pehle use ho chuka hai.".into(),
            ));
        }
        if row_version != version || now() - updated > PREVIEW_MAX_AGE_SECS {
            tx.execute("UPDATE proposals SET state='expired' WHERE id=?", [key])?;
            tx.commit()?; // the expiry is kept even though the press fails
            return Err(AppError::Usage(
                "Draft change hua ya preview expire ho gaya. Naya preview banayein.".into(),
            ));
        }
        tx.execute(
            "UPDATE proposals SET state='submitting',updated=? WHERE id=?",
            params![now(), key],
        )?;
        tx.commit()?;
        self.get(key)?.ok_or_else(|| AppError::Usage("proposal vanished".into()))
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use ProposalState::*;

    fn repo() -> (tempfile::TempDir, ProposalRepository) {
        let dir = tempfile::tempdir().unwrap();
        let r = ProposalRepository::open(&dir.path().join("p.sqlite3")).unwrap();
        (dir, r)
    }

    #[test]
    fn one_active_proposal_per_job() {
        let (_d, mut r) = repo();
        let a = r.create("job1", "t1", "v1", &json!({"letter": "é"})).unwrap();
        let err = r.create("job1", "t1", "v1", &json!({})).unwrap_err().to_string();
        assert_eq!(err, "Is job ka status preparing hai; duplicate operation roki gayi.");
        assert!(r.transition(&a, Preparing, Preview, None).unwrap());
        let b = r.create("job1", "t1", "v1", &json!({})).unwrap();
        assert_eq!(r.get(&a).unwrap().unwrap().state, Superseded, "the old preview is replaced");
        assert_eq!(r.latest("job1").unwrap().unwrap().id, b);
    }

    #[test]
    fn confirm_is_single_use_and_guarded() {
        let (_d, mut r) = repo();
        let a = r.create("job1", "t1", "v1", &json!({})).unwrap();
        r.transition(&a, Preparing, Preview, Some(&json!({"letter": "x"}))).unwrap();
        assert!(r.claim(&a, "other-thread", "v1").is_err());
        assert_eq!(r.claim(&a, "t1", "v1").unwrap().state, Submitting);
        assert!(r.claim(&a, "t1", "v1").is_err(), "second press refused");
        assert!(
            !r.transition(&a, Preview, Cancelled, None).unwrap(),
            "stale expected state loses"
        );
        assert!(r.transition(&a, Submitting, Submitted, None).is_ok_and(|ok| ok));
        assert!(r.transition(&a, Submitted, Preview, None).is_err(), "no going back");
    }

    #[test]
    fn a_changed_draft_expires_the_preview() {
        let (_d, mut r) = repo();
        let a = r.create("job1", "t1", "v1", &json!({})).unwrap();
        r.transition(&a, Preparing, Preview, None).unwrap();
        assert!(
            r.claim(&a, "t1", "v2")
                .unwrap_err()
                .to_string()
                .starts_with("Draft change hua")
        );
        assert_eq!(r.get(&a).unwrap().unwrap().state, Expired);
    }

    #[test]
    fn recover_after_restart() {
        let (_d, mut r) = repo();
        let a = r.create("job1", "t1", "v1", &json!({})).unwrap();
        r.recover().unwrap();
        assert_eq!(r.get(&a).unwrap().unwrap().state, Interrupted);
        assert_eq!(
            digest("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
}
