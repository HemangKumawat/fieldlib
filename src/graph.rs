use crate::{corpus, db::Library, retrieval};
use anyhow::{Context, Result, ensure};
use rusqlite::params;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};

fn paper(lib: &Library, id: &str) -> Result<Value> {
    Ok(lib.conn.query_row("SELECT id,doi,title FROM works WHERE id=?",[id],|r| Ok(json!({
        "id":r.get::<_,String>(0)?,"doi":r.get::<_,Option<String>>(1)?,"title":r.get::<_,String>(2)?})))?)
}

pub fn near(lib: &Library, identifier: &str, k: usize) -> Result<Vec<Value>> {
    ensure!((1..=50).contains(&k), "k must be 1..50");
    let id = lib.resolve(identifier)?;
    let mut out = Vec::new();
    for (sql, relation) in [
        (
            "SELECT dst FROM edges JOIN works ON works.id=dst WHERE src=?1 ORDER BY works.year DESC,dst LIMIT ?2",
            "cites",
        ),
        (
            "SELECT src FROM edges JOIN works ON works.id=src WHERE dst=?1 ORDER BY works.year DESC,src LIMIT ?2",
            "cited_by",
        ),
    ] {
        let mut stmt = lib.conn.prepare(sql)?;
        for other in stmt.query_map(params![id, k as i64], |r| r.get::<_, String>(0))? {
            let mut p = paper(lib, &other?)?;
            p["relation"] = json!(relation);
            out.push(p);
        }
    }
    let mut stmt = lib.conn.prepare("SELECT vector FROM vectors JOIN passages ON passages.id=vectors.passage WHERE work=? ORDER BY anchor='abstract' DESC, passages.id LIMIT 1")?;
    let vec: Vec<u8> = stmt
        .query_row([&id], |r| r.get(0))
        .context("paper has no vector; run index")?;
    let mut seen = std::collections::HashSet::from([id]);
    let mut semantic = 0;
    for (passage, score) in retrieval::dense(lib, &corpus::decode(&vec)?)? {
        let other: String =
            lib.conn
                .query_row("SELECT work FROM passages WHERE id=?", [passage], |r| {
                    r.get(0)
                })?;
        if seen.insert(other.clone()) {
            let mut p = paper(lib, &other)?;
            p["relation"] = json!("semantic");
            p["cosine"] = json!((score * 10000.).round() / 10000.);
            out.push(p);
            semantic += 1;
            if semantic == k {
                break;
            }
        }
    }
    Ok(out)
}

pub fn path(lib: &Library, from: &str, to: &str, max_hops: usize) -> Result<Value> {
    ensure!((1..=12).contains(&max_hops), "max-hops must be 1..12");
    let start = lib.resolve(from)?;
    let end = lib.resolve(to)?;
    let mut queue = VecDeque::from([(start.clone(), 0)]);
    let mut previous: HashMap<String, (String, bool)> =
        HashMap::from([(start.clone(), (start.clone(), true))]);
    let mut found = false;
    let mut capped = false;
    let mut stmt = lib.conn.prepare("SELECT dst,1 FROM edges JOIN works w ON w.id=dst WHERE src=?1 UNION SELECT src,0 FROM edges JOIN works w ON w.id=src WHERE dst=?1 ORDER BY 1")?;
    while let Some((current, depth)) = queue.pop_front() {
        if current == end {
            found = true;
            break;
        }
        if depth == max_hops {
            continue;
        }
        if previous.len() >= 100_000 {
            capped = true;
            break;
        }
        for row in stmt.query_map([&current], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, bool>(1)?))
        })? {
            let (next, forward) = row?;
            if !previous.contains_key(&next) {
                previous.insert(next.clone(), (current.clone(), forward));
                queue.push_back((next, depth + 1));
            }
        }
    }
    if !found {
        return Ok(
            json!({"found":false,"within_hops":max_hops,"visited":previous.len(),"node_limit_reached":capped,"graph":"local citations, traversed in either direction"}),
        );
    }
    let mut reverse = vec![end.clone()];
    let mut current = end;
    while current != start {
        current = previous[&current].0.clone();
        reverse.push(current.clone());
    }
    reverse.reverse();
    let mut steps = Vec::new();
    for (i, id) in reverse.iter().enumerate() {
        let mut p = paper(lib, id)?;
        if i > 0 {
            p["previous_relation"] = json!(if previous[id].1 {
                "cites this"
            } else {
                "is cited by this"
            });
        }
        steps.push(p);
    }
    Ok(
        json!({"found":true,"hops":steps.len()-1,"papers":steps,"graph":"local citations, traversed in either direction"}),
    )
}
