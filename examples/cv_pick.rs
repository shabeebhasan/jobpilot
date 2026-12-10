use jobpilot::services::cv_tailor::*;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let facts = load_facts(std::path::Path::new(&a[1])).unwrap();
    let jobs: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&std::fs::read(&a[2]).unwrap()).unwrap();
    let mut keys: Vec<&String> = jobs.keys().collect();
    keys.sort();
    for k in keys {
        let j = &jobs[k];
        let sel = pick(j["title"].as_str().unwrap_or_default(), j["snippet"].as_str().unwrap_or_default(), &facts);
        println!("{k}\t{}", selection_json(&sel));
    }
}
