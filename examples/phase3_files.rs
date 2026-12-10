//! Dev check: Rust writes the tracker store byte for byte like Python, and reads the bot's SQLite file.
//! cargo run --release --example phase3_files -- <proposal-outcomes.json> <proposals.sqlite3>
use jobpilot::{repositories::proposal_repository::ProposalRepository, services::tracker};

fn main() {
    let args: Vec<String> = std::env::args().collect();
    let text = std::fs::read_to_string(&args[1]).unwrap();
    let store: serde_json::Map<String, serde_json::Value> = serde_json::from_str(&text).unwrap();
    println!("tracker store rewrite identical: {}", tracker::dumps(&store).unwrap() == text);
    let repo = ProposalRepository::open(std::path::Path::new(&args[2])).unwrap();
    let db = rusqlite::Connection::open(&args[2]).unwrap();
    let ids: Vec<String> = db
        .prepare("SELECT id FROM proposals")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .map(Result::unwrap)
        .collect();
    let rows: Vec<_> = ids.iter().map(|id| repo.get(id).unwrap().unwrap()).collect();
    let mut repo = repo;
    let key = repo
        .create("rust-job", "t9", "v9", &serde_json::json!({"letter": "Café ✓"}))
        .unwrap();
    repo.transition(
        &key,
        jobpilot::models::proposal::ProposalState::Preparing,
        jobpilot::models::proposal::ProposalState::Preview,
        None,
    )
    .unwrap();
    println!("rust wrote {key}");
    println!(
        "proposals read: {} ({:?})",
        rows.len(),
        rows.iter().map(|r| r.state.as_str()).collect::<Vec<_>>()
    );
}
