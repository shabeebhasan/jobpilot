//! The project catalog (`profile/17-project-catalog.md`): entries like `A1. Title` with a `fits:` line
//! of tags and an optional `link:`.

use std::sync::LazyLock;

use regex::Regex;

use crate::models::Project;

static ENTRY_START: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[A-Z]\d+\. ").unwrap());
static HEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^([A-Z]\d+)\. ([^\n]+)").unwrap());
static FITS_LINE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*fits:\s*(.+)").unwrap());
static FITS_ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"fits:\s*(.+)").unwrap());
static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\blink:\s*(https?://\S+)").unwrap());
static NON_ALNUM: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[^a-z0-9]+").unwrap());

/// `re.split(r"\n(?=[A-Z]\d+\. )", text)`: cut before every line that starts a new entry.
pub fn split_entries(text: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    for (i, _) in text.match_indices('\n') {
        if ENTRY_START.is_match(&text[i + 1..]) {
            parts.push(&text[start..i]);
            start = i + 1;
        }
    }
    parts.push(&text[start..]);
    parts
}

/// `[(id, entry text)]` for every catalog entry.
pub fn entries(text: &str) -> Vec<(String, String)> {
    split_entries(text)
        .into_iter()
        .filter(|e| ENTRY_START.is_match(e))
        .filter_map(|e| HEAD.captures(e).map(|h| (h[1].to_string(), e.trim().to_string())))
        .collect()
}

/// What the embedding model reads for an entry: its title line and its `fits:` tags.
pub fn embedding_text(entry: &str) -> String {
    let first = entry.split('\n').next().unwrap_or_default();
    let fits = FITS_ANY
        .captures(entry)
        .map_or_else(|| first.to_string(), |m| m[1].to_string());
    format!("{first}. {fits}")
}

pub fn normalize(text: &str) -> String {
    NON_ALNUM.replace_all(&text.to_lowercase(), " ").trim().to_string()
}

/// Entries whose tags appear in the job text, most matching tags first.
pub fn matching_projects(job_text: &str, catalog: &str) -> Vec<Project> {
    let hay = format!(" {} ", normalize(job_text));
    let mut found: Vec<Project> = split_entries(catalog)
        .into_iter()
        .filter_map(|entry| {
            let head = HEAD.captures(entry)?;
            let fits = FITS_LINE.captures(entry)?;
            let matches: Vec<String> = fits[1]
                .split(',')
                .map(str::trim)
                .filter(|t| hay.contains(&format!(" {} ", normalize(t))))
                .map(String::from)
                .collect();
            (!matches.is_empty()).then(|| Project {
                id: head[1].to_string(),
                title: head[2].to_string(),
                matches,
                url: LINK.captures(entry).map(|m| m[1].to_string()),
            })
        })
        .collect();
    found.sort_by(|a, b| b.matches.len().cmp(&a.matches.len()).then_with(|| a.id.cmp(&b.id)));
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    const CAT: &str = "# Catalog\nintro\nA1. Ride app\nfits: react native, uber like, payments\nlink: https://x.io/a1\nA2. Shop\nfits: shopify, payments\n";

    #[test]
    fn entries_and_matches() {
        let e = entries(CAT);
        assert_eq!(e.iter().map(|(i, _)| i.as_str()).collect::<Vec<_>>(), ["A1", "A2"]);
        assert_eq!(embedding_text(&e[0].1), "A1. Ride app. react native, uber like, payments");
        let p = matching_projects("Uber-like React Native app with payments", CAT);
        assert_eq!(p[0].id, "A1");
        assert_eq!(p[0].matches.len(), 3);
        assert_eq!(p[0].url.as_deref(), Some("https://x.io/a1"));
        assert_eq!(p[1].id, "A2");
    }
}
