use jobpilot::services::auto_runner::*;
fn main() {
    let v: serde_json::Value = serde_json::from_slice(&std::fs::read(std::env::args().nth(1).unwrap()).unwrap()).unwrap();
    let jobs = v.get("jobs").cloned().unwrap_or(v);
    let mut out = serde_json::Map::new();
    for j in jobs.as_array().unwrap() {
        let t = j["title"].as_str().unwrap_or_default();
        let u = j["url"].as_str().unwrap_or_default();
        let (r, c) = split_title(t);
        out.insert(j["id"].to_string(), serde_json::json!({
            "bad": BAD.is_match(&format!("{t} {u}")), "off": OFF_PROFILE.is_match(t), "fit": role_fit(t), "us": us_only(t),
            "split": [r, c.clone()], "slugs": c.map(|c| slugs(&c)).unwrap_or_default(), "key": job_key(t), "clean": clean_role(t),
            "else": elsewhere(t).unwrap_or_default(), "ok": REGION_OK.is_match(t),
        }));
    }
    println!("{}", serde_json::to_string(&out).unwrap());
}
