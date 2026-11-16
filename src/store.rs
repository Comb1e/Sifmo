use crate::model::*;
use anyhow::{bail, Result};
use rusqlite::{params, Connection, OptionalExtension};
use std::path::Path;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChatCursor {
    pub covered_through: i64,
    pub pending_before: Option<i64>,
    pub held_through: Option<i64>,
}
pub struct Store {
    pub db: Connection,
}
impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let db = Connection::open(path)?;
        db.busy_timeout(std::time::Duration::from_secs(10))?;
        // A newer calendar may have added columns. Opening it here must not rewrite or empty the file.
        let version: i32 = db.query_row("PRAGMA user_version", [], |row| row.get(0))?;
        if version > 1 {
            bail!("这份数据由更新的日历写入。请用该版本打开；现有日程和登录数据不会重置");
        }
        db.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;
            CREATE TABLE IF NOT EXISTS meta(key TEXT PRIMARY KEY,value TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS items(id TEXT PRIMARY KEY,scope TEXT NOT NULL,hash TEXT NOT NULL,body TEXT NOT NULL,analyzed INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS events(id TEXT PRIMARY KEY,body TEXT NOT NULL,manual INTEGER NOT NULL DEFAULT 0);
            CREATE TABLE IF NOT EXISTS source_status(scope TEXT PRIMARY KEY,state TEXT NOT NULL,message TEXT NOT NULL,updated INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS checkpoints(scope TEXT PRIMARY KEY,stamp INTEGER NOT NULL);
            CREATE TABLE IF NOT EXISTS chat_cursor(scope TEXT PRIMARY KEY,covered_through INTEGER NOT NULL,pending_before INTEGER,held_through INTEGER);
            CREATE TABLE IF NOT EXISTS accounts(provider TEXT PRIMARY KEY,body TEXT NOT NULL);
            CREATE TABLE IF NOT EXISTS attachment_cache(hash TEXT PRIMARY KEY,text TEXT NOT NULL);",
        )?;
        if version < 1 {
            db.execute_batch("PRAGMA user_version=1")?;
        }
        Ok(Self { db })
    }
    pub fn set_meta(&self, key: &str, value: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO meta VALUES(?,?)",
            params![key, value],
        )?;
        Ok(())
    }
    pub fn claim_boot(&mut self, boot: &str) -> Result<bool> {
        let tx = self.db.transaction()?;
        let previous: Option<String> = tx
            .query_row(
                "SELECT value FROM meta WHERE key='processed_boot'",
                [],
                |r| r.get(0),
            )
            .optional()?;
        if previous.as_deref() == Some(boot) {
            return Ok(false);
        }
        tx.execute(
            "INSERT OR REPLACE INTO meta VALUES('processed_boot',?)",
            [boot],
        )?;
        tx.commit()?;
        Ok(true)
    }
    pub fn enqueue(&mut self, items: &[SourceItem]) -> Result<usize> {
        let tx = self.db.transaction()?;
        let mut changed = 0;
        for item in items {
            let hash = item.fingerprint();
            changed+=tx.execute("INSERT INTO items(id,scope,hash,body,analyzed) VALUES(?,?,?,?,0)
                ON CONFLICT(id) DO UPDATE SET hash=excluded.hash,body=excluded.body,analyzed=0 WHERE items.hash<>excluded.hash",
                params![item.id,item.scope,hash,serde_json::to_string(item)?])?;
        }
        tx.commit()?;
        Ok(changed)
    }
    pub fn pending(&self) -> Result<Vec<SourceItem>> {
        let mut q = self
            .db
            .prepare("SELECT body FROM items WHERE analyzed=0 ORDER BY rowid")?;
        let bodies = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        bodies
            .into_iter()
            .map(|b| Ok(serde_json::from_str(&b)?))
            .collect()
    }
    pub fn all_items(&self) -> Result<Vec<SourceItem>> {
        let mut q = self.db.prepare("SELECT body FROM items ORDER BY rowid")?;
        let bodies = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        bodies
            .into_iter()
            .map(|b| Ok(serde_json::from_str(&b)?))
            .collect()
    }
    pub fn events(&self) -> Result<Vec<Event>> {
        let mut q = self.db.prepare("SELECT body FROM events")?;
        let bodies = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let mut events: Vec<Event> = bodies
            .into_iter()
            .map(|b| serde_json::from_str(&b))
            .collect::<std::result::Result<_, _>>()?;
        events.retain(|e| {
            !e.id.starts_with("account:Codex:")
                || e.quota_window_minutes == Some(crate::config::CODEX_WEEKLY_WINDOW_MINUTES)
        });
        events.sort_by_key(Event::sort_time);
        Ok(events)
    }
    pub fn save_event(&self, event: &Event) -> Result<()> {
        event.validate()?;
        self.db.execute(
            "INSERT OR REPLACE INTO events VALUES(?,?,?)",
            params![
                event.id,
                serde_json::to_string(event)?,
                event.manually_edited
            ],
        )?;
        Ok(())
    }
    pub fn commit_syxt(&mut self, events: &[Event]) -> Result<()> {
        let mut seen = std::collections::HashSet::new();
        for event in events {
            event.validate()?;
            if !event.id.starts_with("syxt:")
                || event.manually_edited
                || !seen.insert(event.id.clone())
            {
                bail!("思源待办标识无效");
            }
        }
        let tx = self.db.transaction()?;
        let existing: Vec<(String, i64, String)> = {
            let mut query =
                tx.prepare("SELECT id, manual, body FROM events WHERE substr(id, 1, 5) = 'syxt:'")?;
            let rows = query.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for event in events {
            tx.execute(
                "INSERT INTO events VALUES(?,?,0) ON CONFLICT(id) DO UPDATE SET body=excluded.body WHERE events.manual=0",
                params![event.id, serde_json::to_string(event)?],
            )?;
        }
        for (id, manual, body) in existing {
            if manual != 0 || events.iter().any(|event| event.id == id) {
                continue;
            }
            let mut event: Event = serde_json::from_str(&body)?;
            if event.status != "active" {
                continue;
            }
            event.status = "completed".into();
            event.manually_edited = false;
            tx.execute(
                "UPDATE events SET body=? WHERE id=? AND manual=0",
                params![serde_json::to_string(&event)?, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn commit_jwxt(&mut self, term: &str, events: &[Event]) -> Result<()> {
        if events.is_empty() {
            bail!("本学期课表是空的");
        }
        let prefix = jwxt_term_prefix(term)?;
        let mut seen = std::collections::HashSet::new();
        for event in events {
            event.validate()?;
            if event.manually_edited
                || !event.id.starts_with(&prefix)
                || !seen.insert(event.id.clone())
            {
                bail!("课表标识无效");
            }
        }
        let tx = self.db.transaction()?;
        let existing: Vec<(String, i64, String)> = {
            let mut query = tx.prepare("SELECT id, manual, body FROM events WHERE id LIKE ?1")?;
            let rows = query.query_map(params![format!("{prefix}%")], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for event in events {
            tx.execute(
                "INSERT INTO events VALUES(?,?,0) ON CONFLICT(id) DO UPDATE SET body=excluded.body WHERE events.manual=0",
                params![event.id, serde_json::to_string(event)?],
            )?;
        }
        for (id, manual, body) in existing {
            if manual != 0 || events.iter().any(|event| event.id == id) {
                continue;
            }
            let mut event: Event = serde_json::from_str(&body)?;
            if event.status != "active" {
                continue;
            }
            event.status = "completed".into();
            event.manually_edited = false;
            tx.execute(
                "UPDATE events SET body=? WHERE id=? AND manual=0",
                params![serde_json::to_string(&event)?, id],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn save_generated(&self, event: &Event) -> Result<bool> {
        event.validate()?;
        let changed = self.db.execute(
            "UPDATE events SET body=? WHERE id=? AND manual=0",
            params![serde_json::to_string(event)?, event.id],
        )?;
        Ok(changed > 0)
    }
    pub fn commit_analysis(&mut self, items: &[SourceItem], events: &[Event]) -> Result<()> {
        for e in events {
            e.validate()?;
        }
        let tx = self.db.transaction()?;
        for e in events {
            tx.execute("INSERT INTO events VALUES(?,?,0) ON CONFLICT(id) DO UPDATE SET body=excluded.body WHERE events.manual=0",params![e.id,serde_json::to_string(e)?])?;
        }
        for i in items {
            tx.execute(
                "UPDATE items SET analyzed=1 WHERE id=? AND hash=?",
                params![i.id, i.fingerprint()],
            )?;
        }
        tx.commit()?;
        Ok(())
    }
    pub fn set_checkpoint(&self, scope: &str, stamp: i64) -> Result<()> {
        self.db.execute("INSERT INTO checkpoints VALUES(?,?) ON CONFLICT(scope) DO UPDATE SET stamp=MAX(stamp,excluded.stamp)",params![scope,stamp])?;
        Ok(())
    }
    pub fn chat_cursor(&self, scope: &str) -> Result<Option<ChatCursor>> {
        Ok(self
            .db
            .query_row(
                "SELECT covered_through,pending_before,held_through FROM chat_cursor WHERE scope=?",
                [scope],
                |row| {
                    Ok(ChatCursor {
                        covered_through: row.get(0)?,
                        pending_before: row.get(1)?,
                        held_through: row.get(2)?,
                    })
                },
            )
            .optional()?)
    }
    pub fn set_chat_cursor(&self, scope: &str, cursor: &ChatCursor) -> Result<()> {
        self.db.execute(
            "INSERT INTO chat_cursor(scope,covered_through,pending_before,held_through) VALUES(?,?,?,?)
             ON CONFLICT(scope) DO UPDATE SET covered_through=excluded.covered_through,pending_before=excluded.pending_before,held_through=excluded.held_through",
            params![scope, cursor.covered_through, cursor.pending_before, cursor.held_through],
        )?;
        Ok(())
    }
    pub fn status(&self, scope: &str, state: &str, message: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO source_status VALUES(?,?,?,?)",
            params![scope, state, message, chrono::Utc::now().timestamp()],
        )?;
        Ok(())
    }
    pub fn statuses(&self) -> Result<Vec<(String, String, String)>> {
        let mut q = self
            .db
            .prepare("SELECT scope,state,message FROM source_status ORDER BY scope")?;
        let rows = q
            .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        Ok(rows)
    }
    pub fn account(&self, a: &AccountSnapshot) -> Result<()> {
        let mut a = a.clone();
        // A quota-only RPC does not revoke separately observed billing dates.
        if a.membership_date.is_none() {
            if let Some(previous) = self
                .accounts()?
                .into_iter()
                .find(|p| p.provider == a.provider && p.account == a.account)
            {
                a.membership_date = previous.membership_date;
                a.membership_kind = previous.membership_kind;
                a.period_start = previous.period_start;
            }
        }
        a.apply_reset_preference();
        self.db.execute(
            "INSERT OR REPLACE INTO accounts VALUES(?,?)",
            params![a.provider, serde_json::to_string(&a)?],
        )?;
        for e in a.events() {
            self.save_event(&e)?;
        }
        Ok(())
    }
    pub fn accounts(&self) -> Result<Vec<AccountSnapshot>> {
        let mut q = self
            .db
            .prepare("SELECT body FROM accounts ORDER BY provider")?;
        let bodies = q
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        bodies
            .into_iter()
            .map(|b| {
                let mut account: AccountSnapshot = serde_json::from_str(&b)?;
                account.apply_reset_preference();
                Ok(account)
            })
            .collect()
    }
    pub fn attachment(&self, h: &str) -> Result<Option<String>> {
        Ok(self
            .db
            .query_row("SELECT text FROM attachment_cache WHERE hash=?", [h], |r| {
                r.get(0)
            })
            .optional()?)
    }
    pub fn cache_attachment(&self, h: &str, text: &str) -> Result<()> {
        self.db.execute(
            "INSERT OR REPLACE INTO attachment_cache VALUES(?,?)",
            params![h, text],
        )?;
        Ok(())
    }
}

fn jwxt_term_prefix(term: &str) -> Result<String> {
    let parts: Vec<&str> = term.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 4
        || !parts
            .iter()
            .all(|part| part.chars().all(|ch| ch.is_ascii_digit()))
    {
        bail!("学期编号无法识别");
    }
    let start: i32 = parts[0].parse()?;
    let end: i32 = parts[1].parse()?;
    if end != start + 1 || !matches!(parts[2], "1" | "2" | "3") {
        bail!("学期编号无法识别");
    }
    Ok(format!("jwxt:{term}:"))
}
