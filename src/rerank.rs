//! Local cross-encoder: a private, owned llama.cpp child per query; no daemon.
use crate::{db::Library, retrieval};
use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use serde_json::{Value, json};
use std::{
    collections::HashSet,
    fs::OpenOptions,
    io::Read,
    net::TcpListener,
    process::{Child, Command, Stdio},
    time::{Duration, Instant},
};

struct Server(Child);
impl Drop for Server {
    fn drop(&mut self) {
        if !matches!(self.0.try_wait(), Ok(Some(_))) {
            if let Err(error) = self.0.kill() {
                eprintln!("fieldlib: reranker child cleanup: {error}");
            }
            if let Err(error) = self.0.wait() {
                eprintln!("fieldlib: reranker child reap: {error}");
            }
        }
    }
}

fn seconds(name: &str, floor: u64) -> Duration {
    Duration::from_secs(
        std::env::var(name)
            .ok()
            .and_then(|s| s.parse().ok())
            .unwrap_or(floor)
            .max(floor),
    )
}

fn server(lib: &Library) -> Result<(Server, Client, String)> {
    let runtime = std::env::var_os("FIELDLIB_LLAMA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| lib.root.join("runtime/b11720-cuda12.8/llama-b11720"));
    let cuda = std::env::var_os("FIELDLIB_CUDA_DIR")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| {
            lib.root
                .join("runtime/b11720-cuda12.8/cudart-llama-b11720-bin-ubuntu-cuda-12.8-x64")
        });
    let model = std::env::var_os("FIELDLIB_RERANK_MODEL")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| lib.root.join("models/bge-reranker-v2-m3/model-Q8_0.gguf"));
    ensure!(
        model.is_file(),
        "local reranker weights missing: {}",
        model.display()
    );
    std::fs::create_dir_all(lib.root.join("logs"))?;
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)?
        .as_nanos();
    let log_path = lib
        .root
        .join(format!("logs/reranker-{}-{stamp}.log", std::process::id()));
    let log = OpenOptions::new()
        .create_new(true)
        .write(true)
        .open(&log_path)?;
    let mut random = [0_u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut random)?;
    let key: String = random.iter().map(|b| format!("{b:02x}")).collect();
    let socket = TcpListener::bind("127.0.0.1:0")?;
    let port = socket.local_addr()?.port().to_string();
    drop(socket);
    // timeout-policy: LOCAL_MODEL_COLD — startup liveness, never benchmark patience.
    let cold = seconds("T_LOCAL_MODEL_COLD", 1800);
    // timeout-policy: LLM_CALL — one local cross-encoder request.
    let inference = seconds("T_LLM_CALL", 3600);
    let child = Command::new(runtime.join("llama-server"))
        .env("LD_LIBRARY_PATH", std::env::join_paths([&runtime, &cuda])?)
        .env("LLAMA_API_KEY", &key)
        .arg("--model")
        .arg(model)
        .args([
            "--host",
            "127.0.0.1",
            "--port",
            &port,
            "--embedding",
            "--rerank",
            "--pooling",
            "rank",
            "--ctx-size",
            "2048",
            "--batch-size",
            "2048",
            "--ubatch-size",
            "2048",
            "--parallel",
            "1",
            "--threads",
            "4",
            "--threads-batch",
            "4",
            "--threads-http",
            "1",
            "--n-gpu-layers",
            "99",
            "--no-warmup",
            "--no-webui",
            "--timeout",
            &inference.as_secs().to_string(),
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(log)
        .spawn()
        .with_context(|| format!("start self-contained reranker; see {}", log_path.display()))?;
    let mut owned = Server(child);
    let mut headers = reqwest::header::HeaderMap::new();
    let mut auth = reqwest::header::HeaderValue::from_str(&format!("Bearer {key}"))?;
    auth.set_sensitive(true);
    headers.insert(reqwest::header::AUTHORIZATION, auth);
    let client = Client::builder()
        .no_proxy()
        .default_headers(headers.clone())
        .timeout(inference)
        .build()?;
    // timeout-policy: PROBE — each readiness check, inside the cold-start deadline.
    let probe = Client::builder()
        .no_proxy()
        .default_headers(headers)
        .timeout(seconds("T_PROBE", 10))
        .build()?;
    let url = format!("http://127.0.0.1:{port}");
    let start = Instant::now();
    loop {
        if let Some(status) = owned.0.try_wait()? {
            anyhow::bail!("reranker exited {status}; see {}", log_path.display());
        }
        if probe
            .get(format!("{url}/health"))
            .send()
            .is_ok_and(|r| r.status().is_success())
        {
            break;
        }
        ensure!(
            start.elapsed() < cold,
            "reranker startup deadline; see {}",
            log_path.display()
        );
        std::thread::sleep(Duration::from_millis(100));
    }
    Ok((owned, client, url))
}

fn ordered(mut rows: Vec<Value>, response: &Value, k: usize) -> Result<Vec<Value>> {
    let results = response["results"]
        .as_array()
        .context("reranker results missing")?;
    ensure!(results.len() == rows.len(), "incomplete reranker response");
    let mut seen = HashSet::new();
    for result in results {
        let index = result["index"].as_u64().context("reranker index missing")? as usize;
        let score = result["relevance_score"]
            .as_f64()
            .context("reranker score missing")?;
        ensure!(
            index < rows.len() && seen.insert(index) && score.is_finite(),
            "invalid reranker result"
        );
        rows[index]["score"] = json!(score);
    }
    rows.sort_by(|a, b| {
        b["score"]
            .as_f64()
            .unwrap()
            .total_cmp(&a["score"].as_f64().unwrap())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    rows.truncate(k);
    Ok(rows)
}

pub fn search(lib: &Library, query: &str, k: usize) -> Result<Vec<Value>> {
    let mut rows = retrieval::search(lib, query, 50, "dense")?;
    let dense_order: Vec<_> = rows
        .iter()
        .map(|r| r["id"].as_str().unwrap().to_owned())
        .collect();
    let mut seen: HashSet<String> = rows
        .iter()
        .filter_map(|r| r["id"].as_str().map(str::to_owned))
        .collect();
    for row in retrieval::search(lib, query, 50, "bm25")? {
        if seen.insert(
            row["id"]
                .as_str()
                .context("candidate id missing")?
                .to_owned(),
        ) {
            rows.push(row);
        }
    }
    if rows.is_empty() {
        return Ok(rows);
    }
    let documents: Vec<_> = rows
        .iter()
        .map(|row| row["title"].as_str().unwrap_or("").to_owned())
        .collect();
    let (_owned, client, url) = server(lib)?;
    let start = Instant::now();
    let response: Value = client
        .post(format!("{url}/reranking"))
        .json(&json!({"query":query,"documents":documents,"top_n":rows.len()}))
        .send()
        .context("local reranker request failed")?
        .error_for_status()?
        .json()?;
    eprintln!(
        "fieldlib-rerank:{}",
        json!({"pairs":documents.len(),"input_tokens":response["usage"]["total_tokens"],"seconds":start.elapsed().as_secs_f64(),"server_pid":_owned.0.id()})
    );
    Ok(fuse_with_dense(
        ordered(rows, &response, usize::MAX)?,
        &dense_order,
        k,
    ))
}

fn fuse_with_dense(mut ranked: Vec<Value>, dense_order: &[String], k: usize) -> Vec<Value> {
    for (rank, row) in ranked.iter_mut().enumerate() {
        let dense_rank = dense_order
            .iter()
            .position(|id| Some(id.as_str()) == row["id"].as_str());
        row["score"] =
            json!(1.0 / (61.0 + rank as f64) + dense_rank.map_or(0.0, |r| 1.0 / (61.0 + r as f64)));
    }
    ranked.sort_by(|a, b| {
        b["score"]
            .as_f64()
            .unwrap()
            .total_cmp(&a["score"].as_f64().unwrap())
            .then_with(|| a["id"].as_str().cmp(&b["id"].as_str()))
    });
    ranked.truncate(k);
    ranked
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn validates_complete_ranks_and_keeps_quoted_evidence() {
        let rows = vec![
            json!({"id":"W2","text":"original evidence"}),
            json!({"id":"W1","text":"other evidence"}),
        ];
        let good = json!({"results":[{"index":1,"relevance_score":0.7},{"index":0,"relevance_score":0.1}]});
        let out = ordered(rows.clone(), &good, 1).unwrap();
        assert_eq!(out[0]["id"], "W1");
        assert_eq!(out[0]["text"], "other evidence");
        for bad in [
            json!({"results":[]}),
            json!({"results":[{"index":0,"relevance_score":1.0},{"index":0,"relevance_score":0.0}]}),
            json!({"results":[{"index":9,"relevance_score":1.0},{"index":0,"relevance_score":0.0}]}),
        ] {
            assert!(ordered(rows.clone(), &bad, 2).is_err());
        }
    }
    #[test]
    fn fusion_uses_paper_ranks_and_deterministic_ties() {
        let rows = vec![
            json!({"id":"W1","text":"first"}),
            json!({"id":"W2","text":"second"}),
        ];
        let out = fuse_with_dense(rows.clone(), &["W2".to_owned()], 1);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0]["id"], "W2");
        assert_eq!(out[0]["text"], "second");
        let tied = fuse_with_dense(rows, &["W2".to_owned(), "W1".to_owned()], 2);
        assert_eq!(tied[0]["score"], tied[1]["score"]);
        assert_eq!(tied[0]["id"], "W1");
    }
}
