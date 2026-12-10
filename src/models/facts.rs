//! `JOB_FACTS: {json}` written by the FETCH step. Numbers keep the text Python would print for them.

use serde_json::{Map, Value};

use crate::support::{py_number, py_str};

#[derive(Clone, Debug, Default)]
pub struct JobFacts(pub Map<String, Value>);

/// A usable non-negative number and how Python would print it.
#[derive(Clone, Debug, PartialEq)]
pub struct Num {
    pub v: f64,
    pub repr: String,
}

impl JobFacts {
    /// `number(facts.get(key))`: ints and floats only (not booleans), finite, not negative.
    pub fn number(&self, key: &str) -> Option<Num> {
        match self.0.get(key) {
            Some(Value::Number(n)) => n
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0)
                .map(|v| Num { v, repr: py_number(n) }),
            _ => None,
        }
    }

    pub fn str_eq(&self, key: &str, want: &str) -> bool {
        matches!(self.0.get(key), Some(Value::String(s)) if s == want)
    }

    pub fn raw(&self, key: &str) -> Option<&Value> {
        self.0.get(key)
    }

    pub fn repr(&self, key: &str) -> String {
        py_str(self.0.get(key))
    }

    pub fn set(&mut self, key: &str, v: Value) {
        self.0.insert(key.to_string(), v);
    }
}

/// `str(value)` for an optional number.
pub fn show(n: &Option<Num>) -> String {
    n.as_ref().map_or_else(|| "None".to_string(), |n| n.repr.clone())
}
