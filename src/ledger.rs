use crate::db::Library;
use anyhow::{Result, ensure};
use rusqlite::params;
use serde_json::{Value, json};

pub fn add(
    lib: &Library,
    claim: &str,
    status: &str,
    evidence: &[String],
    runs: &[String],
) -> Result<Value> {
    ensure!(
        !claim.trim().is_empty() && claim.len() <= 4000 && !claim.contains('\0'),
        "claim must be 1..4000 bytes"
    );
    ensure!(
        ["hypothesis", "verified", "refuted"].contains(&status),
        "invalid finding status"
    );
    ensure!(
        !evidence.is_empty() && evidence.len() <= 100,
        "supply 1..100 evidence DOIs"
    );
    ensure!(
        status == "hypothesis" || !runs.is_empty(),
        "verified/refuted findings require experiment run ids"
    );
    ensure!(runs.len() <= 100, "too many runs");
    for run in runs {
        ensure!(
            !run.trim().is_empty() && run.len() <= 256 && !run.chars().any(char::is_control),
            "invalid run id"
        );
    }
    let papers: Vec<_> = evidence
        .iter()
        .map(|d| lib.resolve(&crate::model::doi(d)?))
        .collect::<Result<_>>()?;
    let tx = lib.transaction()?;
    lib.conn.execute(
        "INSERT INTO findings(claim,status) VALUES(?1,?2)",
        params![claim.trim(), status],
    )?;
    let id = lib.conn.last_insert_rowid();
    for work in papers {
        lib.conn.execute(
            "INSERT OR IGNORE INTO evidence VALUES(?1,?2)",
            params![id, work],
        )?;
    }
    for run in runs {
        lib.conn
            .execute("INSERT OR IGNORE INTO runs VALUES(?1,?2)", params![id, run])?;
    }
    tx.commit()?;
    show(lib, id)
}

pub fn show(lib: &Library, id: i64) -> Result<Value> {
    let mut finding = lib.conn.query_row("SELECT id,claim,status,created FROM findings WHERE id=?",[id],|r|Ok(json!({
        "id":r.get::<_,i64>(0)?,"claim":r.get::<_,String>(1)?,"status":r.get::<_,String>(2)?,"created_utc":r.get::<_,String>(3)?})))?;
    let mut stmt = lib.conn.prepare("SELECT doi FROM evidence JOIN works ON works.id=evidence.work WHERE finding=? ORDER BY doi")?;
    let evidence: Vec<Option<String>> = stmt
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    let mut stmt = lib
        .conn
        .prepare("SELECT run FROM runs WHERE finding=? ORDER BY run")?;
    let runs: Vec<String> = stmt
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    finding["evidence_dois"] = json!(evidence);
    finding["run_ids"] = json!(runs);
    Ok(finding)
}

pub fn list(lib: &Library, status: Option<&str>, limit: usize) -> Result<Vec<Value>> {
    ensure!((1..=100).contains(&limit), "limit must be 1..100");
    if let Some(s) = status {
        ensure!(
            ["hypothesis", "verified", "refuted"].contains(&s),
            "invalid status"
        );
    }
    let mut stmt = lib.conn.prepare(
        "SELECT id FROM findings WHERE ?1 IS NULL OR status=?1 ORDER BY id DESC LIMIT ?2",
    )?;
    stmt.query_map(params![status, limit as i64], |r| r.get::<_, i64>(0))?
        .map(|id| show(lib, id?))
        .collect()
}
