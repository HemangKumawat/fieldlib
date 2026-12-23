use anyhow::Result;
use clap::{Parser, Subcommand};
use fieldlib::{db::Library, model::Config};
use serde_json::{Value, json};
use std::io::{self, BufRead, Write};
use std::path::PathBuf;

#[derive(Parser)]
#[command(
    version,
    about = "Local field-scoped research library; JSON-lines output"
)]
struct Args {
    #[arg(
        long,
        global = true,
        env = "FIELDLIB_ROOT",
        default_value = ".fieldlib"
    )]
    root: PathBuf,
    /// Maximum cl100k_base tokens in query/graph/ledger output.
    #[arg(long, global = true, default_value_t = 1600)]
    budget: usize,
    #[command(subcommand)]
    command: Command,
}
#[derive(Subcommand)]
enum Command {
    /// Run an instant offline demo (BM25 search, 2-hop citation path, token budget, and evidence ledger).
    Demo,
    /// Zero-config quick start: initialize a library from a plain topic query and harvest immediately.
    Seed {
        /// Plain research topic or search query (e.g. "skull conductivity EEG").
        query: String,
        /// Optional seed DOI(s) to anchor the citation graph.
        #[arg(long = "doi")]
        dois: Vec<String>,
        /// Target number of works to harvest from OpenAlex.
        #[arg(long, default_value_t = 30)]
        target: usize,
    },
    /// Run a JSON-RPC 2.0 stdio MCP server exposing search, citation paths, and evidence ledger to AI agents.
    Mcp,
    Init {
        config: PathBuf,
    },
    Harvest {
        #[arg(long, default_value_t = 20_000)]
        target: usize,
        /// Process the resumable queue even when the work-count target is met.
        #[arg(long)]
        drain: bool,
    },
    Fetch {
        #[arg(long, default_value_t = 100)]
        limit: usize,
        #[arg(long,default_value="all",value_parser=["all","structured","pdf"])]
        source: String,
    },
    Index {
        #[arg(long, default_value_t = 32)]
        batch: usize,
    },
    Search {
        query: String,
        #[arg(short = 'k', default_value_t = 5)]
        k: usize,
        #[arg(long,default_value="bm25",value_parser=["bm25","hybrid","dense","rerank"])]
        mode: String,
    },
    Near {
        doi: String,
        #[arg(short = 'k', default_value_t = 5)]
        k: usize,
    },
    Path {
        from: String,
        to: String,
        #[arg(long, default_value_t = 8)]
        max_hops: usize,
    },
    Ledger {
        #[command(subcommand)]
        command: Ledger,
    },
    Stats,
    /// Reapply field relevance to already cached OpenAlex pages (offline).
    Replay,
    /// Re-extract cached legacy PDFs in reading order, preserving XML/HTML.
    RepairPdf,
}
#[derive(Subcommand)]
enum Ledger {
    Add {
        claim: String,
        #[arg(long,default_value="hypothesis",value_parser=["hypothesis","verified","refuted"])]
        status: String,
        #[arg(long = "evidence", required = true)]
        evidence: Vec<String>,
        #[arg(long = "run")]
        runs: Vec<String>,
    },
    List {
        #[arg(long)]
        status: Option<String>,
        #[arg(long, default_value_t = 10)]
        limit: usize,
    },
    Show {
        id: i64,
    },
}

fn run() -> Result<()> {
    let args = Args::parse();
    if matches!(args.command, Command::Demo) {
        return run_demo(args.budget);
    }
    let root = if args.root.is_absolute() {
        args.root
    } else {
        std::env::current_dir()?.join(args.root)
    };
    let lib = Library::open(&root)?;
    if matches!(args.command, Command::Mcp) {
        return run_mcp(&lib, args.budget);
    }
    let output = match args.command {
        Command::Demo | Command::Mcp => unreachable!(),
        Command::Seed {
            query,
            dois,
            target,
        } => {
            let cfg = Config {
                field: query.clone(),
                relevance_profile: "seed-topics".into(),
                seed_dois: dois,
                author_ids: Vec::new(),
                queries: vec![query],
                topic_ids: Vec::new(),
                pages_per_query: 2,
            };
            fieldlib::harvest::init(&lib, &cfg)?;
            fieldlib::harvest::run(&lib, target, false)?;
            vec![lib.stats()?]
        }
        Command::Init { config } => {
            let cfg: Config = serde_json::from_slice(&std::fs::read(config)?)?;
            fieldlib::harvest::init(&lib, &cfg)?;
            vec![lib.stats()?]
        }
        Command::Harvest { target, drain } => return fieldlib::harvest::run(&lib, target, drain),
        Command::Fetch { limit, source } => {
            if source != "pdf" {
                fieldlib::structured::fetch(&lib, limit)?;
            }
            if source != "structured" {
                fieldlib::text::fetch(&lib, limit)?;
            }
            return Ok(());
        }
        Command::Index { batch } => return fieldlib::corpus::index(&lib, batch),
        Command::Search { query, k, mode } => fieldlib::retrieval::search(&lib, &query, k, &mode)?,
        Command::Near { doi, k } => fieldlib::graph::near(&lib, &doi, k)?,
        Command::Path { from, to, max_hops } => {
            vec![fieldlib::graph::path(&lib, &from, &to, max_hops)?]
        }
        Command::Ledger { command } => match command {
            Ledger::Add {
                claim,
                status,
                evidence,
                runs,
            } => {
                // A write must return its complete durable receipt, regardless of display budget.
                return fieldlib::emit(&fieldlib::ledger::add(
                    &lib, &claim, &status, &evidence, &runs,
                )?);
            }
            Ledger::List { status, limit } => {
                fieldlib::ledger::list(&lib, status.as_deref(), limit)?
            }
            Ledger::Show { id } => vec![fieldlib::ledger::show(&lib, id)?],
        },
        Command::Stats => vec![lib.stats()?],
        Command::Replay => return fieldlib::replay::run(&lib),
        Command::RepairPdf => return fieldlib::text::repair(&lib),
    };
    fieldlib::retrieval::emit_budget(output, args.budget)
}
fn run_demo(budget: usize) -> Result<()> {
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let dir = std::env::temp_dir().join(format!("fieldlib-demo-{}-{ts}", std::process::id()));
    let result = (|| -> Result<()> {
        let lib = Library::open(&dir)?;
        let works = [
            json!({
                "id": "https://openalex.org/W1001",
                "doi": "https://doi.org/10.1016/j.neuroimage.2006.01.001",
                "title": "Influence of skull conductivity anisotropy on EEG source localization",
                "publication_year": 2006,
                "cited_by_count": 480,
                "referenced_works": [],
                "abstract_inverted_index": {"Skull": [0], "conductivity": [1], "uncertainty": [2], "shifts": [3], "EEG": [4], "dipole": [5], "localization": [6], "depth.": [7]}
            }),
            json!({
                "id": "https://openalex.org/W1002",
                "doi": "https://doi.org/10.1088/0031-9155/52/17/014",
                "title": "Propagating skull calibration uncertainty into MEG and EEG confidence ellipsoids",
                "publication_year": 2007,
                "cited_by_count": 210,
                "referenced_works": ["https://openalex.org/W1001"],
                "abstract_inverted_index": {"Delta": [0], "method": [1], "propagates": [2], "skull": [3], "calibration": [4], "variance": [5], "into": [6], "honest": [7], "ellipsoids.": [8]}
            }),
            json!({
                "id": "https://openalex.org/W1003",
                "doi": "https://doi.org/10.1038/s41586-018-0001-x",
                "title": "Wearable OPM-MEG array design insensitive to skull conductivity error",
                "publication_year": 2018,
                "cited_by_count": 640,
                "referenced_works": ["https://openalex.org/W1002"],
                "abstract_inverted_index": {"Optically": [0], "pumped": [1], "magnetometers": [2], "suppress": [3], "skull": [4], "conductivity": [5], "bias": [6], "in": [7], "MEG.": [8]}
            }),
        ];
        for w in &works {
            lib.store_work(w, 0, "demo")?;
        }
        fieldlib::ledger::add(
            &lib,
            "OPM-MEG remains robust under 20% skull conductivity calibration error",
            "verified",
            &[
                "10.1088/0031-9155/52/17/014".to_owned(),
                "10.1038/s41586-018-0001-x".to_owned(),
            ],
            &["bioem-demo-01".to_owned()],
        )?;
        println!("=== fieldlib demo (offline SQLite + FTS5 BM25, zero GPU/network) ===");
        println!("\n[1/3] BM25 Search (default mode, --budget {budget}):");
        let hits = fieldlib::retrieval::search(&lib, "skull conductivity calibration", 3, "bm25")?;
        fieldlib::retrieval::emit_budget(hits, budget)?;
        println!("\n[2/3] Shortest Citation Path (W1003 -> W1001):");
        let bridge = fieldlib::graph::path(
            &lib,
            "10.1038/s41586-018-0001-x",
            "10.1016/j.neuroimage.2006.01.001",
            6,
        )?;
        fieldlib::retrieval::emit_budget(vec![bridge], budget)?;
        println!("\n[3/3] Evidence Ledger:");
        let claims = fieldlib::ledger::list(&lib, None, 5)?;
        fieldlib::retrieval::emit_budget(claims, budget)?;
        Ok(())
    })();
    let _ = std::fs::remove_dir_all(&dir);
    result
}

fn run_mcp(lib: &Library, default_budget: usize) -> Result<()> {
    let stdin = io::stdin();
    let mut stdout = io::stdout();
    for line in stdin.lock().lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let req: Value = match serde_json::from_str(&line) {
            Ok(v) => v,
            Err(e) => {
                writeln!(
                    stdout,
                    "{}",
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":e.to_string()}})
                )?;
                stdout.flush()?;
                continue;
            }
        };
        let id = req.get("id").cloned().unwrap_or(Value::Null);
        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
        let resp = match method {
            "initialize" => json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "protocolVersion": "2024-11-05",
                    "capabilities": {"tools": {}},
                    "serverInfo": {"name": "fieldlib", "version": env!("CARGO_PKG_VERSION")}
                }
            }),
            "notifications/initialized" => continue,
            "tools/list" => json!({
                "jsonrpc": "2.0", "id": id,
                "result": {
                    "tools": [
                        {"name":"fieldlib_search","description":"BM25 local literature search with token budget","inputSchema":{"type":"object","properties":{"query":{"type":"string"},"k":{"type":"integer"},"mode":{"type":"string"}},"required":["query"]}},
                        {"name":"fieldlib_path","description":"Shortest citation path between two DOIs/OpenAlex IDs","inputSchema":{"type":"object","properties":{"from":{"type":"string"},"to":{"type":"string"},"max_hops":{"type":"integer"}},"required":["from","to"]}},
                        {"name":"fieldlib_near","description":"Nearest citation-graph neighbors for a DOI/OpenAlex ID","inputSchema":{"type":"object","properties":{"doi":{"type":"string"},"k":{"type":"integer"}},"required":["doi"]}},
                        {"name":"fieldlib_stats","description":"Library counts and index status","inputSchema":{"type":"object","properties":{}}},
                        {"name":"fieldlib_ledger_list","description":"List evidence-backed research claims","inputSchema":{"type":"object","properties":{"status":{"type":"string"},"limit":{"type":"integer"}}}}
                    ]
                }
            }),
            "tools/call" => {
                let name = req["params"]["name"].as_str().unwrap_or("");
                let a = &req["params"]["arguments"];
                let out: Result<Value> = match name {
                    "fieldlib_search" => {
                        let q = a["query"].as_str().unwrap_or("");
                        let k = a["k"].as_u64().unwrap_or(5) as usize;
                        let mode = a["mode"].as_str().unwrap_or("bm25");
                        fieldlib::retrieval::search(lib, q, k, mode)
                            .map(|rows| json!({"budget": default_budget, "rows": rows}))
                    }
                    "fieldlib_path" => {
                        let from = a["from"].as_str().unwrap_or("");
                        let to = a["to"].as_str().unwrap_or("");
                        let hops = a["max_hops"].as_u64().unwrap_or(8) as usize;
                        fieldlib::graph::path(lib, from, to, hops)
                    }
                    "fieldlib_near" => {
                        let doi = a["doi"].as_str().unwrap_or("");
                        let k = a["k"].as_u64().unwrap_or(5) as usize;
                        fieldlib::graph::near(lib, doi, k).map(Value::Array)
                    }
                    "fieldlib_stats" => lib.stats(),
                    "fieldlib_ledger_list" => {
                        let st = a["status"].as_str();
                        let lim = a["limit"].as_u64().unwrap_or(10) as usize;
                        fieldlib::ledger::list(lib, st, lim).map(Value::Array)
                    }
                    _ => Err(anyhow::anyhow!("unknown tool {name}")),
                };
                match out {
                    Ok(v) => {
                        json!({"jsonrpc":"2.0","id":id,"result":{"content":[{"type":"text","text":serde_json::to_string_pretty(&v).unwrap_or_default()}]}})
                    }
                    Err(e) => {
                        json!({"jsonrpc":"2.0","id":id,"result":{"isError":true,"content":[{"type":"text","text":e.to_string()}]}})
                    }
                }
            }
            _ => {
                json!({"jsonrpc":"2.0","id":id,"error":{"code":-32601,"message":format!("unknown method {method}")}})
            }
        };
        writeln!(stdout, "{resp}")?;
        stdout.flush()?;
    }
    Ok(())
}

fn main() {
    if let Err(error) = run() {
        eprintln!("fieldlib: {error:#}");
        std::process::exit(1);
    }
}
