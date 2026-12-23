use crate::db::Library;
use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use rusqlite::params;
use serde_json::{Value, json};
use std::time::Duration;

pub struct Embedder {
    client: Client,
    model: String,
}
impl Embedder {
    pub fn new() -> Result<Self> {
        // timeout-policy: LOCAL_MODEL_COLD — local loopback Ollama route.
        let timeout = std::env::var("T_LOCAL_MODEL_COLD")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1800);
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(timeout))
                .no_proxy()
                .build()?,
            model: "nomic-embed-text".into(),
        })
    }
    pub fn identity(&self) -> Result<String> {
        let tags: Value = self
            .client
            .get("http://127.0.0.1:11434/api/tags")
            .send()?
            .error_for_status()?
            .json()?;
        let entry = tags["models"]
            .as_array()
            .context("Ollama models missing")?
            .iter()
            .find(|m| m["name"] == self.model || m["name"] == format!("{}:latest", self.model))
            .context("nomic-embed-text not installed in local Ollama")?;
        Ok(format!(
            "{}@{}",
            self.model,
            entry["digest"].as_str().context("model digest missing")?
        ))
    }
    pub fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>> {
        let response: Value = self
            .client
            .post("http://127.0.0.1:11434/api/embed")
            .json(&json!({"model":self.model,"input":texts,"truncate":true,"keep_alive":"30m"}))
            .send()?
            .error_for_status()?
            .json()?;
        let vectors: Vec<Vec<f32>> = serde_json::from_value(response["embeddings"].clone())
            .context("Ollama returned no embeddings")?;
        ensure!(
            vectors.len() == texts.len(),
            "embedding batch length mismatch"
        );
        vectors.into_iter().map(normalize).collect()
    }
    pub fn check(&self, lib: &Library) -> Result<()> {
        ensure!(
            lib.setting("embedding_model")?.as_deref() == Some(&self.identity()?),
            "embedding model differs from index (or index is empty); index in a matching library"
        );
        Ok(())
    }
}

pub fn normalize(mut vector: Vec<f32>) -> Result<Vec<f32>> {
    ensure!(
        vector.len() == 768 && vector.iter().all(|x| x.is_finite()),
        "invalid embedding dimensions or values"
    );
    // f64 accumulation: f32 squares overflow for |x| ≳ 1e18 (norm = inf, vector silently
    // zeroed) and underflow for |x| ≲ 1e-23 (a nonzero vector refused as zero).
    let norm = vector
        .iter()
        .map(|&x| f64::from(x).powi(2))
        .sum::<f64>()
        .sqrt();
    ensure!(norm > 0., "zero embedding");
    for x in &mut vector {
        *x = (f64::from(*x) / norm) as f32;
    }
    Ok(vector)
}
pub fn encode(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}
pub fn decode(v: &[u8]) -> Result<Vec<f32>> {
    ensure!(v.len() == 768 * 4, "corrupt embedding blob");
    let values: Vec<f32> = v
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect();
    ensure!(
        values.iter().all(|v| v.is_finite()),
        "nonfinite stored vector"
    );
    Ok(values)
}

pub fn index(lib: &Library, batch: usize) -> Result<()> {
    ensure!((1..=128).contains(&batch), "batch must be 1..128");
    let embedder = Embedder::new()?;
    let identity = embedder.identity()?;
    if let Some(old) = lib.setting("embedding_model")? {
        ensure!(
            old == identity,
            "model digest changed; use another library root rather than mix vectors"
        );
    }
    lib.set("embedding_model", &identity)?;
    let mut total = 0;
    loop {
        let mut stmt = lib.conn.prepare("SELECT p.id,w.title,p.body FROM passages p JOIN works w ON p.work=w.id LEFT JOIN vectors v ON v.passage=p.id LEFT JOIN work_scope s ON s.work=p.work WHERE v.passage IS NULL AND coalesce(s.accepted,1)=1 ORDER BY p.id LIMIT ?")?;
        let rows: Vec<(i64, String, String)> = stmt
            .query_map([batch as i64], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
            .collect::<rusqlite::Result<_>>()?;
        if rows.is_empty() {
            break;
        }
        let texts: Vec<_> = rows
            .iter()
            .map(|(_, title, body)| format!("search_document: {title}\n{body}"))
            .collect();
        let vectors = embedder.embed(&texts)?;
        let tx = lib.transaction()?;
        for ((id, _, _), v) in rows.iter().zip(vectors) {
            lib.conn
                .execute("INSERT INTO vectors VALUES(?1,?2)", params![id, encode(&v)])?;
        }
        tx.commit()?;
        total += rows.len();
        if total % (batch * 10) == 0 {
            eprintln!("embedded {total} new passages");
        }
    }
    crate::emit(&lib.stats()?)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn vector_validation() {
        let v = normalize(vec![1.; 768]).unwrap();
        assert!((v.iter().map(|f| f * f).sum::<f32>() - 1.).abs() < 0.0001);
        assert_eq!(decode(&encode(&v)).unwrap(), v);
        assert!(normalize(vec![0.; 768]).is_err());
        assert!(normalize(vec![f32::NAN; 768]).is_err());
        assert!(decode(&[0; 12]).is_err());
    }
}
