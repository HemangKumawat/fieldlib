use crate::{db::Library, model};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;

/// Reference jobs overlap heavily. Reuse resolved identifiers and request each
/// outstanding identifier once. Keep an audit of superseded queue entries.
pub fn compact(lib: &Library) -> Result<()> {
    scope_citations(lib)?;
    if lib.setting("relevance_profile")?.as_deref() == Some("eeg-meg") {
        let cfg: serde_json::Value =
            serde_json::from_str(&lib.setting("config")?.unwrap_or_else(|| "{}".into()))?;
        let explicit: BTreeSet<_> = cfg["topic_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
            .map(|t| format!("3-topic-{t}"))
            .collect();
        lib.conn.execute_batch("CREATE TABLE IF NOT EXISTS queue_retirement(original TEXT PRIMARY KEY,reason TEXT NOT NULL)")?;
        let mut stmt = lib
            .conn
            .prepare("SELECT key FROM jobs WHERE done=0 AND key LIKE '3-topic-%'")?;
        let keys = stmt
            .query_map([], |r| r.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        let tx = lib.transaction()?;
        for key in keys.into_iter().filter(|k| !explicit.contains(k)) {
            lib.conn.execute("INSERT OR IGNORE INTO queue_retirement VALUES(?,'Obsolete inferred seed-topic union; explicit EEG/MEG queries replace it')",[&key])?;
            lib.conn
                .execute("UPDATE jobs SET done=1 WHERE key=?", [&key])?;
            eprintln!("Retired obsolete inferred-topic job {key}; not fetched");
        }
        tx.commit()?;
    }
    lib.conn.execute_batch("CREATE TABLE IF NOT EXISTS queue_compaction(original TEXT PRIMARY KEY, replacement_prefix TEXT NOT NULL)")?;
    let mut stmt = lib
        .conn
        .prepare("SELECT key,query FROM jobs WHERE done=0 AND page=0 AND key LIKE '1-2-refs-%'")?;
    let rows: Vec<(String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let mut ids = BTreeSet::new();
    let mut known = 0;
    let mut required = BTreeSet::new();
    let mut parents = lib.conn.prepare("SELECT metadata FROM works w JOIN work_scope s ON s.work=w.id WHERE s.accepted=1 AND w.depth<2")?;
    for row in parents.query_map([], |r| r.get::<_, String>(0))? {
        let w: serde_json::Value = serde_json::from_str(&row?)?;
        for r in w["referenced_works"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(serde_json::Value::as_str)
        {
            required.insert(model::work_id(r)?);
        }
    }
    let mut outside = 0;
    for (_, query) in &rows {
        for id in query.trim_start_matches("openalex_id:").split('|') {
            let id = model::work_id(id)?;
            if !required.contains(&id) {
                outside += 1;
                continue;
            }
            if lib.resolve(&id).is_ok() {
                known += 1;
            } else {
                ids.insert(id);
            }
        }
    }
    let ids: Vec<_> = ids.into_iter().collect();
    let prefix = format!(
        "1-2-refs-compact-{:x}",
        Sha256::digest(ids.join("|").as_bytes())
    );
    if rows.iter().all(|(key, _)| key.starts_with(&prefix)) {
        return Ok(());
    }
    let tx = lib.transaction()?;
    for (n, batch) in ids.chunks(100).enumerate() {
        lib.conn.execute(
            "INSERT OR IGNORE INTO jobs(key,query,depth) VALUES(?1,?2,2)",
            params![
                format!("{prefix}-{n:05}"),
                format!("openalex_id:{}", batch.join("|"))
            ],
        )?;
    }
    for (key, _) in &rows {
        if key.starts_with(&prefix) {
            continue;
        }
        lib.conn.execute(
            "INSERT INTO queue_compaction VALUES(?1,?2)",
            params![key, prefix],
        )?;
        lib.conn
            .execute("UPDATE jobs SET done=1 WHERE key=?1", [key])?;
    }
    tx.commit()?;
    eprintln!(
        "{}",
        serde_json::json!({"compacted_reference_jobs":rows.len(),"known_reference_occurrences":known,"outside_scoped_parent_references":outside,"unique_unresolved_ids":ids.len(),"replacement_jobs":ids.len().div_ceil(100)})
    );
    Ok(())
}

fn scope_citations(lib: &Library) -> Result<()> {
    lib.conn.execute_batch("CREATE TABLE IF NOT EXISTS queue_citation_scope(original TEXT PRIMARY KEY,replacement TEXT,excluded_parents INTEGER NOT NULL)")?;
    let mut stmt = lib
        .conn
        .prepare("SELECT key,query,depth FROM jobs WHERE done=0 AND query LIKE 'cites:%'")?;
    let rows = stmt
        .query_map([], |r| {
            Ok((
                r.get::<_, String>(0)?,
                r.get::<_, String>(1)?,
                r.get::<_, u8>(2)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut stmt=lib.conn.prepare("SELECT w.id FROM works w JOIN work_scope s ON s.work=w.id WHERE s.accepted=1 AND w.depth<2")?;
    let accepted = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<BTreeSet<_>>>()?;
    let tx = lib.transaction()?;
    for (key, query, depth) in rows {
        let mut kept = BTreeSet::new();
        let mut excluded = 0;
        for raw in query.trim_start_matches("cites:").split('|') {
            let id = model::work_id(raw)?;
            let resolved = lib
                .conn
                .query_row("SELECT work FROM aliases WHERE alias=?", [&id], |r| {
                    r.get::<_, String>(0)
                })
                .optional()?
                .unwrap_or(id);
            if accepted.contains(&resolved) {
                kept.insert(resolved);
            } else {
                excluded += 1;
            }
        }
        if excluded == 0 {
            continue;
        }
        let ids = kept.into_iter().collect::<Vec<_>>().join("|");
        let replacement = (!ids.is_empty()).then(|| {
            format!(
                "1-{depth}-cites-scoped-{:x}",
                Sha256::digest(ids.as_bytes())
            )
        });
        if let Some(new) = &replacement {
            lib.conn.execute(
                "INSERT OR IGNORE INTO jobs(key,query,depth) VALUES(?1,?2,?3)",
                params![new, format!("cites:{ids}"), depth],
            )?;
        }
        lib.conn.execute(
            "INSERT INTO queue_citation_scope VALUES(?1,?2,?3)",
            params![key, replacement, excluded],
        )?;
        lib.conn
            .execute("UPDATE jobs SET done=1 WHERE key=?", [&key])?;
        eprintln!(
            "{}",
            serde_json::json!({"citation_job_scoped":key,"excluded_parents":excluded,"replacement":replacement,"old_pages_retained":true})
        );
    }
    tx.commit()?;
    Ok(())
}
