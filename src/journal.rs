//! Durable queue, per-document checkpoints and the history, in an SQLite database. It is
//! what counts for the files already processed and for interrupted runs.
use crate::engine::DocResult;
use crate::model::{ProcessedList, Task, TaskState};
use crate::{i18n, tr};
use rusqlite::{params, Connection, Result};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Mutex;

#[derive(Clone)]
pub struct Upload {
    pub id: String,
    pub name: String,
    pub config: String,
    pub keep: bool,
    pub started: bool,
}
pub struct Journal(Mutex<Connection>);
impl Journal {
    pub fn open(dir: &Path) -> Result<Self> {
        let path = dir.join("history.sqlite3");
        let c = Connection::open(&path)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
                .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
        }
        c.execute_batch("PRAGMA synchronous=FULL;
 CREATE TABLE IF NOT EXISTS uploads(id TEXT PRIMARY KEY, name TEXT, config TEXT, keep INTEGER, started INTEGER DEFAULT 0);
 CREATE TABLE IF NOT EXISTS queue(seq INTEGER PRIMARY KEY, task TEXT UNIQUE, manual INTEGER, checkpoint TEXT, pending TEXT);
 CREATE TABLE IF NOT EXISTS known(task TEXT, k TEXT, PRIMARY KEY(task,k)) WITHOUT ROWID;
 CREATE TABLE IF NOT EXISTS migrated(task TEXT PRIMARY KEY);
 CREATE TABLE IF NOT EXISTS history(id INTEGER PRIMARY KEY, stamp INTEGER DEFAULT(unixepoch()), task TEXT, label TEXT, file TEXT, status TEXT, pages INTEGER, ms INTEGER, words INTEGER, uncertain INTEGER, bytes INTEGER, detail TEXT);
 CREATE INDEX IF NOT EXISTS by_date ON history(stamp);")?;
        // SQLite's lower() only knows the letters A to Z.
        let flags = rusqlite::functions::FunctionFlags::SQLITE_UTF8 | rusqlite::functions::FunctionFlags::SQLITE_DETERMINISTIC;
        c.create_scalar_function("fold", 1, flags, |ctx| Ok(ctx.get::<Option<String>>(0)?.unwrap_or_default().to_lowercase()))?;
        Ok(Self(Mutex::new(c)))
    }
    pub fn restore(
        &self,
        lists: &mut HashMap<String, std::sync::Arc<ProcessedList>>,
        states: &mut HashMap<String, TaskState>,
        ids: &HashSet<String>,
    ) -> Result<Vec<(String, bool, usize)>> {
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction()?;
        for (id, list) in lists {
            if tx.execute("INSERT OR IGNORE INTO migrated VALUES(?)", [id])? > 0 {
                let mut st = tx.prepare("INSERT OR IGNORE INTO known VALUES(?,?)")?;
                for k in list.keys() {
                    st.execute(params![id, k])?;
                }
            }
            let mut st = tx.prepare("SELECT k FROM known WHERE task=?")?;
            let mut l = ProcessedList::default();
            for k in st.query_map([id], |r| r.get::<_, String>(0))? {
                l.insert(k?);
            }
            *list = std::sync::Arc::new(l);
        }
        let mut restored = vec![];
        {
            let mut st = tx.prepare("SELECT task,manual,checkpoint,pending FROM queue ORDER BY seq")?;
            let mut rows = st.query([])?;
            while let Some(row) = rows.next()? {
                let id: String = row.get(0)?;
                if !ids.contains(&id) {
                    continue;
                }
                let state = states.entry(id.clone()).or_default();
                if let Some(raw) = row.get::<_, Option<String>>(2)? {
                    *state = serde_json::from_str(&raw).map_err(|_| rusqlite::Error::InvalidQuery)?;
                }
                let keys: Vec<String> = serde_json::from_str(&row.get::<_, Option<String>>(3)?.unwrap_or("[]".into()))
                    .map_err(|_| rusqlite::Error::InvalidQuery)?;
                let n = keys.len();
                for k in keys {
                    let h = state.held_files.entry(k).or_default();
                    h.hold = true;
                    h.reason = tr!(
                        "Interrupted while it was being processed. Its result may already be in the output folder, please check there first.",
                        "Während der Verarbeitung unterbrochen. Das Ergebnis liegt vielleicht schon im Ausgabeordner, bitte erst dort nachsehen."
                    );
                }
                restored.push((id, row.get(1)?, n));
            }
        }
        tx.commit()?;
        Ok(restored)
    }
    /// Remember that the service is being ended on purpose, so the next start goes on by itself.
    pub fn mark_stopped(&self) -> Result<()> {
        self.0.lock().unwrap().pragma_update(None, "user_version", 1)
    }
    /// Whether the last end was on purpose. Clears the mark.
    pub fn take_stopped(&self) -> Result<bool> {
        let c = self.0.lock().unwrap();
        let v: i64 = c.pragma_query_value(None, "user_version", |r| r.get(0))?;
        if v != 0 {
            c.pragma_update(None, "user_version", 0)?;
        }
        Ok(v != 0)
    }
    pub fn queue_upload(&self, id: &str, name: &str, t: &Task, keep: bool) -> Result<()> {
        self.0.lock().unwrap().execute(
            "INSERT OR IGNORE INTO uploads(id,name,config,keep) VALUES(?,?,?,?)",
            params![id, name, json!(t.masked()).to_string(), keep],
        )?;
        Ok(())
    }
    pub fn uploads(&self) -> Result<Vec<Upload>> {
        let c = self.0.lock().unwrap();
        let mut st = c.prepare("SELECT id,name,config,keep,started FROM uploads ORDER BY rowid")?;
        let rows = st.query_map([], |r| {
            Ok(Upload { id: r.get(0)?, name: r.get(1)?, config: r.get(2)?, keep: r.get(3)?, started: r.get(4)? })
        })?;
        rows.collect()
    }
    pub fn start_upload(&self, id: &str) -> Result<()> {
        if self.0.lock().unwrap().execute("UPDATE uploads SET started=1 WHERE id=? AND started=0", [id])? != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }
    pub fn end_upload(&self, id: &str) -> Result<()> {
        self.0.lock().unwrap().execute("DELETE FROM uploads WHERE id=?", [id])?;
        Ok(())
    }
    pub fn enqueue(&self, id: &str, manual: bool) -> Result<()> {
        self.0.lock().unwrap().execute("INSERT OR IGNORE INTO queue(task,manual) VALUES(?,?)", params![id, manual])?;
        Ok(())
    }
    pub fn begin(&self, id: &str, keys: &[String], state: &TaskState) -> Result<()> {
        let n = self.0.lock().unwrap().execute(
            "UPDATE queue SET pending=?, checkpoint=? WHERE task=?",
            params![json!(keys).to_string(), json!(state).to_string(), id],
        )?;
        if n != 1 {
            return Err(rusqlite::Error::QueryReturnedNoRows);
        }
        Ok(())
    }
    pub fn finish(&self, id: &str) -> Result<()> {
        self.0.lock().unwrap().execute("DELETE FROM queue WHERE task=?", [id])?;
        Ok(())
    }
    /// The task was deleted. Its history stays.
    pub fn forget(&self, id: &str) -> Result<()> {
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction()?;
        for table in ["queue", "known", "migrated"] {
            tx.execute(&format!("DELETE FROM {table} WHERE task=?"), [id])?;
        }
        tx.commit()
    }
    pub fn record(&self, t: &Task, file: &str, r: &DocResult, ms: u64, checkpoint: Option<(&TaskState, &[String])>) -> Result<()> {
        let mut c = self.0.lock().unwrap();
        let tx = c.transaction()?;
        let status = if r.errors == 0 && r.review.is_some() {
            "review"
        } else if r.errors > 0 || r.outputs.is_empty() {
            "error"
        } else if r.warnings > 0 {
            "warning"
        } else {
            "ok"
        };
        let size: u64 = r.outputs.iter().filter_map(|p| p.metadata().ok()).map(|m| m.len()).sum();
        let detail = r.log.iter().filter(|l| i18n::is_problem(l)).cloned().collect::<Vec<_>>().join("\n");
        tx.execute(
            "INSERT INTO history(task,label,file,status,pages,ms,words,uncertain,bytes,detail) VALUES(?,?,?,?,?,?,?,?,?,?)",
            params![t.id, t.name, file, status, r.pages, ms, r.words, r.uncertain_words, size, detail],
        )?;
        if let Some((state, keys)) = checkpoint {
            for k in keys {
                tx.execute("INSERT OR IGNORE INTO known VALUES(?,?)", params![t.id, k])?;
            }
            tx.execute("UPDATE queue SET checkpoint=?,pending=NULL WHERE task=?", params![json!(state).to_string(), t.id])?;
        }
        tx.commit()
    }
    pub fn dashboard(&self, q: &str, errors: bool, offset: i64) -> Result<Value> {
        let c = self.0.lock().unwrap();
        let stats = c.query_row(
            "SELECT count(*),sum(pages),sum(status='error'),sum(ms),sum(words),sum(uncertain),sum(bytes)
             FROM history WHERE stamp>=unixepoch('now','localtime','start of day','utc')",
            [],
            |r| {
                let v = |i: usize| r.get::<_, Option<i64>>(i).map(|n| n.unwrap_or(0));
                Ok(json!({
                    "docs":v(0)?, "pages":v(1)?, "errors":v(2)?, "ms":v(3)?,
                    "words":v(4)?, "uncertain":v(5)?, "bytes":v(6)?
                }))
            },
        )?;
        let mut st = c.prepare(
            "SELECT strftime('%Y-%m-%d %H:%M:%S',stamp,'unixepoch','localtime'),label,file,status,pages,ms,words,uncertain,bytes,detail,id
             FROM history WHERE instr(fold(label||' '||file),fold(?))>0 AND (?=0 OR status='error')
             ORDER BY id DESC LIMIT 50 OFFSET ?",
        )?;
        let rows = st
            .query_map(params![q, errors, offset.max(0)], |r| {
                let s = |i: usize| r.get::<_, String>(i);
                let n = |i: usize| r.get::<_, i64>(i);
                Ok(json!({
                    "time":s(0)?, "task":s(1)?, "file":s(2)?, "status":s(3)?, "pages":n(4)?,
                    "ms":n(5)?, "words":n(6)?, "uncertain":n(7)?, "bytes":n(8)?, "detail":s(9)?, "id":n(10)?
                }))
            })?
            .collect::<Result<Vec<_>>>()?;
        Ok(json!({"today":stats,"rows":rows}))
    }
}
