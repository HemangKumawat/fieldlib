use crate::{
    db::Library,
    model::{self, Config},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::blocking::Client;
use rusqlite::{OptionalExtension, params};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeSet, fs, path::Path, time::Duration};

const SELECT: &str = "id,doi,ids,title,publication_year,topics,referenced_works,abstract_inverted_index,best_oa_location,locations";

pub fn disk_check(root: &Path, reserve_gb: u64) -> Result<()> {
    let result = std::process::Command::new("df")
        .args(["-Pk"])
        .arg(root)
        .output()?;
    ensure!(result.status.success(), "df failed");
    let text = String::from_utf8(result.stdout)?;
    let cols: Vec<_> = text
        .lines()
        .last()
        .context("empty df")?
        .split_whitespace()
        .collect();
    ensure!(cols.len() >= 6, "unexpected df output");
    let total: u64 = cols[1].parse()?;
    let used: u64 = cols[2].parse()?;
    ensure!(
        total > 0 && (used + reserve_gb * 1024 * 1024) as f64 / (total as f64) < 0.85,
        "disk would pass 85% with {reserve_gb} GiB reserved; harvest stopped"
    );
    Ok(())
}

pub fn init(lib: &Library, cfg: &Config) -> Result<()> {
    cfg.validate()?;
    let encoded = serde_json::to_string(cfg)?;
    let old = lib.setting("config")?;
    let mut added = cfg.seed_dois.clone();
    if let Some(old) = &old {
        let mut previous: Config = serde_json::from_str(old)?;
        ensure!(
            previous.seed_dois.iter().all(|d| cfg.seed_dois.contains(d)),
            "cannot remove seeds from an existing library"
        );
        added.retain(|d| !previous.seed_dois.contains(d));
        ensure!(
            cfg.queries.starts_with(&previous.queries),
            "queries may only be appended (stable job keys)"
        );
        previous.seed_dois = cfg.seed_dois.clone();
        previous.queries = cfg.queries.clone();
        previous.relevance_profile = cfg.relevance_profile.clone();
        ensure!(
            serde_json::to_string(&previous)? == encoded,
            "field, authors and topics must match this root; seeds/queries may be appended and the relevance profile changed"
        );
    }
    disk_check(&lib.root, 5)?;
    let tx = lib.transaction()?;
    lib.set("config", &encoded)?;
    lib.set("field", &cfg.field)?;
    lib.set("relevance_profile", &cfg.relevance_profile)?;
    for (n, ds) in added.chunks(50).enumerate() {
        let ds: Vec<_> = ds.iter().map(|d| model::doi(d)).collect::<Result<_>>()?;
        let key = if old.is_none() {
            format!("0-seeds-{n:05}")
        } else {
            format!(
                "0-seeds-extra-{:x}",
                Sha256::digest(ds.join("|").as_bytes())
            )
        };
        job(lib, &key, &format!("doi:{}", ds.join("|")), 0)?;
    }
    for (n, query) in cfg.queries.iter().enumerate() {
        job(
            lib,
            &format!("2-search-{n:05}"),
            &format!("search={query}"),
            2,
        )?;
    }
    for author in &cfg.author_ids {
        job(
            lib,
            &format!("0-author-{author}"),
            &format!("authorships.author.id:{author}"),
            0,
        )?;
    }
    tx.commit()?;
    crate::scope::refresh(lib)?;
    Ok(())
}

fn job(lib: &Library, key: &str, query: &str, depth: u8) -> Result<()> {
    lib.conn.execute(
        "INSERT OR IGNORE INTO jobs(key,query,depth) VALUES(?1,?2,?3)",
        params![key, query, depth],
    )?;
    Ok(())
}

fn scope(lib: &Library, cfg: &Config) -> Result<BTreeSet<String>> {
    let mut topics: BTreeSet<_> = cfg
        .topic_ids
        .iter()
        .map(|id| format!("https://openalex.org/{id}"))
        .collect();
    let mut stmt = lib
        .conn
        .prepare("SELECT metadata FROM works WHERE depth=0")?;
    for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
        topics.extend(model::topics(&serde_json::from_str::<Value>(&row?)?));
    }
    Ok(topics)
}

fn schedule_graph(lib: &Library) -> Result<()> {
    let mut stmt = lib.conn.prepare("SELECT id,depth,metadata FROM works WHERE id NOT IN (SELECT work FROM work_scope WHERE accepted=0) AND depth=(SELECT min(depth) FROM works WHERE depth<2 AND id NOT IN (SELECT work FROM work_scope WHERE accepted=0) AND id NOT IN (SELECT work FROM expanded)) AND id NOT IN (SELECT work FROM expanded) ORDER BY id LIMIT 100")?;
    let rows: Vec<(String, u8, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    if rows.is_empty() {
        return Ok(());
    }
    let depth = rows.iter().map(|r| r.1).max().unwrap() + 1;
    let ids: Vec<_> = rows.iter().map(|r| r.0.clone()).collect();
    let hash = format!("{:x}", Sha256::digest(ids.join("|").as_bytes()));
    let mut refs = BTreeSet::new();
    for (_, _, metadata) in &rows {
        let work: Value = serde_json::from_str(metadata)?;
        for id in work["referenced_works"].as_array().into_iter().flatten() {
            refs.insert(model::work_id(
                id.as_str().context("reference missing id")?,
            )?);
        }
    }
    let refs: Vec<_> = refs.into_iter().collect();
    let tx = lib.transaction()?;
    job(
        lib,
        &format!("1-{depth}-cites-{hash}"),
        &format!("cites:{}", ids.join("|")),
        depth,
    )?;
    for (n, batch) in refs.chunks(100).enumerate() {
        job(
            lib,
            &format!("1-{depth}-refs-{hash}-{n:04}"),
            &format!("openalex_id:{}", batch.join("|")),
            depth,
        )?;
    }
    for id in &ids {
        lib.conn.execute("INSERT INTO expanded VALUES(?)", [id])?;
    }
    tx.commit()?;
    crate::queue::compact(lib)?;
    Ok(())
}

fn request(client: &Client, query: &str, page: usize) -> Result<Value> {
    // Anonymous by construction: no email, mailto, API key or signup endpoint.
    // OpenAlex requires a key to follow cursors. Basic paging stays anonymous.
    ensure!(
        page < 100,
        "anonymous paging is limited to 100 pages per query"
    );
    let page_number = (page + 1).to_string();
    let mut params = vec![
        ("per_page", "100"),
        ("page", page_number.as_str()),
        ("select", SELECT),
    ];
    if let Some(search) = query.strip_prefix("search=") {
        params.push(("search", search));
    } else {
        params.push(("filter", query));
    }
    for attempt in 0..4 {
        let response = if let Some(doi) = query.strip_prefix("singleton=") {
            let mut url = reqwest::Url::parse("https://api.openalex.org/works/")?;
            url.set_path(&format!("/works/https://doi.org/{doi}"));
            client.get(url).send()?
        } else {
            client
                .get("https://api.openalex.org/works")
                .query(&params)
                .send()?
        };
        let status = response.status();
        if status.as_u16() == 400 && query.starts_with("doi:") {
            return Ok(json!({"split_seed_batch":true}));
        }
        if query.starts_with("singleton=") && matches!(status.as_u16(), 400 | 404) {
            return Ok(json!({"results":[],"meta":{"count":0},"seed_error":status.as_u16()}));
        }
        if status.as_u16() == 429 || status.is_server_error() {
            let wait = response
                .headers()
                .get("retry-after")
                .and_then(|v| v.to_str().ok())
                .and_then(|v| v.parse::<u64>().ok())
                .unwrap_or(2u64.pow(attempt + 1));
            if wait > 60 || attempt == 3 {
                bail!(
                    "OpenAlex returned {status}; checkpoint retained. Resume later; no signup or paid fallback attempted"
                );
            }
            std::thread::sleep(Duration::from_secs(wait));
            continue;
        }
        let data: Value = response
            .error_for_status()?
            .json()
            .context("invalid OpenAlex JSON")?;
        return if query.starts_with("singleton=") {
            Ok(json!({"results":[data],"meta":{"count":1}}))
        } else {
            Ok(data)
        };
    }
    unreachable!()
}

pub fn harvest(lib: &Library, target: usize) -> Result<()> {
    run(lib, target, false)
}

pub fn run(lib: &Library, target: usize, drain: bool) -> Result<()> {
    ensure!((1..=100_000).contains(&target), "target must be 1..100000");
    let cfg: Config = serde_json::from_str(&lib.setting("config")?.context("run init first")?)?;
    let client = Client::builder()
        .timeout(Duration::from_secs(120))
        .user_agent("fieldlib/0.1 (anonymous local research library)")
        .build()?;
    fs::create_dir_all(lib.root.join("raw/openalex"))?;
    if drain {
        crate::scope::refresh(lib)?;
        crate::queue::compact(lib)?;
    }
    loop {
        let count = lib
            .conn
            .query_row("SELECT count(*) FROM works", [], |r| r.get::<_, i64>(0))?
            as usize;
        if count >= target && !drain {
            break;
        }
        let pending_seeds: i64 = lib.conn.query_row(
            "SELECT count(*) FROM jobs WHERE done=0 AND depth=0",
            [],
            |r| r.get(0),
        )?;
        if pending_seeds == 0 {
            if cfg.relevance_profile == "seed-topics" {
                lib.set("scope_topics", &serde_json::to_string(&scope(lib, &cfg)?)?)?;
            }
            // Each topic has its own cursor. Graph jobs take precedence over topic fill.
            for t in cfg
                .topic_ids
                .iter()
                .map(|id| format!("https://openalex.org/{id}"))
            {
                job(
                    lib,
                    &format!("3-topic-{}", t.rsplit('/').next().unwrap()),
                    &format!("primary_topic.id:{t}"),
                    2,
                )?;
            }
            schedule_graph(lib)?;
        }
        let pending: Option<(String, String, u8, String, usize)> = lib
            .conn
            .query_row(
            "SELECT key,query,depth,cursor,page FROM jobs WHERE done=0 ORDER BY CASE WHEN key LIKE '2-search-%' THEN 0 WHEN key LIKE '%-refs-%' THEN 1 ELSE 2 END,page,key LIMIT 1",
                [],
                |r| {
                    Ok((
                        r.get(0)?,
                        r.get(1)?,
                        r.get(2)?,
                        r.get(3)?,
                        r.get::<_, i64>(4)? as usize,
                    ))
                },
            )
            .optional()?;
        let Some((key, query, depth, _cursor, page)) = pending else {
            break;
        };
        disk_check(&lib.root, 5)?;
        let raw_path = lib.root.join("raw/openalex").join(format!(
            "{:x}-{page:05}.json",
            Sha256::digest(key.as_bytes())
        ));
        let data: Value = if raw_path.exists() {
            serde_json::from_slice(&fs::read(&raw_path)?)?
        } else {
            let data = request(&client, &query, page)?;
            let tmp = raw_path.with_extension("tmp");
            fs::write(&tmp, serde_json::to_vec(&data)?)?;
            fs::rename(&tmp, &raw_path)?;
            // 1 request/s, safely below anonymous limits. Cached pages need no sleep.
            std::thread::sleep(Duration::from_secs(1));
            data
        };
        if data["split_seed_batch"] == true {
            let tx = lib.transaction()?;
            for doi in query
                .strip_prefix("doi:")
                .context("invalid seed batch")?
                .split('|')
            {
                job(
                    lib,
                    &format!("0-single-{:x}", Sha256::digest(doi.as_bytes())),
                    &format!("singleton={doi}"),
                    0,
                )?;
            }
            lib.conn
                .execute("UPDATE jobs SET done=1 WHERE key=?", [&key])?;
            tx.commit()?;
            eprintln!("Seed batch rejected by API; resolving each DOI independently");
            continue;
        }
        if !data["seed_error"].is_null() {
            lib.set(
                &format!("unresolved:{query}"),
                &data["seed_error"].to_string(),
            )?;
            eprintln!("Unresolved seed {query}: HTTP {}", data["seed_error"]);
        }
        let rows = data["results"]
            .as_array()
            .context("OpenAlex response missing results")?;
        let tx = lib.transaction()?;
        let mut accepted = 0;
        for work in rows {
            if work["title"].as_str().is_none_or(|s| s.trim().is_empty()) {
                let id = work["id"].as_str().context("untitled work missing id")?;
                lib.set(&format!("rejected-work:{id}"), "missing title")?;
                eprintln!("OpenAlex {id}: excluded untitled record; raw page retained");
                continue;
            }
            let relevant =
                (depth == 0 && !key.starts_with("0-author-")) || crate::scope::matches(lib, work)?;
            let rule = if key.starts_with("0-author-") {
                "verified lab author feed; relevance filtered"
            } else if depth == 0 {
                "seed DOI"
            } else {
                &cfg.relevance_profile
            };
            if relevant && lib.store_work(work, depth, rule)? {
                accepted += 1;
            }
        }
        let cap = if key.starts_with("2-search-") {
            cfg.pages_per_query.min(3)
        } else {
            cfg.pages_per_query
        };
        let capped = depth != 0 && !key.contains("-refs-") && page + 1 >= cap;
        let more = data["meta"]["count"]
            .as_u64()
            .map(|total| ((page + 1) * 100) < total as usize)
            .unwrap_or_else(|| data["meta"]["next_cursor"].as_str().is_some());
        let done = !more || rows.is_empty() || capped || page + 1 >= 100;
        lib.conn.execute(
            "UPDATE jobs SET cursor=?1,page=page+1,done=?2 WHERE key=?3",
            params![format!("page:{}", page + 2), done, key],
        )?;
        tx.commit()?;
        eprintln!(
            "{}",
            json!({"job":key,"page":page+1,"accepted":accepted,"works":count+accepted,"done":done,"capped":capped || (more && page+1>=100)})
        );
    }
    crate::emit(&lib.stats()?)
}
