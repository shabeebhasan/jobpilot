use jobpilot::services::cv_tailor::*;
fn main() {
    let a: Vec<String> = std::env::args().collect();
    let jobs: serde_json::Map<String, serde_json::Value> = serde_json::from_slice(&std::fs::read(&a[2]).unwrap()).unwrap();
    let t = Tailor { roles_file: a[1].clone().into(), out_dir: a[3].clone().into(), model: None };
    for (k, j) in &jobs {
        t.tailor(j["title"].as_str().unwrap(), j["snippet"].as_str().unwrap(), Some(k)).unwrap();
    }
}
