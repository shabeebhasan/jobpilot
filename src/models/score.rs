//! A job's local score. Serialized with the same keys as the Python scorer, because
//! `state/scored-scans/*.json` is read by other scripts.

use serde::{Serialize, Serializer, ser::SerializeMap};

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Criterion {
    pub score: f64,
    pub max: u32,
    pub reason: String,
    pub unknown: bool,
}

#[derive(Clone, Debug, Serialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub title: String,
    pub matches: Vec<String>,
    pub url: Option<String>,
}

#[derive(Clone, Copy, Debug, Serialize, PartialEq, Eq)]
pub enum Grade {
    A,
    B,
    C,
    D,
}

impl Grade {
    pub fn from_total(total: f64) -> Self {
        match total {
            t if t >= 80.0 => Self::A,
            t if t >= 65.0 => Self::B,
            t if t >= 50.0 => Self::C,
            _ => Self::D,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::A => "Strong opportunity",
            Self::B => "Worth reviewing",
            Self::C => "Backup",
            Self::D => "Low priority",
        }
    }
}

#[derive(Clone, Debug, Serialize)]
pub struct Score {
    pub version: &'static str,
    pub total: f64,
    pub grade: Grade,
    /// In weight order: Skills, Proof, Budget, Competition, Client, Clarity, Level.
    #[serde(serialize_with = "as_map")]
    pub criteria: Vec<(&'static str, Criterion)>,
    pub unknown: Vec<String>,
    pub concerns: Vec<String>,
    pub strong_point: String,
    pub projects: Vec<Project>,
    pub emails: Vec<String>,
    pub method: &'static str,
}

impl Score {
    pub fn criterion(&self, name: &str) -> &Criterion {
        &self.criteria.iter().find(|(n, _)| *n == name).expect("known criterion").1
    }
}

fn as_map<S: Serializer>(items: &[(&'static str, Criterion)], s: S) -> Result<S::Ok, S::Error> {
    let mut m = s.serialize_map(Some(items.len()))?;
    for (k, v) in items {
        m.serialize_entry(k, v)?;
    }
    m.end()
}
