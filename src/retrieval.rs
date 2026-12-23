use crate::{
    corpus::{self, Embedder},
    db::Library,
};
use anyhow::{Context, Result, ensure};
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};

pub fn lexical_query(query: &str) -> String {
    query
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .take(80)
        .map(|w| format!("\"{w}\""))
        .collect::<Vec<_>>()
        .join(" OR ")
}

pub fn lexical(lib: &Library, query: &str) -> Result<Vec<i64>> {
    let query = lexical_query(query);
    if query.is_empty() {
        return Ok(vec![]);
    }
    let mut stmt = lib
        .conn
        .prepare("SELECT fts.rowid FROM fts JOIN passages p ON p.id=fts.rowid LEFT JOIN work_scope s ON s.work=p.work WHERE fts MATCH ? AND coalesce(s.accepted,1)=1 ORDER BY bm25(fts),fts.rowid LIMIT 200")?;
    Ok(stmt
        .query_map([query], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?)
}

pub fn dense(lib: &Library, vector: &[f32]) -> Result<Vec<(i64, f32)>> {
    ensure!(vector.len() == 768, "query vector has wrong dimensions");
    let mut stmt = lib.conn.prepare("SELECT v.passage,v.vector FROM vectors v JOIN passages p ON p.id=v.passage LEFT JOIN work_scope s ON s.work=p.work WHERE coalesce(s.accepted,1)=1")?;
    let mut rows = stmt.query([])?;
    let mut scored = Vec::new();
    while let Some(row) = rows.next()? {
        let v = corpus::decode(&row.get::<_, Vec<u8>>(1)?)?;
        let score = vector.iter().zip(v).map(|(a, b)| a * b).sum::<f32>();
        scored.push((row.get::<_, i64>(0)?, score));
    }
    scored.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    scored.truncate(200);
    Ok(scored)
}

pub fn search(lib: &Library, query: &str, k: usize, mode: &str) -> Result<Vec<Value>> {
    ensure!(
        !query.trim().is_empty() && query.len() <= 4000,
        "query must be 1..4000 bytes"
    );
    ensure!((1..=50).contains(&k), "k must be 1..50");
    ensure!(
        ["hybrid", "bm25", "dense", "rerank"].contains(&mode),
        "invalid retrieval mode"
    );
    if mode == "rerank" {
        return crate::rerank::search(lib, query, k);
    }
    let mut ranks: HashMap<i64, f64> = HashMap::new();
    if mode != "dense" {
        for (rank, id) in lexical(lib, query)?.into_iter().enumerate() {
            *ranks.entry(id).or_default() += 1. / (60. + rank as f64 + 1.);
        }
    }
    if mode != "bm25" {
        let embedder = Embedder::new()?;
        embedder.check(lib)?;
        let v = embedder
            .embed(&[format!("search_query: {query}")])?
            .pop()
            .context("empty query embedding")?;
        for (rank, (id, _)) in dense(lib, &v)?.into_iter().enumerate() {
            *ranks.entry(id).or_default() += 1. / (60. + rank as f64 + 1.);
        }
    }
    let mut ranked: Vec<_> = ranks.into_iter().collect();
    ranked.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    for (id, score) in ranked {
        let (work,doi,title,kind,anchor,body,licence): (String,Option<String>,String,String,String,String,Option<String>) = lib.conn.query_row(
            "SELECT w.id,w.doi,w.title,p.kind,p.anchor,p.body,d.licence FROM passages p JOIN works w ON w.id=p.work LEFT JOIN documents d ON d.work=w.id AND d.status='ok' WHERE p.id=?",[id],
            |r|Ok((r.get(0)?,r.get(1)?,r.get(2)?,r.get(3)?,r.get(4)?,r.get(5)?,r.get(6)?)))?;
        if !seen.insert(work.clone()) {
            continue;
        }
        let (anchor, body) = if anchor == "title" {
            lib.conn.query_row("SELECT anchor,body FROM passages WHERE work=?1 AND kind='metadata' AND anchor='abstract'",params![work],|r|Ok((r.get(0)?,r.get(1)?))).optional()?.unwrap_or((anchor,body))
        } else {
            (anchor, body)
        };
        out.push(json!({"id":work,"doi":doi,"title":title,"kind":kind,"anchor":anchor,
            "text":body.chars().take(900).collect::<String>(),"licence":if kind=="metadata" {Some("CC0 metadata".to_owned())} else {licence},"score":(score*1e6).round()/1e6}));
        if out.len() == k {
            break;
        }
    }
    Ok(out)
}

pub fn emit_budget(rows: Vec<Value>, budget: usize) -> Result<()> {
    ensure!(
        (128..=16000).contains(&budget),
        "token budget must be 128..16000"
    );
    let tokenizer = tiktoken_rs::cl100k_base()?;
    let mut output = String::new();
    for mut row in rows {
        loop {
            let encoded = serde_json::to_string(&row)?;
            let candidate = output.clone() + &encoded + "\n";
            if tokenizer.encode_ordinary(&candidate).len() <= budget - 32 {
                output = candidate;
                break;
            }
            if let Some(text) = row
                .get("text")
                .and_then(Value::as_str)
                .filter(|t| t.chars().count() >= 32)
            {
                row["text"] = Value::String(text.chars().take(text.chars().count() / 2).collect());
                row["truncated"] = Value::Bool(true);
            } else {
                output.push_str("{\"truncated\":true,\"reason\":\"token_budget\"}\n");
                use std::io::Write;
                std::io::stdout().write_all(output.as_bytes())?;
                return Ok(());
            }
        }
    }
    use std::io::Write;
    std::io::stdout().write_all(output.as_bytes())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fts_input_is_literal() {
        assert_eq!(
            lexical_query("EEG: \"FEM\" OR {x}*"),
            "\"EEG\" OR \"FEM\" OR \"OR\" OR \"x\""
        );
        assert_eq!(lexical_query("()?!"), "");
    }
}
