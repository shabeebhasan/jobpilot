//! Hard checks on a proposal draft (was `proposal_lint.py`), cheap enough to run before any model
//! reads it. The client's proposal list shows only the first two lines, so most rules are about those.

use std::{collections::BTreeSet, sync::LazyLock};

use regex::Regex;

use crate::support::splitlines;

static OPENERS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^(hi|hello|hey|dear|greetings|i'm|i am|i've|i have|i built|i can|you want|you need|you're looking|looking at your)\b").unwrap()
});
static STOCK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(leverage|seamless|robust|cutting-edge|tailored solutions?|proven track record|perfect fit|i'm excited|i'd love to)\b").unwrap()
});
static CONTACT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\w.+-]+@[\w-]+\.\w+|\+?\d[\d\s-]{9,}\d").unwrap());
pub const SIGNOFF: &str = "All my work:";

pub fn body_of(draft: &str) -> &str {
    draft.split(SIGNOFF).next().unwrap_or_default().trim()
}

/// Problems with a draft; empty means it passes.
pub fn check(draft: &str, required_opening: Option<&str>) -> Vec<String> {
    let body = body_of(draft);
    let lines = splitlines(body);
    let mut issues = Vec::new();
    match required_opening.filter(|o| !o.is_empty()) {
        Some(o) if !body.to_lowercase().starts_with(&o.to_lowercase()) => {
            issues.push(format!("must start with the client's words: \"{o}\""))
        }
        Some(_) => {}
        None if OPENERS.is_match(body) => {
            issues.push("opening is a greeting, an intro or restates the request; start with their problem".into())
        }
        None => {}
    }
    if lines.len() < 2 || lines[1].trim().is_empty() {
        issues.push("first two lines must sit together with no blank line between them".into());
    }
    let head = lines.iter().take(2).copied().collect::<Vec<_>>().join(" ");
    let head_len = head.chars().count();
    if head_len > 220 {
        issues.push(format!(
            "first two lines are {head_len} characters; keep them under 220 so the preview shows the point"
        ));
    }
    let words = body.split_whitespace().count();
    if words > 180 {
        issues.push(format!("{words} words; keep it under 180"));
    }
    if draft.contains('—') || draft.contains('–') {
        issues.push("has an em or en dash".into());
    }
    if !body.contains('?') {
        issues.push("no question for the client to answer".into());
    }
    if CONTACT.is_match(draft) {
        issues.push("looks like contact details".into());
    }
    let found: BTreeSet<String> = STOCK.captures_iter(body).map(|c| c[1].to_lowercase()).collect();
    if !found.is_empty() {
        issues.push(format!("stock phrases: {}", found.into_iter().collect::<Vec<_>>().join(", ")));
    }
    issues
}

#[cfg(test)]
mod tests {
    use super::*;

    const GOOD: &str = "Your cafe map slows down and pins vanish when many places load.\nThat happens when the map draws every pin at once, I fixed the same thing here https://roamreality.com\n\nIs your prototype on Google Maps or Mapbox?\nAll my work: https://shabeeb.baydot.net/portfolio/\nThanks\nShabeeb";

    #[test]
    fn python_test_cases() {
        // test_proposal_lint.py
        assert!(check(GOOD, None).is_empty());
        assert!(
            check("Hi there,\nI can do this. Ok?", None)
                .iter()
                .any(|i| i.contains("opening"))
        );
        assert!(
            check("I've built a ledger.\nIt works. Ok?", None)
                .iter()
                .any(|i| i.contains("opening"))
        );
        assert!(
            check("Pins vanish.\n\nHere is why. Ok?", None)
                .iter()
                .any(|i| i.contains("blank line"))
        );
        assert!(check("sofo ios\nI've built this. Ok?", Some("sofo ios")).is_empty());
        assert!(check(GOOD, Some("sofo ios")).iter().any(|i| i.contains("must start")));
        let issues = check("Pins vanish.\nMail me at a@b.com", None);
        assert!(issues.iter().any(|i| i.contains("question")) && issues.iter().any(|i| i.contains("contact")));
    }

    #[test]
    fn rules() {
        let good = "Your Stripe webhooks drop events under load.\nI fixed the same thing here: https://x.dev/a\nWant me to look at your logs first?\nAll my work: https://y\nThanks";
        assert!(check(good, None).is_empty(), "{:?}", check(good, None));
        let bad = "Hi there, I'm excited to leverage my skills — call +1 555 123 4567\n\nmore";
        let issues = check(bad, None);
        assert!(issues.iter().any(|i| i.starts_with("opening is a greeting")));
        assert!(issues.iter().any(|i| i.starts_with("first two lines must")));
        assert!(issues.contains(&"has an em or en dash".to_string()));
        assert!(issues.contains(&"looks like contact details".to_string()));
        assert!(issues.contains(&"stock phrases: i'm excited, leverage".to_string()));
        assert_eq!(check(good, Some("kiwi"))[0], "must start with the client's words: \"kiwi\"");
    }
}
