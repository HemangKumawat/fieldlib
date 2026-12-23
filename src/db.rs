use crate::model;
use anyhow::{Context, Result, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};

pub struct Library {
    pub root: PathBuf,
    pub conn: Connection,
}
impl Library {
    pub fn transaction(&self) -> Result<rusqlite::Transaction<'_>> {
        Ok(rusqlite::Transaction::new_unchecked(
            &self.conn,
            rusqlite::TransactionBehavior::Immediate,
        )?)
    }
    pub fn open(root: &Path) -> Result<Self> {
        ensure!(root.is_absolute(), "library root must be an absolute path");
        ensure!(
            root.components()
                .all(|p| !matches!(p, std::path::Component::ParentDir)),
            "root cannot contain .."
        );
        std::fs::create_dir_all(root)?;
        let conn = Connection::open(root.join("library.db"))?;
        conn.busy_timeout(std::time::Duration::from_secs(10))?;
        conn.execute_batch(include_str!("schema.sql"))?;
        Ok(Self {
            root: root.into(),
            conn,
        })
    }
    pub fn setting(&self, key: &str) -> Result<Option<String>> {
        Ok(self
            .conn
            .query_row("SELECT value FROM settings WHERE key=?", [key], |r| {
                r.get(0)
            })
            .optional()?)
    }
    pub fn set(&self, key: &str, value: &str) -> Result<()> {
        self.conn.execute(
            "INSERT INTO settings VALUES(?1,?2) ON CONFLICT(key) DO UPDATE SET value=?2",
            params![key, value],
        )?;
        Ok(())
    }
    pub fn resolve(&self, identifier: &str) -> Result<String> {
        let id = model::work_id(identifier).ok();
        let d = model::doi(identifier).ok();
        ensure!(
            id.is_some() || d.is_some(),
            "expected a DOI or OpenAlex W id"
        );
        self.conn
            .query_row(
                "SELECT id FROM works WHERE id=?1 OR doi=?2 UNION SELECT work FROM aliases WHERE alias=?1",
                params![id, d],
                |r| r.get(0),
            )
            .optional()?
            .context("paper is not in this library")
    }
    pub fn store_work(&self, work: &Value, depth: u8, rule: &str) -> Result<bool> {
        let source_id = model::work_id(work["id"].as_str().context("work missing id")?)?;
        let title = work["title"].as_str().unwrap_or("");
        ensure!(!title.trim().is_empty(), "work missing title");
        let d = match work["doi"].as_str().map(model::doi).transpose() {
            Ok(d) => d,
            Err(error) => {
                self.set(
                    &format!("invalid-doi:{source_id}"),
                    &work["doi"].to_string(),
                )?;
                eprintln!(
                    "OpenAlex {source_id}: rejected invalid DOI ({error}); retained by work id"
                );
                None
            }
        };
        // OpenAlex can return multiple W ids for one DOI. Keep one paper and
        // preserve the other id as an alias so citation paths still connect.
        let id: String = self
            .conn
            .query_row(
                "SELECT id FROM works WHERE doi=?1 UNION SELECT work FROM aliases WHERE alias=?2",
                params![d, source_id],
                |r| r.get(0),
            )
            .optional()?
            .unwrap_or_else(|| source_id.clone());
        let abstract_ = model::abstract_text(&work["abstract_inverted_index"]);
        let is_new =
            self.conn
                .query_row("SELECT count(*)=0 FROM works WHERE id=?", [&id], |r| {
                    r.get(0)
                })?;
        self.conn.execute(
            "INSERT INTO works(id,doi,title,year,depth,rule,metadata) VALUES(?1,?2,?3,?4,?5,?6,?7)
            ON CONFLICT(id) DO UPDATE SET depth=min(depth,excluded.depth)",
            params![
                id,
                d,
                title,
                work["publication_year"].as_i64(),
                depth,
                rule,
                work.to_string()
            ],
        )?;
        if is_new {
            self.passage(&id, "metadata", "title", title)?;
            if !abstract_.is_empty() {
                self.passage(&id, "metadata", "abstract", &abstract_)?;
            }
        }
        if source_id != id {
            self.conn.execute(
                "INSERT OR IGNORE INTO aliases VALUES(?1,?2)",
                params![source_id, id],
            )?;
            self.conn.execute(
                "INSERT OR IGNORE INTO edges SELECT src,?2 FROM edges WHERE dst=?1 AND src!=?2",
                params![source_id, id],
            )?;
            self.conn
                .execute("DELETE FROM edges WHERE dst=?1", [&source_id])?;
        }
        for reference in work["referenced_works"].as_array().into_iter().flatten() {
            let r = model::work_id(reference.as_str().context("bad reference")?)?;
            let r: String = self
                .conn
                .query_row("SELECT work FROM aliases WHERE alias=?", [&r], |row| {
                    row.get(0)
                })
                .optional()?
                .unwrap_or(r);
            if r != id {
                self.conn
                    .execute("INSERT OR IGNORE INTO edges VALUES(?1,?2)", params![id, r])?;
            }
        }
        let configured: Value = self
            .setting("config")?
            .map(|s| serde_json::from_str(&s))
            .transpose()?
            .unwrap_or(Value::Null);
        let seeded = configured["seed_dois"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|seed| {
                seed.as_str().and_then(|s| model::doi(s).ok()).as_deref() == d.as_deref()
                    && d.is_some()
            });
        crate::scope::record(self, &id, work, seeded)?;
        Ok(is_new)
    }
    pub fn passage(&self, work: &str, kind: &str, anchor: &str, body: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO passages(work,kind,anchor,body) VALUES(?1,?2,?3,?4)",
            params![work, kind, anchor, body],
        )?;
        Ok(())
    }
    pub fn stats(&self) -> Result<Value> {
        let count = |sql: &str| -> Result<i64> { Ok(self.conn.query_row(sql, [], |r| r.get(0))?) };
        let seeds = self
            .setting("config")?
            .map(|s| serde_json::from_str::<model::Config>(&s))
            .transpose()?
            .map(|c| c.seed_dois)
            .unwrap_or_default();
        let mut missing = Vec::new();
        for seed in &seeds {
            let d = model::doi(seed)?;
            let exists: bool = self.conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM works WHERE doi=?)",
                [&d],
                |r| r.get(0),
            )?;
            if !exists {
                missing.push(d);
            }
        }
        let mut stmt = self.conn.prepare("SELECT coalesce(s.source,'openalex-pdf'),d.licence,count(*),sum(coalesce(w.accepted,1)) FROM documents d LEFT JOIN structured_documents s ON s.work=d.work AND s.status='ok' LEFT JOIN work_scope w ON w.work=d.work WHERE d.status='ok' GROUP BY 1,2 ORDER BY 1,2")?;
        let sources: Vec<Value> = stmt.query_map([],|r|Ok(json!({"source":r.get::<_,String>(0)?,"licence":r.get::<_,String>(1)?,"documents":r.get::<_,i64>(2)?,"searchable_documents":r.get::<_,i64>(3)?})))?.collect::<rusqlite::Result<_>>()?;
        Ok(
            json!({"root":self.root,"works":count("SELECT count(*) FROM works")?,
            "searchable_works":count("SELECT count(*) FROM works WHERE id NOT IN (SELECT work FROM work_scope WHERE accepted=0)")?,
            "retained_outside_scope":count("SELECT count(*) FROM work_scope WHERE accepted=0")?,
            "fulltext_by_source_licence":sources,
            "passages":count("SELECT count(*) FROM passages")?,
            "seed_works":count("SELECT count(*) FROM works WHERE depth=0")?,
            "duplicate_id_aliases":count("SELECT count(*) FROM aliases")?,
            "invalid_metadata_dois":count("SELECT count(*) FROM settings WHERE key LIKE 'invalid-doi:%'")?,
            "rejected_metadata_works":count("SELECT count(*) FROM settings WHERE key LIKE 'rejected-work:%'")?,
            "configured_seed_dois":seeds.len(),"seed_dois_resolved":seeds.len()-missing.len(),
            "unresolved_seed_dois":missing.len(),"missing_seed_dois":missing,
            "seed_lookup_errors":count("SELECT count(*) FROM settings WHERE key LIKE 'unresolved:%'")?,
            "hop1_works":count("SELECT count(*) FROM works WHERE depth=1")?,
            "hop2_and_topic_works":count("SELECT count(*) FROM works WHERE depth=2")?,
            "abstracts":count("SELECT count(*) FROM passages WHERE kind='metadata' AND anchor='abstract'")?,
            "fulltext_passages":count("SELECT count(*) FROM passages WHERE kind='fulltext'")?,
            "embedded":count("SELECT count(*) FROM vectors")?,
            "licensed_documents":count("SELECT count(*) FROM documents WHERE status='ok'")?,
            "failed_documents":count("SELECT count(*) FROM documents WHERE status='failed'")?,
            "citation_edges_internal":count("SELECT count(*) FROM edges JOIN works a ON a.id=src JOIN works b ON b.id=dst")?,
            "harvest_jobs_pending":count("SELECT count(*) FROM jobs WHERE done=0")?,
            "findings":count("SELECT count(*) FROM findings")?,
            "field":self.setting("field")?,"embedding_model":self.setting("embedding_model")?}),
        )
    }
}
