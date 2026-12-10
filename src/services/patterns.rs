//! Word lists shared by the prefilter, the scan gate and the scorer.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

fn re(p: &str) -> Regex {
    Regex::new(p).expect("valid pattern")
}

/// Clearly not his kind of work.
pub static UNRELATED: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(voice ?(?:over|actor|acting)|data (?:entry|collection)|product upload|copywrit|content writ|",
        r"blog (?:post|writ)|ghostwrit|seo article|social media manag|unity3?d?\b|unreal engine|",
        r"salesforce admin|sap consult|blockchain|smart contract|solidity|nft|crypto token|",
        r"virtual assistant|cold call|appointment setter|lead list|video edit(?:or|ing) for (?:youtube|tiktok)|",
        r"logo design|illustrat|translator|audio transcri|transcri(?:ption|ber)s? (?:job|work|service))"
    ))
});

/// A post that names unrelated work but is still a development job.
pub static STILL_DEV: LazyLock<Regex> = LazyLock::new(|| re(r"(?i)\b(developer|engineer|api|app|python|ai agent)\b"));

/// Words of the kind of work he does.
pub static KEYWORDS: LazyLock<Regex> = LazyLock::new(|| {
    re(concat!(
        r"(?i)\b(python|django|fastapi|flask|ai|llm|gpt|openai|claude|rag|agent|chatbot|automat|react|next\.?js|",
        r"typescript|node|postgres|supabase|mobile|ios|android|flutter|laravel|php|aws|docker|stripe|api|",
        r"integration|crm|hubspot|zoho|ocr|document|ffmpeg|video|stable diffusion|comfyui|lora|machine learning|",
        r"\bml\b|data scien|web ?app|saas|backend|full.?stack|developer|software|app|",
        r"health|healthcare|hipaa|clinic|patient|medical|dental|telehealth|ehr|voice|twilio|elevenlabs|receptionist)\b"
    ))
});

/// His skills in one sentence, compared by meaning with each post.
pub const SKILLS_PROFILE: &str = concat!(
    "Python FastAPI Django backend, AI agents, LLM, RAG, OpenAI, chatbot, automation, React, Next.js, TypeScript, ",
    "Node.js, PostgreSQL, Supabase, React Native, iOS, Android mobile app, PHP Laravel, AWS, Docker, Stripe payments, ",
    "API and CRM integrations, OCR document extraction, FFmpeg video processing, Stable Diffusion, ComfyUI, LoRA, ",
    "machine learning, data science, web app, SaaS, marketplace, booking app, delivery app, ",
    "healthcare apps, HIPAA-aware, clinic voice AI receptionist, patient intake, Twilio, ElevenLabs, telehealth"
);

/// A job the scan gate counts when it learns the posting pattern.
pub fn relevant(text: &str) -> bool {
    KEYWORDS.is_match(text) && !UNRELATED.is_match(text)
}

/// Client locations he takes work from (Upwork returns names or ISO codes).
pub static ALLOWED_COUNTRIES: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "united states",
        "usa",
        "us",
        "kuwait",
        "qatar",
        "united arab emirates",
        "uae",
        "saudi arabia",
        "bahrain",
        "oman",
        "singapore",
        "albania",
        "andorra",
        "armenia",
        "austria",
        "azerbaijan",
        "belarus",
        "belgium",
        "bosnia and herzegovina",
        "bulgaria",
        "croatia",
        "cyprus",
        "czechia",
        "czech republic",
        "denmark",
        "estonia",
        "finland",
        "france",
        "georgia",
        "germany",
        "greece",
        "hungary",
        "iceland",
        "ireland",
        "italy",
        "kazakhstan",
        "kosovo",
        "latvia",
        "liechtenstein",
        "lithuania",
        "luxembourg",
        "malta",
        "moldova",
        "monaco",
        "montenegro",
        "netherlands",
        "north macedonia",
        "norway",
        "poland",
        "portugal",
        "romania",
        "russia",
        "san marino",
        "serbia",
        "slovakia",
        "slovenia",
        "spain",
        "sweden",
        "switzerland",
        "turkey",
        "türkiye",
        "turkiye",
        "ukraine",
        "united kingdom",
        "uk",
        "vatican city",
        "holy see",
        "gibraltar",
        "isle of man",
        "jersey",
        "guernsey",
        "faroe islands",
        "greenland",
        "canada",
        "australia",
        "new zealand",
        "gbr",
        "can",
        "aus",
        "nzl",
        "irl",
        "deu",
        "nld",
        "swe",
        "nor",
        "dnk",
        "fin",
        "che",
        "lux",
        "aut",
        "bel",
        "fra",
        "esp",
        "ita",
        "prt",
        "pol",
        "isl",
        "kwt",
        "qat",
        "are",
        "sau",
        "bhr",
        "omn",
        "sgp",
    ]
    .into_iter()
    .collect()
});

pub static ASIA: LazyLock<HashSet<&'static str>> = LazyLock::new(|| {
    [
        "india",
        "ind",
        "pakistan",
        "pak",
        "united arab emirates",
        "are",
        "uae",
        "saudi arabia",
        "sau",
        "philippines",
        "bangladesh",
        "singapore",
        "kazakhstan",
        "japan",
        "indonesia",
        "south korea",
        "lbn",
        "lebanon",
        "israel",
        "isr",
        "qatar",
        "aze",
        "azerbaijan",
        "georgia",
        "tur",
        "turkey",
        "türkiye",
        "sri lanka",
        "chn",
        "china",
        "jor",
        "jordan",
        "cyprus",
        "thailand",
        "vietnam",
        "malaysia",
        "nepal",
        "afghanistan",
        "iran",
        "iraq",
        "kuwait",
        "bahrain",
        "oman",
        "taiwan",
        "hong kong",
        "macau",
        "cambodia",
        "laos",
        "myanmar",
        "mongolia",
        "uzbekistan",
        "tajikistan",
        "kyrgyzstan",
        "turkmenistan",
        "bhutan",
        "maldives",
        "timor-leste",
        "palestine",
        "yemen",
        "syria",
        "armenia",
    ]
    .into_iter()
    .collect()
});

/// `"Less than 5"` -> 5, `"15 to 20"` -> 20, `"50+"` -> 51, no number -> None.
pub fn proposals_upper(text: &str) -> Option<i64> {
    let t = text.to_lowercase();
    let max = NUMBERS.find_iter(&t).filter_map(|m| m.as_str().parse::<i64>().ok()).max()?;
    Some(if t.contains('+') || t.contains("more than") {
        max + 1
    } else {
        max
    })
}

pub static NUMBERS: LazyLock<Regex> = LazyLock::new(|| re(r"\d+"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proposal_counts() {
        assert_eq!(proposals_upper("Less than 5"), Some(5));
        assert_eq!(proposals_upper("20 to 50"), Some(50));
        assert_eq!(proposals_upper("50+"), Some(51));
        assert_eq!(proposals_upper("None"), None);
    }

    #[test]
    fn relevance() {
        assert!(relevant("Python FastAPI developer"));
        assert!(!relevant("Voice over artist for ads"));
    }
}
