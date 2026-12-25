use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use url::Url;

use crate::error::EngineError;

/// Lifecycle of one **Download Job**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobStatus {
    Queued,
    Resolving,
    Downloading,
    Completed,
    Failed,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed)
    }
}

/// How many **Slides** of the resolved **Slide Sequence** have been saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub completed: u32,
    pub total: Option<u32>,
}

/// A named site metadata value together with the numeric id carried by its href.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TagRef {
    pub id: u32,
    pub name: String,
}

/// Normalized **Article** language. Unrecognized and absent values stay explicit;
/// a BCP 47 code is only attached to a label that is actually known.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum Language {
    Mapped { name: String, code: String },
    Unrecognized { name: String },
    Missing,
}

/// Normalized **Article** metadata parsed from `/articles/{id}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ArticleMetadata {
    pub article_id: u64,
    pub title: String,
    pub artists: Vec<TagRef>,
    pub groups: Vec<TagRef>,
    pub parodies: Vec<TagRef>,
    pub characters: Vec<TagRef>,
    pub tags: Vec<TagRef>,
    pub language: Language,
    pub category: Option<TagRef>,
    pub cover_url: Url,
}

/// The user-visible state of one **Download Job**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DownloadJob {
    pub id: String,
    pub article_id: u64,
    pub source_url: Url,
    pub status: JobStatus,
    pub progress: JobProgress,
    pub metadata: Option<ArticleMetadata>,
    pub output_folder: Option<PathBuf>,
    pub error: Option<EngineError>,
}

/// A complete, ordered view of the engine's **Download Jobs**.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    pub revision: u64,
    pub jobs: Vec<DownloadJob>,
}

/// Persistent user Settings.
///
/// Serialized as `{ "downloadRoot": "..." }`; later tickets add fields to this
/// struct and to the single-row `settings` table.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub download_root: PathBuf,
}

/// One persistent **Completed History** record, keyed by Article id.
///
/// It is independent of the visible Download Job list and of whether the saved
/// files still exist. `completed_at` is stored and serialized in UTC as RFC
/// 3339.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompletedHistoryRecord {
    pub article_id: u64,
    pub title: String,
    pub source_url: Url,
    pub output_folder: PathBuf,
    pub slide_count: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub completed_at: OffsetDateTime,
}
