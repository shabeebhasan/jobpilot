//! Prints what the bot's text functions make of every saved job block (JSON lines), for a
//! byte comparison with the Python bot. Input: discord-threads.json on stdin.
use std::io::Read;

use jobpilot::services::{job_block as jb, proposal_flow as pf};
use serde_json::{Map, Value, json};

fn main() {
    let mut s = String::new();
    std::io::stdin().read_to_string(&mut s).unwrap();
    let threads: Map<String, Value> = serde_json::from_str(&s).unwrap();
    for (tid, block) in &threads {
        let b = block.as_str().unwrap();
        let (summary, drafts) = jb::parse_job(b);
        let mut ids: Vec<String> = jb::header_ids(b).into_iter().collect();
        ids.sort();
        let row = json!({
            "tid": tid,
            "summary": summary,
            "drafts": drafts,
            "qa": jb::screening_answers(b),
            "head": jb::head_text(&summary),
            "ids": ids,
            "all_ids": jb::job_ids(b),
            "chunks": jb::chunks(b, 1900),
            "saved": jb::save_pasted_proposal(b, "B", "pasted cover"),
            "prompt": pf::prepare_prompt(b, "A", false, "none"),
            "jobnum": pf::job_number(b),
            "split": jb::split_jobs(b).len(),
        });
        println!("{row}");
    }
}
