use jobpilot::services::cv_tailor::*;
use sha2::{Digest, Sha256};
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let facts = load_facts(std::path::Path::new(&a[1])).unwrap();
    let jobs: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&std::fs::read(&a[2]).unwrap()).unwrap();
    for (k, j) in &jobs {
        let (t, x) = (j["title"].as_str().unwrap(), j["snippet"].as_str().unwrap());
        let p = copy_prompt(t, x, &pick(t, x, &facts));
        let ok = valid_copy("Senior Python Engineer", "Builds Django and React apps; 133 contracts.", &pick(t, x, &facts));
        println!("{k} {:x} {ok}", Sha256::digest(p.as_bytes()));
    }
}
