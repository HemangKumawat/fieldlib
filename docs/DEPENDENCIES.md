# Dependency and acquisition audit

Reviewed 18 October 2026 (Europe/Berlin). `cargo metadata --locked --format-version 1` enumerated 226 packages including fieldlib, across targets/build/dev dependencies: **zero missing licence declarations**. Exact package/version/licence/repository entries are in `crate-licenses.json`. Cargo.lock pins versions; `third-party/` preserves packaged licence and notice files.

Most crates offer MIT and/or Apache-2.0; other declarations include BSD-3-Clause, ISC, Zlib, Unicode-3.0, Unlicense and CDLA-Permissive-2.0. `ring` requires Apache-2.0 AND ISC notices. Where a dependency offers LGPL as one alternative, the MIT/Apache alternative can be selected. This is not an all-permissive graph: cssparser0.35.0, cssparser-macros0.6.1, dtoa-short0.3.5 and selectors0.31.0 declare MPL-2.0. These covered files were not modified. If distributing a binary, provide the corresponding covered source and MPL notice; the exact crate archives are linked below. The MIT licence of fieldlib does not relicense dependencies. Seven crate archives omit a top-level licence file; their declared expressions and exact source URLs remain recorded, rather than inventing copyright notices.

Exact MPL source archives:

- https://crates.io/api/v1/crates/cssparser/0.35.0/download
- https://crates.io/api/v1/crates/cssparser-macros/0.6.1/download
- https://crates.io/api/v1/crates/dtoa-short/0.3.5/download
- https://crates.io/api/v1/crates/selectors/0.31.0/download

SQLite is bundled by libsqlite3-sys; upstream SQLite is public domain. Rust standard libraries/toolchain, musl and compiler runtime notices are separate from cargo metadata. The local musl executable is a prepared artifact, not an authorization to redistribute every runtime. The prepared binary bundle includes this audit, crate notices, all four exact MPL covered-source archives and the installed Rust/musl toolchain notices. The toolchain notice set is conservative and includes optional components; it does not imply every component was linked. Source archive hashes are recorded in mpl-source-archives.json.

The complete Rust library copyright notice is stored losslessly as `toolchain-licenses/COPYRIGHT-library.html.gz` to keep individual source-repository files below 1 MB. Read it with `gzip -dc docs/toolchain-licenses/COPYRIGHT-library.html.gz`. The prepared binary bundle also retains the original uncompressed notice.

## Models and external runtimes

No weights or external runtimes ship in this repository. These upstream declarations were checked live:

- [BAAI/bge-reranker-v2-m3](https://huggingface.co/BAAI/bge-reranker-v2-m3): Apache-2.0.
- [gpustack GGUF](https://huggingface.co/gpustack/bge-reranker-v2-m3-GGUF): Apache-2.0; current card revision3093af03b1a635e67b084b1d8c03c5f5e020fd05. This is a licence check, not a model download or a replacement for the lab's pinned receipt.
- [Ollama nomic-embed-text licence](https://ollama.com/library/nomic-embed-text/blobs/c71d239df917): Apache-2.0. The runtime requests the installed 768-dimensional nomic-embed-text model and records its digest; no model is silently fetched.
- llama.cpp and Ollama source: MIT. NVIDIA CUDA runtime and GPU driver have separate vendor terms; they are not bundled or relicensed. PDF extraction uses separately installed Poppler, which carries GPL-family terms; fieldlib invokes its executable without bundling it.

## Metadata and papers

[OpenAlex](https://help.openalex.org/api/) declares its data CC0 and public basic access without a key. Anonymous calls were checked with a public DOI. Honor rate limits; a larger service plan is not selected or paid for by this tool. This release does not include a lab corpus.

[Crossref](https://www.crossref.org/documentation/retrieve-metadata/) distinguishes factual bibliographic metadata / references (public domain) and Crossref-generated data (CC0) from abstracts (publisher/author copyright). fieldlib currently harvests OpenAlex, not a Crossref API route; Crossref terms matter if adding such a source. A metadata record or an open-access flag does not grant rights to redistribute article full text.

Europe PMC JATS and OA PDFs are accepted only with supported article licence metadata. arXiv's ordinary deposit permission does not grant a blanket right to redistribute articles; the code's arXiv private-reading route must stay private. CC-BY needs attribution; NC and ND variants restrict further use. The source stores licence and provenance, excludes unsupported custom licences, rejects private network destinations and records fetch failures. Do not upload a downloaded library as a release asset. All lab evals, raw papers, caches, login-gated records and private deployment receipts are excluded.
