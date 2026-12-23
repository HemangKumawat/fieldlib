# Stranger Behaviour Eval — `fieldlib` (10 Launch-Blocker Cases)

| # | Stranger Input / Scenario | Expected Outcome | Guardrail |
|---|---|---|---|
| 1 | Fresh machine with zero Ollama/CUDA/llama.cpp runs `fieldlib demo` | Instant `<20 ms` BM25 search + citation bridge + ledger output | Zero external runtime dependency on default path |
| 2 | `fieldlib search "skull conductivity"` (no `--mode` flag passed) | Uses `bm25` cleanly, returns token-budgeted JSONL | Default flipped `rerank -> bm25` |
| 3 | `fieldlib seed "special relativity" --target 20` (no `library.json`) | Auto-initializes `.fieldlib` with valid `Config` and harvests | Eliminates manual JSON setup friction |
| 4 | `fieldlib path DOI_A DOI_C` across 2-hop citation chain | Returns shortest hop path `A -> B -> C` | Deterministic BFS graph |
| 5 | `fieldlib search "query" --budget 120` | Hard-caps emitted `cl100k_base` tokens <= 120 | Deterministic token budgeter |
| 6 | `fieldlib mcp` receives `initialize`, `tools/list`, `tools/call` | Returns valid JSON-RPC 2.0 responses on stdout | Native agent integration without wrappers |
| 7 | OpenAlex record carries invalid/malformed DOI | Rejected cleanly without crashing ingest; retained by work ID | `model::doi` validation |
| 8 | Relative `--root ../escape` path traversal | Refused cleanly with `root cannot contain ..` | Path sanitization |
| 9 | `fieldlib ledger add` with missing `--evidence` | Rejected by clap before DB write | Evidence-grounded claim ledger |
| 10 | `fieldlib stats` on empty initialized library | Clean JSON zero counts, exit 0 | Clean cold-start state |
