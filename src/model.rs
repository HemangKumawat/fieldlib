use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet};

pub fn doi(raw: &str) -> Result<String> {
    let lower = raw.trim().to_lowercase();
    let s = lower
        .strip_prefix("https://doi.org/")
        .or_else(|| lower.strip_prefix("http://doi.org/"))
        .or_else(|| lower.strip_prefix("doi:"))
        .unwrap_or(&lower);
    let (prefix, suffix) = s
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("expected DOI"))?;
    ensure!(
        prefix.starts_with("10.")
            && (7..=12).contains(&prefix.len())
            && prefix[3..].bytes().all(|c| c.is_ascii_digit()),
        "invalid DOI prefix"
    );
    ensure!(
        !suffix.is_empty()
            && s.len() <= 256
            && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            && !suffix.contains(['"', '\\', '|', '?', '#']),
        "invalid DOI suffix"
    );
    Ok(s.to_owned())
}

pub fn work_id(raw: &str) -> Result<String> {
    let id = raw.strip_prefix("https://openalex.org/").unwrap_or(raw);
    ensure!(
        id.starts_with('W') && id.len() > 1 && id[1..].bytes().all(|b| b.is_ascii_digit()),
        "invalid OpenAlex work id"
    );
    Ok(id.to_owned())
}

pub fn abstract_text(value: &Value) -> String {
    let mut positions = BTreeMap::new();
    if let Some(words) = value.as_object() {
        for (word, offsets) in words {
            for offset in offsets.as_array().into_iter().flatten() {
                if let Some(n) = offset.as_u64().filter(|n| *n < 50_000) {
                    positions.entry(n).or_insert(word.as_str());
                }
            }
        }
    }
    positions.values().copied().collect::<Vec<_>>().join(" ")
}

pub fn topics(work: &Value) -> BTreeSet<String> {
    work["topics"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|t| t["score"].as_f64().unwrap_or(0.) >= 0.2)
        .filter_map(|t| t["id"].as_str().map(str::to_owned))
        .collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Config {
    pub field: String,
    #[serde(default = "default_relevance")]
    pub relevance_profile: String,
    pub seed_dois: Vec<String>,
    #[serde(default)]
    pub author_ids: Vec<String>,
    pub queries: Vec<String>,
    #[serde(default)]
    pub topic_ids: Vec<String>,
    #[serde(default = "default_pages")]
    pub pages_per_query: usize,
}
fn default_pages() -> usize {
    40
}
fn default_relevance() -> String {
    "seed-topics".into()
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            ["seed-topics", "eeg-meg"].contains(&self.relevance_profile.as_str()),
            "unknown relevance profile"
        );
        ensure!(
            !self.field.trim().is_empty() && self.field.len() <= 100,
            "field is required"
        );
        ensure!(!self.seed_dois.is_empty(), "supply seed DOIs");
        for d in &self.seed_dois {
            doi(d)?;
        }
        for id in &self.author_ids {
            ensure!(
                id.starts_with('A') && id.len() > 1 && id[1..].bytes().all(|b| b.is_ascii_digit()),
                "invalid author id"
            );
        }
        ensure!(
            (1..=100).contains(&self.pages_per_query),
            "pages_per_query must be 1..100 for anonymous OpenAlex basic paging"
        );
        for q in &self.queries {
            ensure!(!q.trim().is_empty() && q.len() <= 500, "invalid query");
        }
        for id in &self.topic_ids {
            if !id.starts_with('T') || !id[1..].bytes().all(|c| c.is_ascii_digit()) || id.len() < 2
            {
                bail!("invalid topic id");
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn identifiers_and_abstract() {
        assert_eq!(
            doi("https://doi.org/10.1002/HBM.26810").unwrap(),
            "10.1002/hbm.26810"
        );
        assert!(doi("10.1002/(SICI)1097-0193(1999)8:4<209::AID-HBM5>3.0.CO;2-0").is_ok());
        for bad in [
            "../x",
            "10.1/x",
            "10.1234/a b",
            "10.1234/x|y",
            "10.1234/x\nq",
        ] {
            assert!(doi(bad).is_err());
        }
        assert!(work_id("W12/../../secret").is_err());
        assert_eq!(
            abstract_text(&json!({"brain":[1], "A":[0], "model":[2]})),
            "A brain model"
        );
        assert_eq!(abstract_text(&Value::Null), "");
    }
}
