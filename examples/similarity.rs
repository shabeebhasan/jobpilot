//! Dev check: similarity of each text (JSON array on stdin) to the skills profile and to the best
//! catalog entry, to compare with Python's model2vec.
use std::io::Read;

use jobpilot::{config::Config, controllers::cli_controller::embedder, services::scoring::Semantic};

fn main() {
    let config = Config::load();
    let model = embedder(&config).expect("model");
    let catalog = std::fs::read_to_string(&config.catalog).ok();
    let sem = Semantic::new(&model, catalog.as_deref());
    let mut input = String::new();
    std::io::stdin().read_to_string(&mut input).unwrap();
    let texts: Vec<String> = serde_json::from_str(&input).unwrap();
    for t in texts {
        let (p, c) = sem.fit(&t);
        println!("{p:.6} {:.6}", c.unwrap_or(f64::NAN));
    }
}
