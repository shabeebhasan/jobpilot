//! Plain HTTP GETs for the application services, with Python's `requests` habits: one user
//! agent per caller, the body decoded the way `r.text` does, `urljoin` and `urlparse().netloc`.

use std::time::Duration;

use serde_json::Value;

/// One response.
#[derive(Clone, Debug, Default)]
pub struct Resp {
    pub status: u16,
    /// the final URL after redirects
    pub url: String,
    pub content_type: Option<String>,
    pub body: Vec<u8>,
}

impl Resp {
    pub fn ok(&self) -> bool {
        self.status < 400
    }

    /// `r.text`: the header's charset, else Latin-1 for text/*, else UTF-8.
    pub fn text(&self) -> String {
        let ct = self.content_type.clone().unwrap_or_default().to_ascii_lowercase();
        let charset = ct.split(';').find_map(|p| {
            p.trim()
                .strip_prefix("charset=")
                .map(|c| c.trim_matches(['"', '\'']).to_string())
        });
        match charset.as_deref() {
            Some("utf-8" | "utf8") => String::from_utf8_lossy(&self.body).into_owned(),
            Some("iso-8859-1" | "latin-1" | "latin1") => self.body.iter().map(|&b| b as char).collect(),
            None if ct.contains("text") => self.body.iter().map(|&b| b as char).collect(),
            _ => String::from_utf8_lossy(&self.body).into_owned(),
        }
    }

    pub fn json(&self) -> Result<Value, String> {
        serde_json::from_slice(&self.body).map_err(|e| e.to_string())
    }
}

pub trait Http: Send + Sync {
    fn get(&self, url: &str, timeout: Duration) -> Result<Resp, String>;
}

/// Browser-like user agents the Python services used.
pub const SAFARI: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 14_0) AppleWebKit/605.1.15 Safari/605.1.15";
pub const PLAIN: &str = "Mozilla/5.0";

pub struct Web {
    client: reqwest::blocking::Client,
}

impl Web {
    pub fn new(user_agent: &str) -> Self {
        Self {
            client: reqwest::blocking::Client::builder()
                .user_agent(user_agent)
                .build()
                .expect("http client"),
        }
    }
}

impl Http for Web {
    fn get(&self, url: &str, timeout: Duration) -> Result<Resp, String> {
        let r = self.client.get(url).timeout(timeout).send().map_err(|e| e.to_string())?;
        Ok(Resp {
            status: r.status().as_u16(),
            url: r.url().to_string(),
            content_type: r
                .headers()
                .get(reqwest::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .map(String::from),
            body: r.bytes().map_err(|e| e.to_string())?.to_vec(),
        })
    }
}

/// `urlparse(url).netloc`: what sits between `//` and the next `/`, `?` or `#`.
pub fn netloc(url: &str) -> &str {
    let Some(i) = url.find("//") else { return "" };
    if !url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.:".contains(c)) {
        return "";
    }
    let rest = &url[i + 2..];
    &rest[..rest.find(['/', '?', '#']).unwrap_or(rest.len())]
}

/// `urlparse(url).path`.
pub fn url_path(url: &str) -> &str {
    let host = netloc(url);
    let after = if host.is_empty() && !url.contains("//") {
        url.split_once(':').filter(|(s, _)| !s.contains('/')).map_or(url, |(_, r)| r)
    } else {
        &url[url.find("//").map_or(0, |i| i + 2 + host.len())..]
    };
    &after[..after.find(['?', '#']).unwrap_or(after.len())]
}

/// `urlsplit`: (scheme, netloc, path, query, fragment); the scheme lower-cased.
fn split(url: &str, default_scheme: &str) -> (String, String, String, String, String) {
    let mut rest = url;
    let mut scheme = default_scheme.to_string();
    if let Some(i) = url.find(':')
        && i > 0
        && url[..i].chars().next().is_some_and(|c| c.is_ascii_alphabetic())
        && url[..i].chars().all(|c| c.is_ascii_alphanumeric() || "+-.".contains(c))
    {
        scheme = url[..i].to_ascii_lowercase();
        rest = &url[i + 1..];
    }
    let mut netloc = "";
    if let Some(r) = rest.strip_prefix("//") {
        let end = r.find(['/', '?', '#']).unwrap_or(r.len());
        netloc = &r[..end];
        rest = &r[end..];
    }
    let (rest, fragment) = rest.split_once('#').unwrap_or((rest, ""));
    let (path, query) = rest.split_once('?').unwrap_or((rest, ""));
    (scheme, netloc.into(), path.into(), query.into(), fragment.into())
}

fn unsplit(scheme: &str, netloc: &str, path: &str, query: &str, fragment: &str) -> String {
    let mut url = path.to_string();
    if !netloc.is_empty() || (NETLOC.contains(&scheme) && !url.starts_with("//")) {
        if !url.is_empty() && !url.starts_with('/') {
            url = format!("/{url}");
        }
        url = format!("//{netloc}{url}");
    }
    if !scheme.is_empty() {
        url = format!("{scheme}:{url}");
    }
    if !query.is_empty() {
        url = format!("{url}?{query}");
    }
    if !fragment.is_empty() {
        url = format!("{url}#{fragment}");
    }
    url
}

const NETLOC: [&str; 4] = ["http", "https", "ftp", "file"];

/// Python's `urllib.parse.urljoin` (without `;params`, which no link here uses).
pub fn urljoin(base: &str, href: &str) -> String {
    if base.is_empty() {
        return href.into();
    }
    if href.is_empty() {
        return base.into();
    }
    let (bscheme, bnetloc, bpath, bquery, _) = split(base, "");
    let (scheme, netloc, path, mut query, fragment) = split(href, &bscheme);
    if scheme != bscheme || !NETLOC.contains(&scheme.as_str()) {
        return href.into();
    }
    if !netloc.is_empty() {
        return unsplit(&scheme, &netloc, &path, &query, &fragment);
    }
    if path.is_empty() {
        if query.is_empty() {
            query = bquery;
        }
        return unsplit(&scheme, &bnetloc, &bpath, &query, &fragment);
    }
    let mut base_parts: Vec<&str> = bpath.split('/').collect();
    if base_parts.last() != Some(&"") {
        base_parts.pop();
    }
    let segments: Vec<&str> = if path.starts_with('/') {
        path.split('/').collect()
    } else {
        let mut s: Vec<&str> = base_parts.into_iter().chain(path.split('/')).collect();
        // drop empty middle segments, which would give doubled slashes
        if s.len() > 2 {
            let last = s.pop().unwrap();
            let first = s.remove(0);
            s.retain(|x| !x.is_empty());
            s.insert(0, first);
            s.push(last);
        }
        s
    };
    let mut resolved: Vec<&str> = Vec::new();
    for seg in &segments {
        match *seg {
            ".." => {
                resolved.pop();
            }
            "." => {}
            s => resolved.push(s),
        }
    }
    if matches!(segments.last(), Some(&".") | Some(&"..")) {
        resolved.push("");
    }
    let joined = resolved.join("/");
    unsplit(
        &scheme,
        &bnetloc,
        if joined.is_empty() { "/" } else { &joined },
        &query,
        &fragment,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_parts_match_python() {
        assert_eq!(netloc("https://www.acme.com/about?x#y"), "www.acme.com");
        assert_eq!(netloc("mailto:a@b.com"), "");
        assert_eq!(url_path("https://acme.com/company/team?x"), "/company/team");
        assert_eq!(url_path("https://acme.com"), "");
        assert_eq!(urljoin("https://acme.com/", "/team"), "https://acme.com/team");
        assert_eq!(urljoin("https://acme.com/", "about"), "https://acme.com/about");
        assert_eq!(urljoin("https://acme.com//", "about"), "https://acme.com/about");
        assert_eq!(urljoin("https://acme.com//", ""), "https://acme.com//");
        assert_eq!(urljoin("https://acme.com/a/b", "../c?x=1"), "https://acme.com/c?x=1");
        assert_eq!(urljoin("https://acme.com/a/", "//cdn.x.com/y"), "https://cdn.x.com/y");
        assert_eq!(urljoin("https://acme.com/a/", "mailto:a@b.com"), "mailto:a@b.com");
        assert_eq!(urljoin("https://acme.com", "team"), "https://acme.com/team");
    }
}
