//! Engine integration tests: one binary so all cases share the same
//! `support` helpers without per-binary dead-code allowances.

#[path = "../support/mod.rs"]
mod support;

mod article_metadata;
mod config;
mod download_job;
mod history;
mod persistence;
mod proxy;
mod serialization_contract;
mod settings;
