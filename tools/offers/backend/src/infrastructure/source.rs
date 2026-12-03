use crate::domain::model::{Account, Credential};
use anyhow::{bail, Context, Result};
use rusqlite::{Connection, OpenFlags};
use std::{
    path::{Path, PathBuf},
    time::Duration,
};

#[derive(Clone)]
pub struct Source {
    path: PathBuf,
    store: sentinel_accounts::Store,
}

impl Source {
    pub fn open(path: &Path) -> Result<Self> {
        let this = Self {
            path: path.canonicalize().context("source_db_missing")?,
            store: sentinel_accounts::Store::new(path),
        };
        let c = this.connection()?;
        let mut q = c.prepare("PRAGMA table_info(accounts)")?;
        let fields = q
            .query_map([], |r| Ok((r.get::<_, String>(1)?, r.get::<_, String>(2)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for (name, kind) in [
            ("id", "INTEGER"),
            ("email", "TEXT"),
            ("status", "TEXT"),
            ("access_token", "TEXT"),
        ] {
            if !fields
                .iter()
                .any(|(n, t)| n == name && t.eq_ignore_ascii_case(kind))
            {
                bail!("source_schema_incompatible: {name}");
            }
        }
        Ok(this)
    }
    pub fn key(&self) -> String {
        self.path.to_string_lossy().into_owned()
    }
    pub fn connection(&self) -> Result<Connection> {
        let c = Connection::open_with_flags(
            &self.path,
            OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX,
        )
        .context("source_db_unreadable")?;
        c.busy_timeout(Duration::from_secs(3))?;
        c.execute_batch("PRAGMA query_only=ON;")?;
        Ok(c)
    }
    pub fn accounts(&self) -> Result<Vec<Account>> {
        Ok(self
            .store
            .offer_accounts()?
            .into_iter()
            .map(|(id, email, status, has_token)| Account {
                id,
                email,
                status,
                has_token,
            })
            .collect())
    }
    pub fn credential(&self, id: i64, email: &str) -> Result<Option<Credential>> {
        Ok(self
            .store
            .access_token(id, email)?
            .map(|access_token| Credential { access_token }))
    }
    pub async fn lock(&self, id: i64) -> tokio::sync::OwnedMutexGuard<()> {
        self.store.lock(id).await
    }
}
