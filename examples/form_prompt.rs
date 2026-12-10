fn main() {
    let a: Vec<String> = std::env::args().collect();
    let q: serde_json::Value = serde_json::from_slice(&std::fs::read(&a[1]).unwrap()).unwrap();
    let job = std::fs::read_to_string(&a[2]).unwrap();
    print!("{}", jobpilot::services::form_ai::prompt(std::path::Path::new(&a[3]), &q, &job, "+92 300 0000000"));
}
