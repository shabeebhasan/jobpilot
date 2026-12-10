use jobpilot::services::{auto_runner::{LiveRunner, Runner}, web::Web};
fn main() {
    #[allow(deprecated)]
    let _ = rustls::crypto::ring::default_provider().install_default();
    let web = Web::new("Mozilla/5.0");
    let live = LiveRunner { http: &web, client: reqwest::blocking::Client::new(), applymail: String::new(), applymail_token: String::new(),
        apply_channel: "0".into(), watcher_dir: Default::default(), cv: None };
    print!("{}", live.page_text(&std::env::args().nth(1).unwrap()));
}
