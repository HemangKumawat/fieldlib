//! Structured OA first: Europe PMC JATS paragraphs and arXiv HTML paragraphs.
use crate::{db::Library, harvest::disk_check, model, text};
use anyhow::{Context, Result, ensure};
use reqwest::blocking::Client;
use rusqlite::params;
use scraper::{Html, Selector};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{collections::BTreeMap, fs, path::Path, time::Duration};

fn paragraph_chunks(body: &str) -> Vec<String> {
    body.split_whitespace()
        .collect::<Vec<_>>()
        .chunks(180)
        .map(|words| words.join(" "))
        .collect()
}

fn cached(path: &Path, url: &str) -> Result<Vec<u8>> {
    if path.exists() {
        return Ok(fs::read(path)?);
    }
    let bytes = text::download_bytes(url)?;
    let tmp = path.with_extension("tmp");
    fs::write(&tmp, &bytes)?;
    fs::rename(tmp, path)?;
    Ok(bytes)
}

pub fn licence(raw: &str) -> Option<String> {
    let raw = raw.to_lowercase();
    if raw.contains("creativecommons.org/publicdomain/zero/") {
        return Some("cc0".into());
    }
    if raw.contains("creativecommons.org/publicdomain/mark/") {
        return Some("public-domain".into());
    }
    for code in ["by-nc-nd", "by-nc-sa", "by-nc", "by-nd", "by-sa", "by"] {
        if raw.contains(&format!("creativecommons.org/licenses/{code}/"))
            || raw.contains(&format!("cc-{code}"))
        {
            return Some(format!("cc-{code}"));
        }
    }
    if raw.contains("arxiv.org/licenses/nonexclusive-distrib") {
        return Some("arxiv-nonexclusive-distrib:private-reading".into());
    }
    for (phrase, code) in [
        ("attribution-noncommercial-noderivs", "cc-by-nc-nd"),
        ("attribution-noncommercial-sharealike", "cc-by-nc-sa"),
        ("attribution-noncommercial", "cc-by-nc"),
        ("attribution noncommercial", "cc-by-nc"),
        ("attribution-noderivs", "cc-by-nd"),
        ("attribution-sharealike", "cc-by-sa"),
    ] {
        if raw.contains(phrase) {
            return Some(code.into());
        }
    }
    if raw.contains("creative commons attribution license")
        || raw.contains("creative commons attribution 4.0 international license")
        || raw.contains("creative commons attribution license,")
    {
        return Some("cc-by".into());
    }
    None
}

pub fn jats(bytes: &[u8]) -> Result<(String, Vec<(String, String)>)> {
    let xml = std::str::from_utf8(bytes)?;
    let doc = roxmltree::Document::parse_with_options(
        xml,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            nodes_limit: 500_000,
            ..Default::default()
        },
    )?;
    let lic = doc
        .descendants()
        .filter(|n| n.has_tag_name("license"))
        .find_map(|n| {
            n.descendants()
                .flat_map(|x| x.attributes())
                .find_map(|a| licence(a.value()))
                .or_else(|| {
                    licence(
                        &n.descendants()
                            .filter(|x| x.is_text())
                            .filter_map(|x| x.text())
                            .collect::<String>(),
                    )
                })
        })
        .context("JATS has no recognized explicit reuse licence")?;
    let body = doc
        .descendants()
        .find(|n| n.has_tag_name("body"))
        .context("JATS missing body")?;
    let mut pieces = Vec::new();
    for (n, p) in body
        .descendants()
        .filter(|n| {
            n.has_tag_name("p")
                && !n
                    .ancestors()
                    .any(|a| a.has_tag_name("table-wrap") || a.has_tag_name("fig"))
        })
        .enumerate()
    {
        let text = p
            .descendants()
            .filter(|n| n.is_text())
            .filter_map(|n| n.text())
            .collect::<String>();
        let section = p
            .ancestors()
            .find(|n| n.has_tag_name("sec"))
            .and_then(|n| n.attribute("id"))
            .unwrap_or("body");
        for (c, text) in paragraph_chunks(&text).into_iter().enumerate() {
            pieces.push((format!("xml:{section}:p{}:chunk{}", n + 1, c + 1), text));
        }
    }
    ensure!(
        !pieces.is_empty(),
        "JATS contains no extractable paragraphs"
    );
    Ok((lic, pieces))
}

fn arxiv_id(work: &Value) -> Option<String> {
    let mut urls = Vec::new();
    if let Some(d) = work["doi"]
        .as_str()
        .and_then(|d| model::doi(d).ok())
        .and_then(|d| d.strip_prefix("10.48550/arxiv.").map(str::to_owned))
    {
        urls.push(format!("https://arxiv.org/abs/{d}"));
    }
    for l in work["locations"].as_array().into_iter().flatten() {
        for field in ["landing_page_url", "pdf_url"] {
            if let Some(u) = l[field].as_str() {
                urls.push(u.to_owned());
            }
        }
    }
    for u in urls {
        let Ok(u) = reqwest::Url::parse(&u) else {
            continue;
        };
        if !matches!(
            u.host_str(),
            Some("arxiv.org" | "www.arxiv.org" | "export.arxiv.org")
        ) {
            continue;
        }
        let id = u
            .path()
            .strip_prefix("/abs/")
            .or_else(|| u.path().strip_prefix("/pdf/"))
            .or_else(|| u.path().strip_prefix("/html/"));
        if let Some(id) = id {
            let id = id.trim_end_matches(".pdf");
            if !id.is_empty()
                && id.len() < 100
                && id
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || ".-/".contains(c))
                && !id.contains("..")
            {
                return Some(id.into());
            }
        }
    }
    None
}

fn store(
    lib: &Library,
    id: &str,
    source: &str,
    url: &str,
    lic: &str,
    bytes: &[u8],
    pieces: Vec<(String, String)>,
) -> Result<()> {
    let hash = format!("{:x}", Sha256::digest(bytes));
    let tx = lib.transaction()?;
    lib.conn.execute("DELETE FROM vectors WHERE passage IN (SELECT id FROM passages WHERE work=? AND kind='fulltext')",[id])?;
    lib.conn.execute(
        "DELETE FROM passages WHERE work=? AND kind='fulltext'",
        [id],
    )?;
    for (anchor, body) in pieces {
        lib.passage(id, "fulltext", &anchor, &body)?;
    }
    lib.conn.execute("INSERT INTO structured_documents VALUES(?1,?2,?3,?4,?5,'ok') ON CONFLICT(work) DO UPDATE SET source=?2,licence=?3,url=?4,sha256=?5,status='ok'",params![id,source,lic,url,hash])?;
    lib.conn.execute("INSERT INTO documents(work,url,licence,sha256,bytes,status) VALUES(?1,?2,?3,?4,?5,'ok') ON CONFLICT(work) DO UPDATE SET url=?2,licence=?3,sha256=?4,bytes=?5,status='ok',error=NULL",params![id,url,lic,hash,bytes.len() as i64])?;
    tx.commit()?;
    Ok(())
}

/// Discover the OA subset in bounded DOI batches. Cached catalogs include a
/// DOI-batch hash, so additions are discovered without invalidating old responses.
pub fn fetch(lib: &Library, limit: usize) -> Result<()> {
    ensure!((1..=100000).contains(&limit), "limit must be 1..100000");
    disk_check(&lib.root, 5)?;
    let dir = lib.root.join("raw/europepmc");
    fs::create_dir_all(&dir)?;
    let arxiv = lib.root.join("raw/arxiv");
    fs::create_dir_all(&arxiv)?;
    lib.conn.execute_batch("CREATE TABLE IF NOT EXISTS structured_attempts(work TEXT NOT NULL,source TEXT NOT NULL,status TEXT NOT NULL,error TEXT,PRIMARY KEY(work,source))")?;
    let mut stmt = lib.conn.prepare("SELECT w.id,w.doi,w.metadata FROM works w LEFT JOIN work_scope s ON s.work=w.id WHERE coalesce(s.accepted,1)=1 AND w.id NOT IN (SELECT work FROM structured_documents WHERE status='ok') ORDER BY w.depth,w.id")?;
    let rows: Vec<(String, Option<String>, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let dois: BTreeMap<String, String> = rows
        .iter()
        .filter_map(|(id, d, _)| d.as_ref().map(|d| (d.clone(), id.clone())))
        .collect();
    let pairs: Vec<_> = dois.iter().collect();
    let client = Client::builder()
        .timeout(Duration::from_secs(120))
        .build()?;
    let mut candidates = BTreeMap::new();
    for batch in pairs.chunks(80) {
        let query = format!(
            "({}) AND OPEN_ACCESS:Y",
            batch
                .iter()
                .map(|(d, _)| format!("DOI:\"{d}\""))
                .collect::<Vec<_>>()
                .join(" OR ")
        );
        let path = dir.join(format!(
            "catalog-{:x}.json",
            Sha256::digest(query.as_bytes())
        ));
        let data: Value = if path.exists() {
            serde_json::from_slice(&fs::read(path)?)?
        } else {
            let data: Value = client
                .get("https://www.ebi.ac.uk/europepmc/webservices/rest/search")
                .query(&[
                    ("query", query.as_str()),
                    ("format", "json"),
                    ("pageSize", "1000"),
                ])
                .send()?
                .error_for_status()?
                .json()?;
            fs::write(path, serde_json::to_vec(&data)?)?;
            std::thread::sleep(Duration::from_millis(150));
            data
        };
        ensure!(
            data["hitCount"].as_u64().unwrap_or(0) <= 1000,
            "Europe PMC DOI batch unexpectedly exceeds page size"
        );
        for r in data["resultList"]["result"]
            .as_array()
            .into_iter()
            .flatten()
        {
            if r["isOpenAccess"] != "Y" {
                continue;
            }
            if let (Some(d), Some(pmc)) = (
                r["doi"].as_str().and_then(|d| model::doi(d).ok()),
                r["pmcid"].as_str(),
            ) && pmc.starts_with("PMC")
                && pmc[3..].chars().all(|c| c.is_ascii_digit())
                && let Some(id) = dois.get(&d)
            {
                candidates.insert(id.clone(), pmc.to_owned());
            }
        }
    }
    crate::emit(
        &json!({"structured_discovery_works":rows.len(),"europepmc_oa_candidates":candidates.len()}),
    )?;
    let mut attempted = 0;
    let mut ok = 0;
    for (id, pmc) in &candidates {
        if attempted >= limit {
            break;
        }
        attempted += 1;
        disk_check(&lib.root, 1)?;
        let url = format!("https://www.ebi.ac.uk/europepmc/webservices/rest/{pmc}/fullTextXML");
        let result = (|| -> Result<()> {
            let path = dir.join(format!("{pmc}.xml"));
            let bytes = cached(&path, &url)?;
            let parsed = jats(&bytes);
            if parsed.is_err() {
                fs::remove_file(&path).context("remove unusable JATS cache")?;
            }
            let (lic, pieces) = parsed?;
            store(lib, id, "europepmc-jats", &url, &lic, &bytes, pieces)
        })();
        record(lib, id, "europepmc-jats", result)?;
        if lib.conn.query_row(
            "SELECT count(*) FROM structured_documents WHERE work=?",
            [id],
            |r| r.get::<_, i64>(0),
        )? > 0
        {
            ok += 1;
        }
        if attempted % 50 == 0 {
            eprintln!("Europe PMC attempted {attempted}; imported {ok}");
        }
        std::thread::sleep(Duration::from_millis(250));
    }
    for (id, _, metadata) in &rows {
        if attempted >= limit {
            break;
        }
        if lib.conn.query_row(
            "SELECT count(*) FROM structured_documents WHERE work=? AND status='ok'",
            [id],
            |r| r.get::<_, i64>(0),
        )? > 0
        {
            continue;
        }
        let work: Value = serde_json::from_str(metadata)?;
        let Some(aid) = arxiv_id(&work) else { continue };
        attempted += 1;
        let result = (|| -> Result<()> {
            let key = aid.replace('/', "_");
            let abs = cached(
                &arxiv.join(format!("{key}-abs.html")),
                &format!("https://arxiv.org/abs/{aid}"),
            )?;
            let abs = std::str::from_utf8(&abs)?;
            let doc = Html::parse_document(abs);
            let selector = Selector::parse(".abs-license a[href]").unwrap();
            let lic = doc
                .select(&selector)
                .filter_map(|a| a.value().attr("href"))
                .find_map(licence)
                .context("arXiv article has no recognized licence")?;
            let url = format!("https://arxiv.org/html/{aid}");
            let html = (|| -> Result<()> {
                let bytes = cached(&arxiv.join(format!("{key}.html")), &url)?;
                let doc = Html::parse_document(std::str::from_utf8(&bytes)?);
                let selector = Selector::parse(".ltx_document .ltx_para").unwrap();
                let mut pieces = Vec::new();
                for (n, p) in doc.select(&selector).enumerate() {
                    let body = p.text().collect::<Vec<_>>().join(" ");
                    for (c, body) in paragraph_chunks(&body).into_iter().enumerate() {
                        pieces.push((
                            format!(
                                "arxiv:{}:chunk{}",
                                p.value()
                                    .id()
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| format!("p{n}")),
                                c + 1
                            ),
                            body,
                        ));
                    }
                }
                ensure!(!pieces.is_empty(), "arXiv HTML has no paragraphs");
                store(lib, id, "arxiv-html", &url, &lic, &bytes, pieces)
            })();
            if let Err(error) = html {
                eprintln!("arXiv {aid}: {error}; trying PDF fallback");
                std::thread::sleep(Duration::from_secs(3));
                let url = format!("https://arxiv.org/pdf/{aid}");
                let path = arxiv.join(format!("{key}.pdf"));
                let bytes = cached(&path, &url)?;
                ensure!(bytes.starts_with(b"%PDF-"), "arXiv fallback is not PDF");
                store(
                    lib,
                    id,
                    "arxiv-pdf",
                    &url,
                    &lic,
                    &bytes,
                    text::pdf_chunks(&path)?,
                )?;
            }
            Ok(())
        })();
        record(lib, id, "arxiv-structured-first", result)?;
        std::thread::sleep(Duration::from_secs(3));
    }
    crate::emit(
        &json!({"structured_attempted":attempted,"europepmc_imported_this_run":ok,"failures":"structured_attempts table; PDF fallback remains eligible"}),
    )
}

fn record(lib: &Library, id: &str, source: &str, result: Result<()>) -> Result<()> {
    let (status, error) = match result {
        Ok(()) => ("ok", None),
        Err(e) => {
            eprintln!("{source} {id}: {e:#}");
            ("failed", Some(format!("{e:#}")))
        }
    };
    lib.conn.execute("INSERT INTO structured_attempts VALUES(?1,?2,?3,?4) ON CONFLICT(work,source) DO UPDATE SET status=?3,error=?4",params![id,source,status,error])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn structured_reading_order_and_licence() {
        assert_eq!(
            licence("Creative Commons Attribution Noncommercial License").as_deref(),
            Some("cc-by-nc")
        );
        assert_eq!(
            licence("Creative Commons CC-BY-NC 3.0 License").as_deref(),
            Some("cc-by-nc")
        );
        let xml = br#"<article><front><license href="https://creativecommons.org/licenses/by/4.0/"/></front><body><sec id="results"><p>The left column has a <italic>complete</italic> paragraph with enough words to form one unambiguous coherent passage.</p><p>The right column remains separate with its own scientific argument and never interleaves with the previous paragraph.</p></sec></body></article>"#;
        let (lic, p) = jats(xml).unwrap();
        assert_eq!(lic, "cc-by");
        assert_eq!(p.len(), 2);
        assert!(p[0].1.contains("complete paragraph"));
        assert!(!p[0].1.contains("right column"));
        assert!(p[1].0.starts_with("xml:results:p2"));
        assert_eq!(
            paragraph_chunks("Short scientific conclusion."),
            ["Short scientific conclusion."]
        );
        assert!(jats(b"<article><body><p>Unlicensed text</p></body></article>").is_err());
        assert!(arxiv_id(&json!({"doi":"https://doi.org/10.48550/arxiv.2211.17093"})).is_some());
    }
    #[test]
    fn replacing_pdf_removes_old_fts_and_vectors_atomically() {
        let temp = tempfile::tempdir().unwrap();
        let lib = Library::open(temp.path()).unwrap();
        lib.store_work(
            &json!({"id":"https://openalex.org/W1","title":"EEG source model"}),
            0,
            "test",
        )
        .unwrap();
        lib.passage("W1", "fulltext", "page-12:chunk-5", "interleaving_oldtoken")
            .unwrap();
        lib.conn
            .execute(
                "INSERT INTO vectors SELECT id,zeroblob(3072) FROM passages WHERE kind='fulltext'",
                [],
            )
            .unwrap();
        store(
            &lib,
            "W1",
            "europepmc-jats",
            "https://example.org/x.xml",
            "cc-by",
            b"xml",
            vec![("xml:discussion:p1".into(), "coherent_newtoken".into())],
        )
        .unwrap();
        assert!(
            crate::retrieval::lexical(&lib, "interleaving_oldtoken")
                .unwrap()
                .is_empty()
        );
        assert_eq!(
            crate::retrieval::lexical(&lib, "coherent_newtoken")
                .unwrap()
                .len(),
            1
        );
        assert_eq!(
            lib.conn
                .query_row("SELECT count(*) FROM vectors", [], |r| r.get::<_, i64>(0))
                .unwrap(),
            0
        );
    }
}
