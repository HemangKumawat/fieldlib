use fieldlib::{db::Library, graph, harvest, ledger, model::Config, retrieval};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

fn paper(n: usize, refs: &[usize]) -> Value {
    json!({"id":format!("https://openalex.org/W{n}"),"doi":format!("https://doi.org/10.1234/p{n}"),
        "title":format!("EEG finite element model {n}"),"publication_year":2024,
        "abstract_inverted_index":{"brain":[0],"conductivity":[1],"model":[2]},
        "topics":[{"id":"https://openalex.org/T1","score":0.9}],
        "referenced_works":refs.iter().map(|r|format!("https://openalex.org/W{r}")).collect::<Vec<_>>()})
}

#[test]
fn citation_queue_replaces_excluded_parents_without_reusing_old_pages() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    lib.store_work(&paper(1, &[]), 0, "test").unwrap();
    lib.store_work(&paper(2, &[]), 1, "test").unwrap();
    lib.conn.execute_batch("UPDATE work_scope SET accepted=0 WHERE work='W2'; INSERT INTO jobs(key,query,depth,page) VALUES('mixed','cites:W1|W2',2,3),('excluded','cites:W2',2,0),('kept','cites:W1',1,4)").unwrap();
    fieldlib::queue::compact(&lib).unwrap();
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM jobs WHERE done=0", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    assert_eq!(
        lib.conn
            .query_row(
                "SELECT page FROM jobs WHERE key LIKE '1-2-cites-scoped-%' AND done=0",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        0
    );
    assert_eq!(
        lib.conn
            .query_row(
                "SELECT page FROM jobs WHERE key='mixed' AND done=1",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        3
    );
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM queue_citation_scope", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    fieldlib::queue::compact(&lib).unwrap();
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM queue_citation_scope", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
}

#[test]
fn eeg_queue_retires_only_obsolete_inferred_topics() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    lib.set("relevance_profile", "eeg-meg").unwrap();
    lib.set("config", r#"{"topic_ids":["T1"]}"#).unwrap();
    lib.conn.execute_batch("INSERT INTO jobs(key,query,depth) VALUES('3-topic-T1','primary_topic.id:T1',2),('3-topic-T2','primary_topic.id:T2',2)").unwrap();
    fieldlib::queue::compact(&lib).unwrap();
    assert_eq!(
        lib.conn
            .query_row("SELECT key FROM jobs WHERE done=0", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "3-topic-T1"
    );
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM queue_retirement", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    fieldlib::queue::compact(&lib).unwrap();
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM queue_retirement", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
}

#[test]
fn queue_compaction_preserves_unique_unresolved_scoped_references() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    lib.store_work(&paper(1, &[2, 3, 4]), 1, "test").unwrap();
    lib.store_work(&paper(2, &[]), 2, "test").unwrap();
    for (key, query) in [
        ("1-2-refs-old-a", "openalex_id:W2|W3|W4"),
        ("1-2-refs-old-b", "openalex_id:W3|W4|W99"),
    ] {
        lib.conn
            .execute(
                "INSERT INTO jobs(key,query,depth) VALUES(?1,?2,2)",
                rusqlite::params![key, query],
            )
            .unwrap();
    }
    fieldlib::queue::compact(&lib).unwrap();
    let pending: String = lib
        .conn
        .query_row("SELECT query FROM jobs WHERE done=0", [], |r| r.get(0))
        .unwrap();
    assert_eq!(pending, "openalex_id:W3|W4");
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM queue_compaction", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        2
    );
    fieldlib::queue::compact(&lib).unwrap();
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM jobs WHERE done=0", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    lib.conn
        .execute(
            "INSERT INTO jobs(key,query,depth) VALUES('1-2-refs-later','openalex_id:W3',2)",
            [],
        )
        .unwrap();
    fieldlib::queue::compact(&lib).unwrap();
    assert_eq!(
        lib.conn
            .query_row("SELECT count(*) FROM jobs WHERE done=0", [], |r| r
                .get::<_, i64>(0))
            .unwrap(),
        1
    );
    assert_eq!(
        lib.conn
            .query_row("SELECT query FROM jobs WHERE done=0", [], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "openalex_id:W3|W4"
    );
}

#[test]
fn graph_is_directed_but_paths_can_traverse_both_directions() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    for (n, refs) in [(1, vec![2, 99]), (2, vec![3]), (3, vec![]), (4, vec![])] {
        lib.store_work(&paper(n, &refs), 0, "test").unwrap();
    }
    let p = graph::path(&lib, "10.1234/p1", "10.1234/p3", 4).unwrap();
    assert_eq!(p["hops"], 2);
    assert_eq!(p["papers"][1]["previous_relation"], "cites this");
    let p = graph::path(&lib, "10.1234/p3", "10.1234/p1", 4).unwrap();
    assert_eq!(p["hops"], 2);
    assert_eq!(p["papers"][1]["previous_relation"], "is cited by this");
    assert_eq!(graph::path(&lib, "W1", "W4", 4).unwrap()["found"], false);
    assert_eq!(graph::path(&lib, "W1", "W3", 1).unwrap()["found"], false);
    assert_eq!(graph::path(&lib, "W1", "W1", 1).unwrap()["hops"], 0);
    assert!(graph::path(&lib, "W1", "W99", 4).is_err());
}

#[test]
fn ledger_requires_real_evidence_and_run_receipts() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    lib.store_work(&paper(1, &[]), 0, "test").unwrap();
    assert!(ledger::add(&lib, "Claim", "hypothesis", &["W1".into()], &[]).is_err());
    assert!(ledger::add(&lib, "Claim", "verified", &["10.1234/p1".into()], &[]).is_err());
    assert!(
        ledger::add(
            &lib,
            "Claim",
            "hypothesis",
            &["10.1234/missing".into()],
            &[]
        )
        .is_err()
    );
    assert_eq!(lib.stats().unwrap()["findings"], 0);
    let row = ledger::add(
        &lib,
        "Claim",
        "verified",
        &["10.1234/p1".into()],
        &["run:test-1".into()],
    )
    .unwrap();
    assert_eq!(row["evidence_dois"], json!(["10.1234/p1"]));
    assert_eq!(row["run_ids"], json!(["run:test-1"]));
    assert_eq!(ledger::show(&lib, 1).unwrap(), row);
    assert!(ledger::list(&lib, Some("made-up"), 10).is_err());
    assert_eq!(ledger::list(&lib, Some("refuted"), 10).unwrap().len(), 0);
}

#[test]
fn imports_are_idempotent_and_search_is_literal() {
    let temp = tempfile::tempdir().unwrap();
    {
        let lib = Library::open(temp.path()).unwrap();
        assert!(lib.store_work(&paper(1, &[]), 2, "test").unwrap());
        assert!(!lib.store_work(&paper(1, &[]), 0, "test").unwrap());
    }
    let lib = Library::open(temp.path()).unwrap();
    assert_eq!(lib.stats().unwrap()["works"], 1);
    assert_eq!(lib.stats().unwrap()["passages"], 2);
    let rows = retrieval::search(&lib, "EEG: (\"conductivity\")", 5, "bm25").unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0]["doi"], "10.1234/p1");
    assert_eq!(rows[0]["anchor"], "abstract");
    assert!(retrieval::search(&lib, "", 5, "bm25").is_err());
}

#[test]
fn duplicate_dois_keep_citation_paths_and_external_ids() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    lib.store_work(&paper(1, &[]), 2, "test").unwrap();
    lib.store_work(&paper(3, &[2]), 1, "test").unwrap();
    let mut duplicate = paper(2, &[4]);
    duplicate["doi"] = json!("https://doi.org/10.1234/p1");
    assert!(!lib.store_work(&duplicate, 0, "test").unwrap());
    lib.store_work(&paper(4, &[]), 1, "test").unwrap();
    assert_eq!(lib.resolve("W2").unwrap(), "W1");
    assert_eq!(lib.stats().unwrap()["works"], 3);
    assert_eq!(lib.stats().unwrap()["duplicate_id_aliases"], 1);
    assert_eq!(graph::path(&lib, "W3", "W4", 4).unwrap()["hops"], 2);
    let mut bad = paper(5, &[]);
    bad["doi"] = json!("not a DOI");
    assert!(lib.store_work(&bad, 1, "test").unwrap());
    assert_eq!(lib.resolve("W5").unwrap(), "W5");
    assert_eq!(lib.stats().unwrap()["invalid_metadata_dois"], 1);
}

#[test]
fn harvest_resumes_from_cached_pages_without_replaying_data() {
    // TEST ARTIFACT ONLY: tiny synthetic API pages, never the live corpus.
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    let cfg = Config {
        field: "synthetic test".into(),
        relevance_profile: "seed-topics".into(),
        seed_dois: vec!["10.1234/p1".into()],
        author_ids: vec![],
        queries: vec![],
        topic_ids: vec![],
        pages_per_query: 10,
    };
    harvest::init(&lib, &cfg).unwrap();
    let raw = temp.path().join("raw/openalex");
    std::fs::create_dir_all(&raw).unwrap();
    let key = format!("{:x}", Sha256::digest(b"0-seeds-00000"));
    for (page, work, next) in [
        (0, paper(1, &[]), Some("next-page")),
        (1, paper(2, &[]), None),
    ] {
        std::fs::write(
            raw.join(format!("{key}-{page:05}.json")),
            serde_json::to_vec(&json!({"results":[work,{"id":"https://openalex.org/W99","title":null}],"meta":{"next_cursor":next}})).unwrap(),
        )
        .unwrap();
    }
    harvest::harvest(&lib, 1).unwrap();
    assert_eq!(lib.stats().unwrap()["works"], 1);
    assert_eq!(lib.stats().unwrap()["rejected_metadata_works"], 1);
    let cursor: String = lib
        .conn
        .query_row(
            "SELECT cursor FROM jobs WHERE key='0-seeds-00000'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(cursor, "page:2");
    harvest::harvest(&lib, 2).unwrap();
    assert_eq!(lib.stats().unwrap()["works"], 2);
    harvest::harvest(&lib, 2).unwrap();
    assert_eq!(lib.stats().unwrap()["passages"], 4);
    let different = Config {
        field: "other".into(),
        ..cfg.clone()
    };
    assert!(harvest::init(&lib, &different).is_err());
    let mut augmented = cfg.clone();
    augmented.seed_dois.push("10.1234/p3".into());
    harvest::init(&lib, &augmented).unwrap();
    let key = format!("0-seeds-extra-{:x}", Sha256::digest(b"10.1234/p3"));
    let hash = format!("{:x}", Sha256::digest(key.as_bytes()));
    std::fs::write(
        raw.join(format!("{hash}-00000.json")),
        serde_json::to_vec(&json!({"results":[paper(3,&[])],"meta":{"count":1}})).unwrap(),
    )
    .unwrap();
    harvest::harvest(&lib, 3).unwrap();
    assert_eq!(lib.stats().unwrap()["works"], 3);
    harvest::init(&lib, &augmented).unwrap();
    assert_eq!(
        lib.conn
            .query_row(
                "SELECT count(*) FROM jobs WHERE key LIKE '0-seeds-extra-%'",
                [],
                |r| r.get::<_, i64>(0)
            )
            .unwrap(),
        1
    );
    assert!(harvest::init(&lib, &cfg).is_err());
}

#[test]
fn cli_enforces_real_token_budget() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    lib.store_work(&paper(1, &[]), 0, "test").unwrap();
    let output = std::process::Command::new(env!("CARGO_BIN_EXE_fieldlib"))
        .arg("--root")
        .arg(temp.path())
        .args(["--budget", "128", "search", "EEG", "--mode", "bm25"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let text = String::from_utf8(output.stdout).unwrap();
    assert!(
        tiktoken_rs::cl100k_base()
            .unwrap()
            .encode_with_special_tokens(&text)
            .len()
            <= 128
    );
    for line in text.lines() {
        serde_json::from_str::<Value>(line).unwrap();
    }
}

#[test]
fn rejected_seed_batch_falls_back_without_losing_the_checkpoint() {
    let temp = tempfile::tempdir().unwrap();
    let lib = Library::open(temp.path()).unwrap();
    let cfg = Config {
        field: "synthetic batch test".into(),
        relevance_profile: "seed-topics".into(),
        seed_dois: vec!["10.1234/p1".into()],
        author_ids: vec![],
        queries: vec![],
        topic_ids: vec![],
        pages_per_query: 10,
    };
    harvest::init(&lib, &cfg).unwrap();
    let raw = temp.path().join("raw/openalex");
    std::fs::create_dir_all(&raw).unwrap();
    let batch = format!("{:x}", Sha256::digest(b"0-seeds-00000"));
    std::fs::write(
        raw.join(format!("{batch}-00000.json")),
        b"{\"split_seed_batch\":true}",
    )
    .unwrap();
    let single = format!("0-single-{:x}", Sha256::digest(b"10.1234/p1"));
    let single_hash = format!("{:x}", Sha256::digest(single.as_bytes()));
    std::fs::write(
        raw.join(format!("{single_hash}-00000.json")),
        serde_json::to_vec(&json!({"results":[paper(1,&[])],"meta":{"count":1}})).unwrap(),
    )
    .unwrap();
    harvest::harvest(&lib, 1).unwrap();
    assert_eq!(lib.stats().unwrap()["works"], 1);
    assert_eq!(lib.stats().unwrap()["harvest_jobs_pending"], 0);
}
