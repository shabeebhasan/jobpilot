//! Phase 5 parity on snapshotted pages: board feeds, page text, people, company briefs.
//! cargo run --example p5_parity -- FIXTURES OUT.json CACHE.json
use std::{collections::BTreeMap, path::PathBuf, time::Duration};

use jobpilot::services::{
    agent::Backend,
    board_feeds, company_brief,
    llm::{TextError, TextModel},
    people,
    web::{Http, Resp},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

struct Fixtures {
    dir: PathBuf,
    index: serde_json::Map<String, Value>,
}

impl Http for Fixtures {
    fn get(&self, url: &str, _t: Duration) -> Result<Resp, String> {
        let e = self.index.get(url).ok_or("no fixture")?;
        if e.get("error").is_some() {
            return Err("no fixture".into());
        }
        Ok(Resp {
            status: e["status"].as_u64().unwrap() as u16,
            url: e["url"].as_str().unwrap().into(),
            content_type: e["ct"].as_str().map(String::from),
            body: std::fs::read(self.dir.join(e["file"].as_str().unwrap())).unwrap(),
        })
    }
}

fn sha(s: &str) -> String {
    Sha256::digest(s.as_bytes()).iter().map(|b| format!("{b:02x}")).collect()
}

struct Ask;
impl TextModel for Ask {
    fn draft(&self, _b: Backend, _p: &str) -> Result<String, TextError> {
        unreachable!()
    }
    fn text(&self, p: &str, _t: Duration) -> Result<String, String> {
        let sec = p.split_once("=== THEIR PAGES ===\n").unwrap().1;
        let ev: String = sec.chars().skip(40).take(80).collect();
        Ok(
            json!({"what_they_build": "x", "customers": "y", "problem": "z", "approach": ["a", "b"],
                  "project_id": "A1", "evidence": ev, "len": p.chars().count(), "sha": sha(p)})
            .to_string(),
        )
    }
}

fn main() {
    let a: Vec<String> = std::env::args().collect();
    let dir = PathBuf::from(&a[1]);
    let index = serde_json::from_str(&std::fs::read_to_string(dir.join("index.json")).unwrap()).unwrap();
    let fx = Fixtures { dir: dir.clone(), index };
    let mut out = serde_json::Map::new();

    let mut boards = Vec::new();
    let feeds: [(&str, board_feeds::Board); 3] = [
        ("remoteok", board_feeds::remoteok),
        ("wwr", board_feeds::wwr),
        ("arc", board_feeds::arc),
    ];
    for (name, f) in feeds {
        match f(&fx) {
            Ok(js) => boards.extend(js.iter().map(|j| {
                json!({"id": j.id, "title": j.title, "company": j.company, "region": j.region, "url": j.url,
                       "ts": j.ts, "text": j.text, "source": j.source, "score": board_feeds::score(j)})
            })),
            Err(_) => boards.push(json!({"failed": name})),
        }
    }
    out.insert("boards".into(), Value::Array(boards));

    let fetch = |u: &str| people::fetch(&fx, u);
    let mut pages = BTreeMap::new();
    for url in fx.index.keys() {
        if let Some(t) = fetch(url).filter(|t| !t.is_empty()) {
            let st = people::strip_tags(&t);
            let mut names: Vec<String> = people::page_names(&st).into_iter().collect();
            names.sort();
            pages.insert(
                url.clone(),
                json!({"strip": sha(&st), "names": names, "brief_strip": sha(&company_brief::strip(&t))}),
            );
        }
    }
    out.insert("pages".into(), json!(pages));

    let doms: Vec<String> = serde_json::from_str(&std::fs::read_to_string(dir.join("domains.json")).unwrap()).unwrap();
    let mut ppl = serde_json::Map::new();
    for d in &doms {
        let best = people::find_person(d, &fetch, None);
        let prompt = std::cell::RefCell::new(None::<String>);
        let ask = |p: &str| {
            *prompt.borrow_mut() = Some(p.to_string());
            Ok(json!([]))
        };
        people::find_person(d, &fetch, Some(&ask));
        let p = prompt.into_inner();
        let items = p.as_ref().map(|p| {
            let mut v: Vec<Value> = serde_json::from_str(p.rsplit_once("\n\n").unwrap().1).unwrap();
            v.sort_by_key(|i| i["email"].as_str().unwrap().to_string());
            v
        });
        ppl.insert(
            d.clone(),
            json!({"best": best, "items": items, "head": p.as_ref().map(|p| p.rsplit_once("\n\n").unwrap().0)}),
        );
    }
    out.insert("people".into(), Value::Object(ppl));

    let rows: Vec<Value> = serde_json::from_str(&std::fs::read_to_string(dir.join("rows.json")).unwrap()).unwrap();
    let r = company_brief::Researcher {
        cache: PathBuf::from(&a[3]),
        catalog: company_brief::catalog_entries(std::path::Path::new(
            &(std::env::var("HOME").unwrap() + "/growth-stack/upwork-watcher/profile/17-project-catalog.md"),
        )),
        get: &fetch,
        model: &Ask,
    };
    let mut br = serde_json::Map::new();
    for row in &rows {
        let s = |k: &str| row.get(k).and_then(Value::as_str).unwrap_or_default().to_string();
        let b = r.research(&s("company"), &s("about").repeat(8), "", Some(&s("site")));
        let html = fetch(&s("site")).unwrap_or_default();
        br.insert(
            s("domain"),
            json!({"brief": b, "text": company_brief::as_text(b.as_ref()), "slug": company_brief::slug(&s("company")),
                                      "site": company_brief::company_site(&s("company"), &html)}),
        );
    }
    out.insert("briefs".into(), Value::Object(br));
    std::fs::write(&a[2], serde_json::to_string_pretty(&Value::Object(out)).unwrap()).unwrap();
}
