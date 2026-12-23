//! Seeded SplitMix64 property fuzz over fieldlib's public, network-free API.
//! `text::public` (IPv4/IPv6 filter) is private: it stays covered by text.rs unit tests.
use fieldlib::{corpus, db::Library, graph, model, retrieval, scope, structured, text};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet, VecDeque, hash_map::Entry};

type Row = (String, String, Option<Value>);

struct SplitMix64(u64);
impl SplitMix64 {
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next_u64() % n as u64) as usize
    }
    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
    fn unit(&mut self) -> f32 {
        (self.next_u64() >> 40) as f32 / (1_u32 << 24) as f32
    }
}

const WORDS: [&str; 30] = [
    "eeg",
    "MEG",
    "source",
    "dipole",
    "skull",
    "brain",
    "électrode",
    "Straße",
    "ΣΊΣΥΦΟΣ",
    "İstanbul",
    "脳波",
    "🧠",
    "e\u{301}",
    "ſ",
    "\u{212a}elvin",
    "١٢٣",
    "Ⅻ",
    "a\u{200d}b",
    "\u{feff}x",
    "\"",
    "OR",
    "NEAR",
    "*",
    "(",
    "-",
    ":",
    "\0",
    "^",
    "localization",
    "finite",
];
const SPACES: [&str; 10] = [
    " ", "  ", "\t", "\n", "\r\n", "\u{a0}", "\u{3000}", "\u{2028}", "\u{85}", "\u{b}",
];
const EXACT: [&str; 8] = [
    "cc0",
    "public-domain",
    "cc-by",
    "cc-by-sa",
    "cc-by-nc",
    "cc-by-nc-sa",
    "cc-by-nd",
    "cc-by-nc-nd",
];
const ARXIV: &str = "arxiv-nonexclusive-distrib:private-reading";

fn page(rng: &mut SplitMix64, words: usize) -> (String, Vec<&'static str>) {
    let picked: Vec<&'static str> = (0..words).map(|_| *rng.pick(&WORDS)).collect();
    let mut s = String::new();
    if rng.below(3) == 0 {
        s.push_str(rng.pick(&SPACES));
    }
    for (i, w) in picked.iter().enumerate() {
        if i > 0 {
            s.push_str(rng.pick(&SPACES));
        }
        s.push_str(w);
    }
    if rng.below(3) == 0 {
        s.push_str(rng.pick(&SPACES));
    }
    (s, picked)
}

/// Closed form of `text::chunks` per page: 180-word chunks, a tail under 12 joins its predecessor.
fn sizes(w: usize) -> Vec<usize> {
    if w < 12 {
        return Vec::new();
    }
    let (full, rest) = (w / 180, w % 180);
    let mut out = vec![180; full];
    if rest >= 12 || full == 0 {
        out.push(rest);
    } else if let Some(last) = out.last_mut() {
        *last += rest;
    }
    out
}

#[test]
fn chunks_match_closed_form_oracle_and_preserve_every_word() {
    const EDGES: [usize; 16] = [
        0, 1, 11, 12, 13, 179, 180, 181, 191, 192, 359, 360, 361, 371, 372, 540,
    ];
    let mut rng = SplitMix64(0xC40C5);
    for case in 0..10_000 {
        let (mut text, mut want) = (String::new(), Vec::new());
        for p in 0..1 + rng.below(4) {
            let w = if rng.below(2) == 0 {
                *rng.pick(&EDGES)
            } else {
                rng.below(420)
            };
            let (body, words) = page(&mut rng, w);
            if p > 0 {
                text.push('\x0c');
            }
            text.push_str(&body);
            let mut at = 0;
            for (c, n) in sizes(w).into_iter().enumerate() {
                want.push((
                    format!("page-{}:chunk-{}", p + 1, c + 1),
                    words[at..at + n].join(" "),
                ));
                at += n;
            }
            assert!(w < 12 || at == w, "case {case}: oracle dropped words");
        }
        let got = text::chunks(&text);
        assert_eq!(got, want, "case {case}");
        assert_eq!(text::chunks(&text), got, "case {case}: nondeterministic");
        assert!(
            got.iter()
                .all(|(_, b)| (12..=191).contains(&b.split(' ').count())),
            "case {case}"
        );
    }
}

#[test]
fn short_tail_boundaries_are_exact() {
    let cases: [(usize, &[usize]); 10] = [
        (11, &[]),
        (12, &[12]),
        (180, &[180]),
        (181, &[181]),
        (191, &[191]),
        (192, &[180, 12]),
        (360, &[180, 180]),
        (361, &[180, 181]),
        (371, &[180, 191]),
        (372, &[180, 180, 12]),
    ];
    for (w, want) in cases {
        let words: Vec<String> = (0..w).map(|i| format!("w{i}")).collect();
        let got = text::chunks(&format!("\x0c{}", words.join(" ")));
        let lens: Vec<usize> = got.iter().map(|(_, b)| b.split(' ').count()).collect();
        assert_eq!(lens, want, "{w} words");
        assert_eq!(sizes(w), want, "{w} words: oracle");
        for (c, (anchor, _)) in got.iter().enumerate() {
            assert_eq!(anchor, &format!("page-2:chunk-{}", c + 1));
        }
        if let Some((_, last)) = got.last() {
            assert!(
                last.ends_with(&format!(" w{}", w - 1)),
                "{w} words: tail lost"
            );
        }
    }
}

#[test]
fn doi_and_work_id_normalize_idempotently() {
    const FORMS: [&str; 6] = [
        "",
        "https://doi.org/",
        "HTTPS://DOI.ORG/",
        "doi:",
        "DOI:",
        " \t",
    ];
    const SAFE: [&str; 14] = [
        "abc", "X", "-", "_", ".", "(", ")", ";", "<>", "1999", "Straße", "İ", "脳", "e\u{301}",
    ];
    const UNSAFE: [&str; 9] = [" ", "\"", "\\", "|", "?", "#", "\n", "\u{7f}", "\u{a0}"];
    let mut rng = SplitMix64(0xD01);
    let (mut accepted, mut ids) = (0, 0);
    for case in 0..10_000 {
        let reg: String = (0..1 + rng.below(11))
            .map(|_| char::from(b'0' + rng.below(10) as u8))
            .collect();
        let mut suffix: String = (0..rng.below(7)).map(|_| *rng.pick(&SAFE)).collect();
        let dirty = rng.below(3) == 0;
        if dirty {
            suffix.push_str(rng.pick(&UNSAFE));
            suffix.push('z');
        }
        let raw = format!("{}10.{reg}/{suffix}", rng.pick(&FORMS));
        let want = format!("10.{reg}/{suffix}").to_lowercase();
        let clean =
            (4..=9).contains(&reg.len()) && !suffix.is_empty() && !dirty && want.len() <= 256;
        let got = model::doi(&raw);
        assert_eq!(
            got.as_ref().ok(),
            clean.then_some(&want),
            "case {case}: {raw:?}"
        );
        if let Ok(s) = &got {
            accepted += 1;
            assert_eq!(
                model::doi(s).as_ref().ok(),
                Some(s),
                "case {case}: not idempotent"
            );
            assert!(
                s.starts_with("10.") && !s.chars().any(|c| c.is_whitespace() || c.is_control())
            );
        }
        let id = format!(
            "{}{}{}",
            rng.pick(&["", "https://openalex.org/", "https://openalex.org/x/"]),
            rng.pick(&["W", "w", "", "WW"]),
            rng.pick(&[reg.as_str(), "", "١٢", "12/../x", "7\0"]),
        );
        let bare = id.strip_prefix("https://openalex.org/").unwrap_or(&id);
        let ok = bare.len() > 1
            && bare.starts_with('W')
            && bare[1..].bytes().all(|b| b.is_ascii_digit());
        assert_eq!(
            model::work_id(&id).ok().as_deref(),
            ok.then_some(bare),
            "case {case}: {id:?}"
        );
        ids += usize::from(ok);
    }
    assert!(
        accepted > 2000 && ids > 200,
        "vacuous: {accepted} DOIs, {ids} ids"
    );
}

#[test]
fn query_and_licence_parsers_are_total_literal_and_consistent() {
    const BITS: [&str; 14] = [
        "creativecommons.org/",
        "licenses/",
        "by",
        "-nc",
        "-nd",
        "-sa",
        "/",
        "cc-",
        "CC-",
        "publicdomain/zero/",
        "arxiv.org/licenses/nonexclusive-distrib",
        "Attribution-NonCommercial",
        "creative commons attribution license",
        "\u{212a}",
    ];
    let mut rng = SplitMix64(0x11CE);
    let mut found = 0;
    for case in 0..10_000 {
        let raw: String = (0..rng.below(8))
            .map(|_| {
                if rng.below(4) == 0 {
                    *rng.pick(&WORDS)
                } else {
                    *rng.pick(&BITS)
                }
            })
            .collect();
        let got = structured::licence(&raw);
        assert_eq!(
            got,
            structured::licence(&raw.to_ascii_uppercase()),
            "case {case}: {raw:?}"
        );
        if let Some(code) = &got {
            found += 1;
            assert!(
                EXACT.contains(&code.as_str()) || code == ARXIV,
                "case {case}: {code}"
            );
            assert_eq!(text::licence(code), code != ARXIV, "case {case}: {code}");
        }
        let v = *rng.pick(&EXACT);
        let s = match rng.below(4) {
            0 => v.to_uppercase(),
            1 => format!("{v} "),
            2 => v.replace('-', "_"),
            _ => v.to_owned(),
        };
        assert_eq!(
            text::licence(&s),
            EXACT.contains(&s.as_str()),
            "case {case}: {s:?}"
        );
        let query: String = (0..rng.below(120))
            .map(|_| format!("{}{}", rng.pick(&WORDS), rng.pick(&SPACES)))
            .collect();
        let (mut terms, mut cur) = (Vec::new(), String::new());
        for c in query.chars().chain(std::iter::once(' ')) {
            if c.is_alphanumeric() {
                cur.push(c);
            } else if !cur.is_empty() {
                terms.push(format!("\"{}\"", std::mem::take(&mut cur)));
            }
        }
        terms.truncate(80);
        assert_eq!(
            retrieval::lexical_query(&query),
            terms.join(" OR "),
            "case {case}"
        );
    }
    assert!(found > 1000, "vacuous: {found} licences recognised");
}

#[test]
fn location_abstract_and_topics_match_oracles_on_hostile_json() {
    let oa = [json!(true), json!(false), json!("true"), Value::Null];
    let lic = [
        json!("cc-by"),
        json!("CC-BY"),
        json!("cc0"),
        json!("mit"),
        Value::Null,
        json!(7),
    ];
    let url = [
        json!("https://x.org/a.pdf"),
        json!("http://x.org/a.pdf"),
        json!("HTTPS://x.org"),
        Value::Null,
    ];
    let off = [
        json!(0),
        json!(3),
        json!(49_999),
        json!(50_000),
        json!(-1),
        json!(1.5),
        json!("2"),
        json!(u64::MAX),
    ];
    let scores = [
        (json!(0.2), true),
        (json!(0.199_999), false),
        (json!(1e308), true),
        (json!(-1), false),
        (json!("0.9"), false),
        (Value::Null, false),
    ];
    let mut rng = SplitMix64(0x10C);
    for case in 0..10_000 {
        let locs: Vec<Value> = (0..rng.below(4))
            .map(|_| json!({"is_oa": rng.pick(&oa), "license": rng.pick(&lic), "pdf_url": rng.pick(&url)}))
            .collect();
        let best =
            json!({"is_oa": rng.pick(&oa), "license": rng.pick(&lic), "pdf_url": rng.pick(&url)});
        let kind = rng.below(3);
        let work = match kind {
            0 => json!({"best_oa_location": &best, "locations": &locs}),
            1 => json!({"locations": &locs}),
            _ => json!({"best_oa_location": &best, "locations": {"not": "an array"}}),
        };
        let mut cands: Vec<&Value> = Vec::new();
        if kind != 1 {
            cands.push(&best);
        }
        if kind != 2 {
            cands.extend(&locs);
        }
        let want = cands.iter().find_map(|l| {
            let ok = l["is_oa"] == json!(true)
                && l["license"].as_str().is_some_and(text::licence)
                && l["pdf_url"]
                    .as_str()
                    .is_some_and(|u| u.starts_with("https://"));
            ok.then(|| {
                (
                    l["pdf_url"].as_str().unwrap().to_owned(),
                    l["license"].as_str().unwrap().to_owned(),
                )
            })
        });
        assert_eq!(text::location(&work), want, "case {case}: {work}");
        let mut index = serde_json::Map::new();
        for _ in 0..rng.below(6) {
            let offs: Vec<Value> = (0..rng.below(4)).map(|_| rng.pick(&off).clone()).collect();
            index.insert(rng.pick(&WORDS).to_string(), Value::Array(offs));
        }
        let mut at = BTreeMap::new();
        for (w, o) in &index {
            for n in o
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_u64)
                .filter(|n| *n < 50_000)
            {
                at.entry(n).or_insert(w.as_str());
            }
        }
        let want = at.into_values().collect::<Vec<_>>().join(" ");
        assert_eq!(
            model::abstract_text(&Value::Object(index)),
            want,
            "case {case}"
        );
        let picks: Vec<usize> = (0..rng.below(5)).map(|_| rng.below(scores.len())).collect();
        let topics: Vec<Value> = picks
            .iter()
            .enumerate()
            .map(|(i, &s)| json!({"id": format!("T{}", i % 3), "score": &scores[s].0}))
            .collect();
        let want: BTreeSet<String> = picks
            .iter()
            .enumerate()
            .filter(|(_, s)| scores[**s].1)
            .map(|(i, _)| format!("T{}", i % 3))
            .collect();
        assert_eq!(
            model::topics(&json!({"topics": topics})),
            want,
            "case {case}"
        );
    }
    assert_eq!(model::abstract_text(&json!([1, 2])), "");
    assert!(model::topics(&json!({"topics": "T1"})).is_empty());
}

#[test]
fn relevance_is_total_deterministic_and_monotone_in_added_words() {
    const BITS: [&str; 16] = [
        "EEG",
        "source",
        "localization",
        "brain",
        "MEG",
        "scalp",
        "cortical",
        "electrode",
        "transcranial",
        "skull",
        "finite element",
        "dipole model",
        "tDCS",
        "signal space separation",
        "magnetic",
        "İ脳波",
    ];
    let mut rng = SplitMix64(0x5C0E);
    let mut hits = 0;
    for case in 0..10_000 {
        let title: Vec<&str> = (0..1 + rng.below(5))
            .map(|_| {
                if rng.below(5) == 0 {
                    *rng.pick(&WORDS)
                } else {
                    *rng.pick(&BITS)
                }
            })
            .collect();
        let title = title.join(" ");
        let base = scope::relevant(&json!({"title": title}));
        assert_eq!(
            base,
            scope::relevant(&json!({"title": title})),
            "case {case}"
        );
        hits += usize::from(base);
        let extra = rng.pick(&BITS);
        if base {
            assert!(
                scope::relevant(&json!({"title": format!("{title} {extra}")})),
                "case {case}: {title:?} + {extra:?}"
            );
        }
    }
    assert!(hits > 500, "vacuous: {hits} relevant titles");
    for junk in [
        json!(null),
        json!([1]),
        json!({"title": 5, "abstract_inverted_index": "x"}),
    ] {
        assert!(!scope::relevant(&junk));
    }
}

#[test]
fn vectors_normalize_to_unit_length_or_refuse_and_roundtrip_bitwise() {
    const SCALES: [f64; 7] = [1e-44, 1e-30, 1e-3, 1.0, 1e19, 1e30, f32::MAX as f64];
    let mut rng = SplitMix64(0x7EC);
    for case in 0..10_000 {
        let len = *rng.pick(&[768, 768, 768, 768, 767, 769, 0]);
        let scale = *rng.pick(&SCALES);
        let zero = rng.below(10) == 0;
        let mut v: Vec<f32> = (0..len)
            .map(|_| {
                if zero {
                    0.0
                } else {
                    ((f64::from(rng.unit()) - 0.5) * scale) as f32
                }
            })
            .collect();
        if len > 0 && rng.below(10) == 0 {
            let i = rng.below(len);
            v[i] = *rng.pick(&[f32::NAN, f32::INFINITY, f32::NEG_INFINITY]);
        }
        let refuse = len != 768 || v.iter().any(|x| !x.is_finite()) || v.iter().all(|x| *x == 0.0);
        match corpus::normalize(v.clone()) {
            Ok(u) => {
                assert!(!refuse, "case {case}: accepted an invalid vector");
                let norm = u.iter().map(|x| f64::from(*x).powi(2)).sum::<f64>().sqrt();
                assert!(
                    (norm - 1.0).abs() < 1e-4,
                    "case {case}: scale {scale:e} gave norm {norm}"
                );
                assert_eq!(
                    corpus::decode(&corpus::encode(&u)).unwrap(),
                    u,
                    "case {case}"
                );
            }
            Err(_) => assert!(
                refuse,
                "case {case}: refused a valid vector at scale {scale:e}"
            ),
        }
        let blob: Vec<u8> = (0..3072).map(|_| rng.next_u64() as u8).collect();
        let finite = blob
            .chunks(4)
            .all(|b| f32::from_le_bytes([b[0], b[1], b[2], b[3]]).is_finite());
        match corpus::decode(&blob) {
            Ok(d) => assert!(
                finite && corpus::encode(&d) == blob,
                "case {case}: lossy decode"
            ),
            Err(_) => assert!(!finite, "case {case}: refused a finite blob"),
        }
        assert!(corpus::decode(&blob[..rng.below(3072)]).is_err());
    }
}

const GOOD: &str = r#"<article><front><license href="https://creativecommons.org/licenses/by/4.0/"/></front><body><sec id="results"><p>The left column has a <italic>complete</italic> paragraph with enough words to form one unambiguous coherent passage.</p><p>The right column remains separate with its own scientific argument and never interleaves with the previous paragraph.</p></sec></body></article>"#;

#[test]
fn jats_survives_malformed_xml_utf8_and_entity_bombs() {
    const NOISE: [&str; 12] = [
        "<",
        "&",
        "&amp;",
        "]]>",
        "<!--",
        "\u{feff}",
        "\u{10ffff}",
        "<p>",
        "</p>",
        "<sec id=\"x\">",
        "\0",
        "<table-wrap>",
    ];
    let (lic, pieces) = structured::jats(GOOD.as_bytes()).unwrap();
    assert_eq!((lic.as_str(), pieces.len()), ("cc-by", 2));
    let entities: String = (1..=5)
        .map(|i| format!(r#"<!ENTITY l{i} "{}">"#, format!("&l{};", i - 1).repeat(10)))
        .collect();
    let bomb = format!(
        r#"<?xml version="1.0"?><!DOCTYPE article [<!ENTITY l0 "boom boom">{entities}]><article><front><license href="https://creativecommons.org/licenses/by/4.0/"/></front><body><p>&l5;</p></body></article>"#
    );
    assert!(
        structured::jats(bomb.as_bytes()).is_err(),
        "entity expansion must be capped"
    );
    let mut rng = SplitMix64(0x1A75);
    for case in 0..10_000 {
        let mut bytes = GOOD.as_bytes().to_vec();
        if case % 2 == 1 {
            bytes = (0..rng.below(200)).map(|_| rng.next_u64() as u8).collect();
        }
        for _ in 0..1 + rng.below(3) {
            let at = rng.below(bytes.len() + 1);
            let tail = match rng.below(4) {
                0 => Vec::new(),
                1 => [rng.pick(&NOISE).as_bytes(), &bytes[at..]].concat(),
                2 => [&[rng.next_u64() as u8][..], &bytes[at..]].concat(),
                _ => bytes[(at + rng.below(13)).min(bytes.len())..].to_vec(),
            };
            bytes.truncate(at);
            bytes.extend_from_slice(&tail);
        }
        let first = structured::jats(&bytes);
        assert_eq!(
            first.as_ref().ok(),
            structured::jats(&bytes).as_ref().ok(),
            "case {case}"
        );
        if std::str::from_utf8(&bytes).is_err() {
            assert!(first.is_err(), "case {case}: accepted malformed UTF-8");
        }
        if let Ok((lic, pieces)) = first {
            assert!(text::licence(&lic) || lic == ARXIV, "case {case}: {lic}");
            let anchors: HashSet<&str> = pieces.iter().map(|(a, _)| a.as_str()).collect();
            assert_eq!(
                anchors.len(),
                pieces.len(),
                "case {case}: duplicate anchors"
            );
            for (a, t) in &pieces {
                assert!(
                    a.starts_with("xml:") && (1..=180).contains(&t.split_whitespace().count()),
                    "case {case}: {a}"
                );
            }
        }
    }
}

#[test]
fn bm25_search_is_total_bounded_and_deterministic_on_hostile_queries() {
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(dir.path()).unwrap();
    let mut rng = SplitMix64(0xB325);
    for n in 1..=12 {
        let title: Vec<&str> = (0..3 + rng.below(6)).map(|_| *rng.pick(&WORDS)).collect();
        lib.store_work(
            &json!({"id": format!("W{n}"), "title": format!("paper {n} {}", title.join(" "))}),
            0,
            "fuzz",
        )
        .unwrap();
    }
    for case in 0..3_000 {
        let q: String = (0..rng.below(8))
            .map(|_| format!("{}{}", rng.pick(&WORDS), rng.pick(&SPACES)))
            .collect();
        let k = 1 + rng.below(50);
        let got = retrieval::search(&lib, &q, k, "bm25");
        if q.trim().is_empty() {
            assert!(got.is_err(), "case {case}: blank query accepted");
            continue;
        }
        let got = got.unwrap_or_else(|e| panic!("case {case}: {q:?}: {e}"));
        let ids: HashSet<&str> = got.iter().map(|r| r["id"].as_str().unwrap()).collect();
        assert!(
            got.len() <= k && ids.len() == got.len(),
            "case {case}: {} rows for k={k}",
            got.len()
        );
        assert_eq!(
            retrieval::search(&lib, &q, k, "bm25").unwrap(),
            got,
            "case {case}: nondeterministic"
        );
        assert!(retrieval::lexical(&lib, &q).unwrap().len() <= 200);
    }
    for (q, k, mode) in [
        ("eeg", 0, "bm25"),
        ("eeg", 51, "bm25"),
        ("eeg", 5, "semantic"),
        ("", 5, "bm25"),
        ("\u{3000}\n", 5, "bm25"),
    ] {
        assert!(
            retrieval::search(&lib, q, k, mode).is_err(),
            "{q:?} k={k} {mode}"
        );
    }
    assert!(retrieval::search(&lib, &"a".repeat(4001), 5, "bm25").is_err());
    assert!(retrieval::search(&lib, &"a".repeat(4000), 5, "bm25").is_ok());
}

#[test]
fn graph_near_and_path_match_brute_force_oracles_on_cyclic_graphs() {
    const N: usize = 40;
    let dir = tempfile::tempdir().unwrap();
    let lib = Library::open(dir.path()).unwrap();
    let mut rng = SplitMix64(0x6EA9);
    let mut year: HashMap<String, Option<i64>> = HashMap::new();
    let mut edges: BTreeSet<(String, String)> = BTreeSet::new();
    for n in 1..=N {
        let id = format!("W{n}");
        let mut refs: Vec<String> = (0..rng.below(4))
            .map(|_| format!("W{}", 1 + rng.below(45)))
            .collect();
        if n <= 3 {
            refs.push(format!("W{}", n % 3 + 1)); // forced cycle W1→W2→W3→W1
        }
        let y = *rng.pick(&[Some(2020), Some(2021), Some(2021), None]);
        let abs = if rng.below(2) == 0 {
            json!({"alpha": [0], "beta": [1]})
        } else {
            Value::Null
        };
        let work = json!({"id": format!("https://openalex.org/{id}"), "doi": format!("10.1234/G{n}"), "title": format!("paper {n}"),
            "publication_year": y, "referenced_works": &refs, "abstract_inverted_index": abs});
        lib.store_work(&work, 1, "fuzz").unwrap();
        for r in refs
            .iter()
            .filter(|r| **r != id && r[1..].parse::<usize>().is_ok_and(|m| m <= N))
        {
            edges.insert((id.clone(), r.clone()));
        }
        year.insert(id, y);
    }
    let out_of_scope = ["W3", "W13", "W33"];
    lib.conn
        .execute(
            "UPDATE work_scope SET accepted=0 WHERE work IN ('W3','W13','W33')",
            [],
        )
        .unwrap();
    let mut stmt = lib
        .conn
        .prepare("SELECT id, work, anchor FROM passages ORDER BY id")
        .unwrap();
    let passages: Vec<(i64, String, String)> = stmt
        .query_map([], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let bases: Vec<Vec<f32>> = (0..4)
        .map(|_| (0..768).map(|_| rng.unit() - 0.5).collect())
        .collect();
    let mut vecs: BTreeMap<i64, Vec<f32>> = BTreeMap::new();
    for (pid, _, _) in &passages {
        if pid % 10 == 7 {
            continue; // papers whose only passages end in 7 have no vector: near must refuse
        }
        let v = if rng.below(3) == 0 {
            rng.pick(&bases).clone()
        } else {
            (0..768).map(|_| rng.unit() - 0.5).collect()
        };
        lib.conn
            .execute(
                "INSERT INTO vectors VALUES(?1, ?2)",
                rusqlite::params![pid, corpus::encode(&v)],
            )
            .unwrap();
        vecs.insert(*pid, v);
    }
    let work_of: HashMap<i64, &str> = passages.iter().map(|(p, w, _)| (*p, w.as_str())).collect();
    let ranked = |q: &[f32]| -> Vec<(i64, f32)> {
        let mut s: Vec<(i64, f32)> = vecs
            .iter()
            .filter(|(p, _)| !out_of_scope.contains(&work_of[*p]))
            .map(|(p, v)| (*p, q.iter().zip(v).map(|(a, b)| a * b).sum::<f32>()))
            .collect();
        s.sort_unstable_by(|a, b| b.1.total_cmp(&a.1).then(a.0.cmp(&b.0)));
        s.truncate(200);
        s
    };
    let own = |w: &str| {
        passages
            .iter()
            .filter(|(p, x, _)| x == w && vecs.contains_key(p))
            .min_by_key(|(p, _, a)| (a != "abstract", *p))
            .map(|(p, _, _)| vecs[p].clone())
    };
    let sorted = |mut ids: Vec<String>| -> Vec<String> {
        ids.sort_by_key(|i| (year[i].is_none(), std::cmp::Reverse(year[i]), i.clone()));
        ids
    };
    let expected_near = |w: &str, k: usize| -> Option<Vec<Row>> {
        let q = own(w)?;
        let cites = sorted(
            edges
                .iter()
                .filter(|(s, _)| s == w)
                .map(|(_, d)| d.clone())
                .collect(),
        );
        let cited = sorted(
            edges
                .iter()
                .filter(|(_, d)| d == w)
                .map(|(s, _)| s.clone())
                .collect(),
        );
        let mut out: Vec<Row> = Vec::new();
        for (list, rel) in [(cites, "cites"), (cited, "cited_by")] {
            out.extend(
                list.into_iter()
                    .take(k)
                    .map(|id| (id, rel.to_owned(), None)),
            );
        }
        let mut seen = HashSet::from([w.to_owned()]);
        for (p, score) in ranked(&q) {
            if seen.insert(work_of[&p].to_owned()) {
                out.push((
                    work_of[&p].to_owned(),
                    "semantic".to_owned(),
                    Some(json!((score * 10000.).round() / 10000.)),
                ));
                if seen.len() == k + 1 {
                    break;
                }
            }
        }
        Some(out)
    };
    let alias = |n: usize, rng: &mut SplitMix64| match rng.below(5) {
        0 => format!("W{n}"),
        1 => format!("https://openalex.org/W{n}"),
        2 => format!("10.1234/g{n}"),
        3 => format!("https://doi.org/10.1234/G{n}"),
        _ => format!(" doi:10.1234/G{n} "),
    };
    for case in 0..2_500 {
        let (n, k) = (1 + rng.below(45), 1 + rng.below(50));
        let got = graph::near(&lib, &alias(n, &mut rng), k);
        let want = if n <= N {
            expected_near(&format!("W{n}"), k)
        } else {
            None
        };
        match (got, want) {
            (Ok(rows), Some(want)) => {
                let seen: Vec<Row> = rows
                    .iter()
                    .map(|p| {
                        (
                            p["id"].as_str().unwrap().to_owned(),
                            p["relation"].as_str().unwrap().to_owned(),
                            p.get("cosine").cloned(),
                        )
                    })
                    .collect();
                assert_eq!(seen, want, "case {case}: W{n} k={k}");
                for p in &rows {
                    let m = &p["id"].as_str().unwrap()[1..];
                    assert_eq!(
                        (&p["doi"], &p["title"]),
                        (
                            &json!(format!("10.1234/g{m}")),
                            &json!(format!("paper {m}"))
                        )
                    );
                }
                if case % 25 == 0 {
                    let q = own(&format!("W{n}")).unwrap();
                    assert_eq!(
                        retrieval::dense(&lib, &q).unwrap(),
                        ranked(&q),
                        "case {case}: dense order/ties"
                    );
                    assert_eq!(
                        graph::near(&lib, &format!("W{n}"), k).unwrap(),
                        rows,
                        "case {case}: nondeterministic"
                    );
                }
            }
            (Err(_), None) => {}
            (got, want) => panic!(
                "case {case}: W{n} gave {:?}, oracle {:?}",
                got.map(|r| r.len()),
                want.map(|w| w.len())
            ),
        }
    }
    let mut adj: BTreeMap<&str, BTreeSet<&str>> = BTreeMap::new();
    for (s, d) in &edges {
        adj.entry(s.as_str()).or_default().insert(d.as_str());
        adj.entry(d.as_str()).or_default().insert(s.as_str());
    }
    let bfs = |from: &str, to: &str, max: usize| -> (Option<Vec<String>>, usize) {
        let mut prev: HashMap<&str, &str> = HashMap::from([(from, from)]);
        let mut queue = VecDeque::from([(from, 0)]);
        while let Some((cur, depth)) = queue.pop_front() {
            if cur == to {
                let (mut path, mut at) = (vec![to.to_owned()], to);
                while at != from {
                    at = prev[at];
                    path.push(at.to_owned());
                }
                path.reverse();
                return (Some(path), prev.len());
            }
            if depth == max {
                continue;
            }
            for &next in adj.get(cur).into_iter().flatten() {
                if let Entry::Vacant(e) = prev.entry(next) {
                    e.insert(cur);
                    queue.push_back((next, depth + 1));
                }
            }
        }
        (None, prev.len())
    };
    let mut found = 0;
    for case in 0..7_500 {
        let (a, b, max) = (1 + rng.below(42), 1 + rng.below(42), 1 + rng.below(12));
        let got = graph::path(&lib, &alias(a, &mut rng), &alias(b, &mut rng), max);
        if a > N || b > N {
            assert!(got.is_err(), "case {case}: W{a}->W{b} outside the library");
            continue;
        }
        let (got, fa, fb) = (got.unwrap(), format!("W{a}"), format!("W{b}"));
        match bfs(&fa, &fb, max) {
            (Some(want), _) => {
                found += 1;
                let papers = got["papers"].as_array().unwrap();
                let ids: Vec<&str> = papers.iter().map(|p| p["id"].as_str().unwrap()).collect();
                assert_eq!(
                    (&got["found"], &got["hops"]),
                    (&json!(true), &json!(want.len() - 1)),
                    "case {case}"
                );
                assert_eq!(ids, want, "case {case}: {fa}->{fb} within {max}");
                assert!(papers[0].get("previous_relation").is_none());
                for (pair, p) in ids.windows(2).zip(&papers[1..]) {
                    let edge = match p["previous_relation"].as_str() {
                        Some("cites this") => (pair[0], pair[1]),
                        Some("is cited by this") => (pair[1], pair[0]),
                        other => panic!("case {case}: bad label {other:?}"),
                    };
                    assert!(
                        edges.contains(&(edge.0.to_owned(), edge.1.to_owned())),
                        "case {case}: label without edge"
                    );
                }
            }
            (None, visited) => {
                let state = (
                    &got["found"],
                    &got["visited"],
                    &got["node_limit_reached"],
                    &got["within_hops"],
                );
                assert_eq!(
                    state,
                    (&json!(false), &json!(visited), &json!(false), &json!(max)),
                    "case {case}: {fa}->{fb}"
                );
            }
        }
        if case % 100 == 0 {
            assert_eq!(
                graph::path(&lib, &fa, &fb, max).unwrap(),
                got,
                "case {case}: nondeterministic"
            );
        }
    }
    assert!(found > 100, "vacuous: {found} paths found");
    for (k, hops) in [(0, 0), (51, 13)] {
        assert!(
            graph::near(&lib, "W1", k).is_err() && graph::path(&lib, "W1", "W2", hops).is_err()
        );
    }
    for bad in ["", "W", "w1", "W1/../x", "10.1/x", "🧠"] {
        assert!(graph::near(&lib, bad, 5).is_err(), "{bad:?}");
    }
    let empty_dir = tempfile::tempdir().unwrap();
    let empty = Library::open(empty_dir.path()).unwrap();
    assert!(graph::near(&empty, "W1", 5).is_err() && graph::path(&empty, "W1", "W1", 3).is_err());
}
