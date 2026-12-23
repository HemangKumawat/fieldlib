# fieldlib

Rust 0.1.0; MIT. A local literature library with resumable OpenAlex harvesting, SQLite FTS search, citation paths and an evidence ledger. No papers, databases, model weights or lab results ship in this repository.

## 60-Second Quickstart (Zero GPU, Zero Config File)

```sh
# 1. Instant offline demo (BM25 search, 2-hop citation path, token budget, evidence ledger)
fieldlib demo

# 2. One-command topic seed + search (auto-creates .fieldlib, defaults to fast offline BM25)
fieldlib seed 'special relativity' --target 30
fieldlib search 'lorentz invariance' --budget 1200
fieldlib path 10.1038/... 10.1016/...

# 3. Wire straight into Claude / Gemini / Cursor via stdio MCP
fieldlib mcp
```

To build from source (Rust 1.88+ and a C compiler for bundled SQLite): `cargo build --locked --release`.

`--root /path/to/library` overrides `FIELDLIB_ROOT`; the default is `.fieldlib` in the current directory. Roots hold mutable databases, cached downloads and logs; keep them outside this checkout. `init <config.json>` remains available for custom multi-query/seed-DOI manifests. `harvest` reserves 5 GiB and stops before 85% disk use. `near DOI`, `path DOI DOI`, and `ledger --help` expose the graph and claim/evidence records. Output is JSON lines with a default 1,600-token budget (`--budget`).

**Default mode is `bm25`** (zero external models or GPU required, ~4 ms local SQLite FTS5). See [MEMO.md](MEMO.md) and [eval/stranger_cases.md](eval/stranger_cases.md).

## Optional Local Dense / Rerank Models (Opt-In)

BM25, citation graph, ledger, and MCP need no model service. If you opt in to `--mode dense`, `--mode hybrid`, or `--mode rerank`, install Ollama (`127.0.0.1:11434` with `nomic-embed-text`) and optionally a local reranker runtime:

```sh
export FIELDLIB_LLAMA_DIR=/path/to/llama-b11720
export FIELDLIB_CUDA_DIR=/path/to/matching-cuda-libraries
export FIELDLIB_RERANK_MODEL=/path/to/model-Q8_0.gguf
```

Without overrides, runtime and weights are resolved relative to the library root under `runtime/b11720-cuda12.8/` and `models/bge-reranker-v2-m3/`. Each reranking query owns and reaps an authenticated loopback child. The musl fieldlib executable is static; Ollama, llama.cpp/CUDA, weights and PDF tools are separate runtime dependencies. `fetch`/`repair-pdf` need `pdftotext` (Poppler) on PATH. Public article licences are recorded per source; restricted content must remain local and must not be redistributed.

## Verification and provenance

```sh
cargo fmt --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked
cargo build --locked --release --target x86_64-unknown-linux-musl
```

`tests/portable.rs` checks default, environment and CLI root precedence without a lab path or network. Other tests use synthetic records and loopback fixtures. CI is prepared locally and has not run on GitHub. Unpublished lab benchmarks, corpus selections, receipts and internal configuration were excluded; no benchmark claims are made here.

See `AI-ASSISTANCE.md`, `CITATION.cff`, `docs/DEPENDENCIES.md`, `RELEASE-SCRUB.json` and `READY.md` before release. Software licensing does not grant redistribution rights to downloaded papers.
