use crate::{
    db::Library,
    harvest::disk_check,
    model::{Config, doi},
};
use anyhow::{Context, Result, bail, ensure};
use reqwest::{Url, blocking::Client, redirect::Policy};
use rusqlite::params;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::Read,
    net::{IpAddr, ToSocketAddrs},
    process::Command,
    time::Duration,
};

pub fn licence(s: &str) -> bool {
    matches!(
        s,
        "cc0"
            | "public-domain"
            | "cc-by"
            | "cc-by-sa"
            | "cc-by-nc"
            | "cc-by-nc-sa"
            | "cc-by-nd"
            | "cc-by-nc-nd"
    )
}

pub fn location(work: &Value) -> Option<(String, String)> {
    std::iter::once(&work["best_oa_location"])
        .chain(work["locations"].as_array().into_iter().flatten())
        .filter(|l| l["is_oa"].as_bool() == Some(true))
        .find_map(|l| {
            let lic = l["license"].as_str()?;
            let url = l["pdf_url"].as_str()?;
            (licence(lic) && url.starts_with("https://")).then(|| (url.to_owned(), lic.to_owned()))
        })
}

fn public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => {
            !ip.is_private()
                && !ip.is_loopback()
                && !ip.is_link_local()
                && !ip.is_unspecified()
                && !ip.is_broadcast()
                && !ip.is_multicast()
                && !ip.is_documentation()
                && ip.octets()[0] != 0
                && !(ip.octets()[0] == 100 && (64..=127).contains(&ip.octets()[1]))
                && ip.octets()[0] < 224
                && !(ip.octets()[0] == 198 && matches!(ip.octets()[1], 18 | 19))
        }
        IpAddr::V6(ip) => match ip.to_ipv4_mapped() {
            Some(v4) => public(IpAddr::V4(v4)),
            None => {
                let s = ip.segments();
                (s[0] & 0xe000) == 0x2000                      // global unicast only
                    && !(s[0] == 0x2001 && s[1] < 0x0200)      // 2001::/23 protocol block (Teredo, ORCHID, benchmarking)
                    && !(s[0] == 0x2001 && s[1] == 0x0db8)     // documentation
                    && s[0] != 0x2002                          // 6to4 embeds an IPv4 address
                    && !(s[0] == 0x3fff && s[1] < 0x1000) // 3fff::/20 documentation
            }
        },
    }
}

pub fn download_bytes(url: &str) -> Result<Vec<u8>> {
    let mut url = Url::parse(url)?;
    for _ in 0..6 {
        ensure!(
            url.scheme() == "https"
                && url.username().is_empty()
                && url.password().is_none()
                && url.port_or_known_default() == Some(443),
            "OA URL must use public HTTPS without credentials"
        );
        let host = url.host_str().context("OA URL has no host")?;
        let addrs: Vec<_> = (host, 443).to_socket_addrs()?.collect();
        ensure!(
            !addrs.is_empty() && addrs.iter().all(|a| public(a.ip())),
            "OA URL resolves to a nonpublic address"
        );
        // Pin checked DNS answers; validate every redirect before making its request.
        let client = Client::builder()
            .timeout(Duration::from_secs(120))
            .redirect(Policy::none())
            .no_proxy()
            .resolve_to_addrs(host, &addrs)
            .user_agent("fieldlib/0.1 anonymous OA reader")
            .build()?;
        let response = client.get(url.clone()).send()?;
        if response.status().is_redirection() {
            url = url.join(
                response
                    .headers()
                    .get("location")
                    .context("redirect without location")?
                    .to_str()?,
            )?;
            continue;
        }
        let mut reader = response.error_for_status()?.take(30 * 1024 * 1024 + 1);
        let mut bytes = Vec::new();
        reader.read_to_end(&mut bytes)?;
        ensure!(
            bytes.len() <= 30 * 1024 * 1024,
            "OA document exceeds 30 MiB limit"
        );
        return Ok(bytes);
    }
    bail!("too many OA redirects")
}

pub fn chunks(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (page, body) in text.split('\x0c').enumerate() {
        let words: Vec<_> = body.split_whitespace().collect();
        let mut parts: Vec<&[&str]> = words.chunks(180).collect();
        // A tail under 12 words joins the chunk before it; alone on a page it is noise.
        if parts.len() > 1 && parts[parts.len() - 1].len() < 12 {
            parts.pop();
            let last = parts.len() - 1;
            parts[last] = &words[last * 180..];
        }
        for (chunk, ws) in parts.iter().enumerate() {
            if ws.len() >= 12 {
                out.push((
                    format!("page-{}:chunk-{}", page + 1, chunk + 1),
                    ws.join(" "),
                ));
            }
        }
    }
    out
}

pub fn pdf_chunks(path: &std::path::Path) -> Result<Vec<(String, String)>> {
    let converted = Command::new("timeout")
        .args(["120", "pdftotext", "-enc", "UTF-8"])
        .arg(path)
        .arg("-")
        .output()?;
    ensure!(converted.status.success(), "pdftotext failed");
    let pieces = chunks(&String::from_utf8(converted.stdout)?);
    ensure!(!pieces.is_empty(), "no extractable PDF text");
    Ok(pieces)
}

/// Upgrade cached v1 PDFs without downloading or replacing structured text.
pub fn repair(lib: &Library) -> Result<()> {
    lib.conn
        .execute_batch("CREATE TABLE IF NOT EXISTS pdf_reading_order(work TEXT PRIMARY KEY)")?;
    let mut stmt=lib.conn.prepare("SELECT work FROM documents WHERE status='ok' AND work NOT IN (SELECT work FROM structured_documents WHERE status='ok') AND work NOT IN (SELECT work FROM pdf_reading_order)")?;
    let ids = stmt
        .query_map([], |r| r.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for id in &ids {
        // IDs originate in validated OpenAlex records, never arbitrary paths.
        crate::model::work_id(id)?;
        let pieces = pdf_chunks(&lib.root.join("raw/pdf").join(format!("{id}.pdf")))?;
        let tx = lib.transaction()?;
        lib.conn.execute("DELETE FROM vectors WHERE passage IN (SELECT id FROM passages WHERE work=? AND kind='fulltext')",[id])?;
        lib.conn.execute(
            "DELETE FROM passages WHERE work=? AND kind='fulltext'",
            [id],
        )?;
        for (anchor, body) in pieces {
            lib.passage(id, "fulltext", &anchor, &body)?;
        }
        lib.conn
            .execute("INSERT INTO pdf_reading_order VALUES(?)", [id])?;
        tx.commit()?;
    }
    crate::emit(
        &serde_json::json!({"cached_pdfs_repaired":ids.len(),"reading_order":"pdftotext default; structured text preserved"}),
    )
}

fn record_failure(
    lib: &Library,
    id: &str,
    url: &str,
    lic: &str,
    err: &anyhow::Error,
) -> Result<()> {
    let error = err.to_string();
    eprintln!("OA fetch {id}: {error}");
    lib.conn.execute("INSERT INTO documents(work,url,licence,status,error) VALUES(?1,?2,?3,'failed',?4) ON CONFLICT(work) DO UPDATE SET status='failed',error=?4",params![id,url,lic,error])?;
    if err
        .downcast_ref::<reqwest::Error>()
        .is_some_and(|e| e.status() == Some(reqwest::StatusCode::TOO_MANY_REQUESTS))
    {
        bail!(
            "OA provider returned HTTP 429; checkpoint saved. Respect the provider's retry window before resuming fetch"
        );
    }
    Ok(())
}

pub fn fetch(lib: &Library, limit: usize) -> Result<()> {
    ensure!((1..=100_000).contains(&limit), "limit must be 1..100000");
    disk_check(&lib.root, 5)?;
    fs::create_dir_all(lib.root.join("raw/pdf"))?;
    lib.conn
        .execute_batch("CREATE TABLE IF NOT EXISTS pdf_reading_order(work TEXT PRIMARY KEY)")?;
    let mut stmt = lib.conn.prepare("SELECT id,metadata,doi FROM works WHERE id NOT IN (SELECT work FROM work_scope WHERE accepted=0) AND id NOT IN (SELECT work FROM documents WHERE status='ok') ORDER BY depth,id")?;
    let rows: Vec<(String, String, Option<String>)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let cfg: Config = serde_json::from_str(&lib.setting("config")?.context("run init first")?)?;
    let seeds: std::collections::BTreeSet<_> = cfg
        .seed_dois
        .iter()
        .map(|d| doi(d))
        .collect::<Result<_>>()?;
    let mut rows: Vec<_> = rows
        .into_iter()
        .map(|(id, metadata, doi)| {
            let work: Value = serde_json::from_str(&metadata)?;
            let seeded = doi.is_some_and(|d| seeds.contains(&d));
            Ok((!seeded, id, work))
        })
        .collect::<Result<_>>()?;
    rows.sort_by_key(|a| a.0);
    let mut attempted = 0;
    let mut succeeded = 0;
    let mut failed = 0;
    for (_, id, work) in rows {
        let Some((url, lic)) = location(&work) else {
            continue;
        };
        if attempted >= limit {
            break;
        }
        disk_check(&lib.root, 1)?;
        attempted += 1;
        let result = (|| -> Result<(String, usize)> {
            let path = lib.root.join("raw/pdf").join(format!("{id}.pdf"));
            let bytes = if path.exists() {
                fs::read(&path)?
            } else {
                let bytes = download_bytes(&url)?;
                ensure!(bytes.starts_with(b"%PDF-"), "OA response is not a PDF");
                let tmp = path.with_extension("tmp");
                fs::write(&tmp, &bytes)?;
                fs::rename(&tmp, &path)?;
                bytes
            };
            let hash = format!("{:x}", Sha256::digest(&bytes));
            let pieces = pdf_chunks(&path)?;
            let tx = lib.transaction()?;
            for (anchor, body) in pieces {
                lib.passage(&id, "fulltext", &anchor, &body)?;
            }
            lib.conn.execute("INSERT INTO documents(work,url,licence,sha256,bytes,status) VALUES(?1,?2,?3,?4,?5,'ok') ON CONFLICT(work) DO UPDATE SET sha256=?4,bytes=?5,status='ok',error=NULL",params![id,url,lic,hash,bytes.len() as i64])?;
            lib.conn
                .execute("INSERT OR IGNORE INTO pdf_reading_order VALUES(?)", [&id])?;
            tx.commit()?;
            Ok((hash, bytes.len()))
        })();
        match result {
            Ok((hash, bytes)) => {
                succeeded += 1;
                eprintln!(
                    "{}",
                    serde_json::json!({"work":id,"licence":lic,"bytes":bytes,"sha256":hash})
                );
            }
            Err(err) => {
                failed += 1;
                record_failure(lib, &id, &url, &lic, &err)?;
            }
        }
        std::thread::sleep(Duration::from_secs(1));
    }
    crate::emit(
        &serde_json::json!({"attempted":attempted,"succeeded":succeeded,"failed":failed,"failures_recorded":true}),
    )?;
    ensure!(
        succeeded > 0 || attempted == 0,
        "every OA fetch failed; see documents.error"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn rate_limit_stops_after_durable_failure_but_forbidden_continues() {
        use std::io::Write;
        let root = tempfile::tempdir().unwrap();
        let lib = Library::open(root.path()).unwrap();
        lib.store_work(
            &json!({"id":"https://openalex.org/W1","title":"EEG source model"}),
            0,
            "test",
        )
        .unwrap();
        for status in [403, 429] {
            let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
            let url = format!("http://{}/", listener.local_addr().unwrap());
            let server = std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                stream
                    .set_read_timeout(Some(Duration::from_secs(2)))
                    .unwrap();
                assert!(stream.read(&mut [0; 4096]).unwrap() > 0);
                write!(stream,"HTTP/1.1 {status} Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").unwrap();
            });
            let error: anyhow::Error = Client::builder()
                .no_proxy()
                .timeout(Duration::from_secs(2))
                .build()
                .unwrap()
                .get(&url)
                .send()
                .unwrap()
                .error_for_status()
                .unwrap_err()
                .into();
            let result = record_failure(&lib, "W1", &url, "cc-by", &error);
            server.join().unwrap();
            assert_eq!(result.is_err(), status == 429);
            let (state, message): (String, String) = lib
                .conn
                .query_row(
                    "SELECT status,error FROM documents WHERE work='W1'",
                    [],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(state, "failed");
            assert!(message.contains(&status.to_string()));
        }
    }
    #[test]
    fn licence_and_anchors() {
        assert!(!licence("all-rights-reserved"));
        assert!(
            location(
                &json!({"best_oa_location":{"is_oa":true,"pdf_url":"https://example.org/x.pdf"}})
            )
            .is_none()
        );
        assert!(location(&json!({"best_oa_location":{"is_oa":true,"license":"cc-by","pdf_url":"https://example.org/x.pdf"}})).is_some());
        let body = "one two three four five six seven eight nine ten eleven twelve";
        let p = chunks(&format!("{body}\x0c{body}"));
        assert_eq!(p[1].0, "page-2:chunk-1");
        for ip in [
            "127.0.0.1",
            "10.0.0.1",
            "100.64.0.1",
            "169.254.1.1",
            "::1",
            "::ffff:127.0.0.1",
            "fc00::1",
        ] {
            assert!(!public(ip.parse().unwrap()));
        }
        assert!(public("1.1.1.1".parse().unwrap()));
    }
    #[test]
    fn ipv6_global_unicast_is_public_and_special_ranges_are_not() {
        for ip in [
            "2001:4860:4860::8888",
            "2a01:4f8::1",
            "2606:4700:4700::1111",
        ] {
            assert!(public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "2001:db8::1",
            "2001::1",
            "2001:10::1",
            "2002:7f00:1::1",
            "3fff::1",
            "fe80::1",
            "fc00::1",
            "::1",
            "::ffff:10.0.0.1",
            "64:ff9b::a00:1",
        ] {
            assert!(!public(ip.parse().unwrap()), "{ip}");
        }
    }
    #[test]
    fn short_page_tail_joins_the_previous_chunk() {
        let page: Vec<String> = (0..185).map(|i| format!("w{i}")).collect();
        let p = chunks(&page.join(" "));
        assert_eq!(p.len(), 1);
        assert!(p[0].1.ends_with("w184"));
        assert!(chunks("too few words here").is_empty());
    }
}
