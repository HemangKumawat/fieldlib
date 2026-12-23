//! Reconsider previously rejected cached pages after a relevance-rule correction.
//! This never reads the held-out DOI list and makes no network requests.
use crate::{db::Library, model, scope};
use anyhow::Result;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs};

pub fn run(lib: &Library) -> Result<()> {
    scope::refresh(lib)?;
    let mut stmt = lib.conn.prepare("SELECT key,depth FROM jobs")?;
    let jobs: BTreeMap<String, u8> = stmt
        .query_map([], |r| Ok((r.get::<_, String>(0)?, r.get::<_, u8>(1)?)))?
        .collect::<rusqlite::Result<Vec<_>>>()?
        .into_iter()
        .map(|(k, d)| (format!("{:x}", Sha256::digest(k.as_bytes())), d))
        .collect();
    let mut pages = 0;
    let mut seen = 0;
    let mut added = 0;
    let dir = lib.root.join("raw/openalex");
    if !dir.exists() {
        return crate::emit(&json!({"cached_pages":0,"added":0}));
    }
    let mut files = fs::read_dir(dir)?.collect::<std::io::Result<Vec<_>>>()?;
    files.sort_by_key(|f| f.file_name());
    for file in files {
        let name = file.file_name().to_string_lossy().into_owned();
        let Some(key) = name
            .split('-')
            .next()
            .filter(|k| k.len() == 64 && k.bytes().all(|b| b.is_ascii_hexdigit()))
        else {
            continue;
        };
        if !name.ends_with(".json") {
            continue;
        }
        let Some(depth) = jobs.get(key) else { continue };
        let data: Value = serde_json::from_slice(&fs::read(file.path())?)?;
        let tx = lib.transaction()?;
        for work in data["results"].as_array().into_iter().flatten() {
            seen += 1;
            let Some(id) = work["id"].as_str().and_then(|id| model::work_id(id).ok()) else {
                continue;
            };
            if lib.resolve(&id).is_ok()
                || !scope::matches(lib, work)?
                || work["title"].as_str().is_none_or(|s| s.trim().is_empty())
            {
                continue;
            }
            if lib.store_work(
                work,
                *depth,
                "v2 cached-page replay: explicit field language",
            )? {
                added += 1;
            }
        }
        tx.commit()?;
        pages += 1;
    }
    crate::emit(
        &json!({"cached_pages":pages,"cached_records":seen,"new_scoped_works":added,"network_requests":0}),
    )
}
