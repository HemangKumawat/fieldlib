pub mod corpus;
pub mod db;
pub mod graph;
pub mod harvest;
pub mod ledger;
pub mod model;
pub mod queue;
pub mod replay;
pub mod rerank;
pub mod retrieval;
pub mod scope;
pub mod structured;
pub mod text;

pub fn emit(value: &impl serde::Serialize) -> anyhow::Result<()> {
    use std::io::Write;
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    serde_json::to_writer(&mut out, value)?;
    writeln!(out)?;
    Ok(())
}
