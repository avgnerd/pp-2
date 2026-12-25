//! Engine integration tests: one binary so all cases share the same
//! `support` helpers without per-binary dead-code allowances.

#[path = "../support/mod.rs"]
mod support;

mod article_metadata;
mod download_job;
mod serialization_contract;
