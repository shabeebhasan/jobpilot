//! Dev check: the drafting prompt for each job in a JSON array on stdin, as a JSON array on stdout.
use jobpilot::{
    config::Config,
    controllers::cli_controller::embedder,
    services::{drafting::Drafter, llm::CliText, semantic::Embedder},
};

fn main() {
    let config = Config::load();
    let jobs: Vec<String> = serde_json::from_reader(std::io::stdin()).unwrap();
    let model = embedder(&config);
    let text = CliText::from_config(&config);
    let d = Drafter::new(&config, &text, model.as_ref().map(|m| m as &dyn Embedder));
    let prompts: Vec<String> = jobs.iter().map(|j| d.prompt(j).0).collect();
    println!("{}", serde_json::to_string(&prompts).unwrap());
}
