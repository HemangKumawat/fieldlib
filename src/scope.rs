use crate::{db::Library, model};
use anyhow::Result;
use rusqlite::params;
use serde_json::Value;

/// A shared textual boundary, rather than the union of every seed's broad topics.
pub fn relevant(work: &Value) -> bool {
    let text = format!(
        "{} {}",
        work["title"].as_str().unwrap_or(""),
        model::abstract_text(&work["abstract_inverted_index"])
    )
    .to_lowercase();
    let words: Vec<_> = text.split(|c: char| !c.is_alphanumeric()).collect();
    let has = |terms: &[&str]| terms.iter().any(|t| text.contains(t));
    let token = |t| words.contains(&t);
    let brain = has(&[
        "brain",
        "neuro",
        "cortic",
        "epilep",
        "scalp",
        "electrophysiolog",
    ]);
    if brain
        && has(&[
            "source imag",
            "source local",
            "source reconstruct",
            "electromagnetic tomography",
            "electrical neuroimag",
            "cortical generator",
            "dipole model",
            "brain sources",
        ])
    {
        return true;
    }
    if has(&["signal space separation"]) && has(&["biomagnet", "magnetic"]) {
        return true;
    }
    if has(&["scalp"]) && has(&["subcortical", "cortical"]) && has(&["electrode"]) {
        return true;
    }
    if has(&[
        "magnetoenceph",
        "electromagnetic brain",
        "electromagnetic source imag",
        "electromagnetic extended sources",
        "electromagnetic spatio-temporal imaging",
        "neuromagnetic",
        "magnetic fields of the brain",
    ]) || token("meg")
        || (has(&["optically pumped", "optically-pumped", "atomic magnetomet"])
            && has(&["magnetomet", "biomagnet"]))
    {
        return true;
    }
    let eeg = token("eeg") || text.contains("electroenceph");
    let source = has(&[
        "source model",
        "localiz",
        "localis",
        "reconstruct",
        "source contribut",
        "invasive eeg",
        "fmri",
        "computer model",
        "basic principles",
        "source imag",
        "source anal",
        "source local",
        "source reconstruct",
        "source estim",
        "source space",
        "source-space",
        "brain source",
        "cortical source",
        "current source density",
        "finite element",
        "forward",
        "inverse",
        "head model",
        "headmodel",
        "conductiv",
        "dipole",
        "beamform",
        "volume conduct",
        "skull",
        "electrode model",
        "electrode loc",
        "electrode pos",
        "electrode chain",
        "eeg referenc",
        "electromagnetic tomography",
        "eloreta",
        "sloreta",
        "scalp projection",
    ]);
    let stimulation = has(&["transcranial"]) || token("tdcs") || token("tacs") || token("tes");
    (eeg && source)
        || (stimulation
            && has(&[
                "electric field",
                "current dens",
                "finite element",
                "conductiv",
                "skull",
                "montage optim",
                "head model",
                "anatomy",
            ]))
}

pub fn record(lib: &Library, id: &str, work: &Value, seed: bool) -> Result<()> {
    let rule = lib
        .setting("relevance_profile")?
        .unwrap_or_else(|| "unconfigured".into());
    lib.conn.execute("INSERT INTO work_scope(work,accepted,rule) VALUES(?1,?2,?3) ON CONFLICT(work) DO UPDATE SET accepted=?2,rule=?3", params![id,seed || matches(lib,work)?,if seed {"configured seed DOI"} else {&rule}])?;
    Ok(())
}

pub fn matches(lib: &Library, work: &Value) -> Result<bool> {
    Ok(match lib.setting("relevance_profile")?.as_deref() {
        Some("eeg-meg") => relevant(work),
        Some("seed-topics") => {
            let topics: std::collections::BTreeSet<String> =
                serde_json::from_str(&lib.setting("scope_topics")?.unwrap_or_else(|| "[]".into()))?;
            !model::topics(work).is_disjoint(&topics)
        }
        _ => true,
    })
}

pub fn refresh(lib: &Library) -> Result<()> {
    let config: Value = lib
        .setting("config")?
        .map(|s| serde_json::from_str(&s))
        .transpose()?
        .unwrap_or(Value::Null);
    let seeds: std::collections::BTreeSet<_> = config["seed_dois"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter_map(|d| model::doi(d).ok())
        .collect();
    let mut stmt = lib.conn.prepare("SELECT id,doi,metadata FROM works")?;
    let rows: Vec<(String, Option<String>, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<rusqlite::Result<_>>()?;
    let mut topics = std::collections::BTreeSet::new();
    for (_, doi, meta) in &rows {
        if doi.as_ref().is_some_and(|d| seeds.contains(d.as_str())) {
            topics.extend(model::topics(&serde_json::from_str::<Value>(meta)?));
        }
    }
    topics.extend(
        config["topic_ids"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .map(|t| format!("https://openalex.org/{t}")),
    );
    lib.set("scope_topics", &serde_json::to_string(&topics)?)?;
    let tx = lib.transaction()?;
    for (id, doi, meta) in rows {
        record(
            lib,
            &id,
            &serde_json::from_str(&meta)?,
            doi.as_ref().is_some_and(|d| seeds.contains(d.as_str())),
        )?;
    }
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[test]
    fn another_lab_uses_its_seed_topics() {
        let root = tempfile::tempdir().unwrap();
        let lib = Library::open(root.path()).unwrap();
        lib.set("relevance_profile", "seed-topics").unwrap();
        lib.set("scope_topics", r#"["https://openalex.org/T123"]"#)
            .unwrap();
        assert!(matches(&lib,&json!({"title":"Botanical root growth","topics":[{"id":"https://openalex.org/T123","score":0.8}]})).unwrap());
        assert!(!matches(&lib, &json!({"title":"EEG source model","topics":[]})).unwrap());
    }
    #[test]
    fn field_boundary() {
        for title in [
            "Theoretical advantages of a triaxial optically pumped magnetometer magnetoencephalography system",
            "Finite element EEG forward modelling",
            "Subject-specific electric field optimization for transcranial stimulation",
            "Bayesian reconstruction of extended brain sources",
            "Estimating electromagnetic extended sources",
            "Electromagnetic spatio-temporal imaging of neural generators",
            "TES electric field optimization",
        ] {
            assert!(relevant(&json!({"title":title})), "{title}");
        }
        for title in [
            "Finite elements for shell structures",
            "Subcortical volumes in schizophrenia",
            "Multicystic Biliary Hamartoma of the Liver",
            "tDCS improves working memory",
            "This study demonstrates finite element inversion of marine conductivity",
            "Numerical estimates for finite element saturated water flow",
        ] {
            assert!(!relevant(&json!({"title":title})), "{title}");
        }
    }
}
