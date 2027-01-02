//! Engine integration tests: one binary so all cases share the same
//! `support` helpers without per-binary dead-code allowances.

#[path = "../support/mod.rs"]
mod support;

mod all_jobs_control;
mod article_metadata;
mod cleanup;
mod clearance;
mod completion_count;
mod concurrent_slides;
mod config;
mod covers;
mod crash_recovery;
mod download_job;
mod durable_queue;
mod flight;
mod history;
mod holds;
mod job_controls;
mod job_output;
mod journal_mode;
mod listing;
mod listing_language;
mod naming;
mod output_modes;
mod persisted_roots;
mod persistence;
mod progress_updates;
mod proxy;
mod proxy_modes;
mod rate_limit;
mod reconnect;
mod recovery;
mod recycle_bin;
mod redownload;
mod redownload_followup;
mod redownload_review;
mod request_limit;
mod request_retries;
mod responsiveness;
mod runtime_handoff;
mod serialization_contract;
mod settings;
mod sidecars;
mod staging;
mod staging_leftovers;
mod submission_queue;
mod url_intake;
