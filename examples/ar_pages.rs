use jobpilot::services::{auto_runner::*, company_brief::Researcher, web::Web};
use sha2::{Digest, Sha256};
struct NoModel;
impl jobpilot::services::llm::TextModel for NoModel {
    fn draft(&self, _: jobpilot::services::agent::Backend, _: &str) -> Result<String, jobpilot::services::llm::TextError> { unreachable!() }
    fn text(&self, _: &str, _: std::time::Duration) -> Result<String, String> { unreachable!() }
}
fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let jobs: Vec<serde_json::Map<String, serde_json::Value>> = serde_json::from_slice(&std::fs::read(std::env::args().nth(1).unwrap()).unwrap()).unwrap();
    let web = Web::new("Mozilla/5.0");
    let live = LiveRunner { http: &web, client: reqwest::blocking::Client::new(), applymail: String::new(), applymail_token: String::new(),
        apply_channel: "0".into(), watcher_dir: Default::default(), cv: None };
    let get = |_: &str| None;
    let r = Researcher { cache: "/dev/null".into(), catalog: vec![], get: &get, model: &NoModel };
    let ar = AutoRunner::new("/dev/null".into(), &live, Some(&r));
    let mut out = serde_json::Map::new();
    for j in &jobs {
        let url = j["url"].as_str().unwrap();
        let page = live.page_text(url);
        out.insert(j["id"].to_string(), serde_json::json!({
            "page": format!("{:x}", Sha256::digest(page.as_bytes())), "len": page.chars().count(),
            "else": elsewhere(&page), "us": us_only(&format!("{} {page}", j["title"].as_str().unwrap_or("None"))),
            "links": live.page_links(url), "form": ar.form_url(j),
        }));
    }
    println!("{}", serde_json::to_string(&out).unwrap());
}
