//! jobpilot: the Upwork job watcher, ported from Python to Rust one module at a time.
//!
//! Layout (MVC plus services, like a Laravel API):
//! - `models`: candidates, job facts, scores, gate state
//! - `repositories`: the watcher's `state/` folder, same files and formats as the Python version
//! - `services`: scan gate, prefilter, scoring, report ranking, catalog, embeddings
//! - `controllers`: thin CLI handlers with the same contracts as the Python scripts
//! - `config`: every threshold and setting, read from the same `.env`

pub mod config;
pub mod controllers;
pub mod error;
pub mod models;
pub mod repositories;
pub mod services;
pub mod support;
