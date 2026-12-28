use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use url::Url;

use crate::error::EngineError;
use crate::intake::Listing;

/// Lifecycle of one **Download Job**.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum JobStatus {
    Queued,
    Resolving,
    Downloading,
    /// 사용자가 일시정지한 **Download Job**. 끝나지 않았고 스스로 시작하지 않는다.
    Paused,
    Completed,
    Failed,
    /// 사용자가 취소한 **Download Job**. 끝난 작업이다.
    Cancelled,
}

impl JobStatus {
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }
}

/// How many **Slides** of the resolved **Slide Sequence** have been saved.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub completed: u32,
    pub total: Option<u32>,
}

/// 완료할 때 만들 결과물의 모양.
///
/// 설정에 저장되고 **Download Job**을 추가할 때 그 작업에 캡처된다. 기본값은
/// 폴더만 만드는 [`Self::Folder`]다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub enum OutputMode {
    #[default]
    Folder,
    Cbz,
    FolderAndCbz,
}

impl OutputMode {
    /// 이 모드가 최종 폴더를 만드는지.
    pub(crate) fn writes_folder(self) -> bool {
        matches!(self, Self::Folder | Self::FolderAndCbz)
    }

    /// 이 모드가 `.cbz` 파일을 만드는지.
    pub(crate) fn writes_archive(self) -> bool {
        matches!(self, Self::Cbz | Self::FolderAndCbz)
    }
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
    pub output_archive: Option<PathBuf>,
    pub error: Option<EngineError>,
    /// `Force Re-download`로 추가한 교체 작업인지.
    pub is_replacement: bool,
}

/// 앱 전체에 한 번에 하나만 있는 대기열 보류.
///
/// [`EngineSnapshot::hold`]가 이 값을 싣는다. 대기열 보류는 `null`,
/// `clearanceRequired`, `networkBlocked` 중 하나이며 바뀔 때마다 스냅샷
/// `revision`이 커진다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum QueueHold {
    /// 사이트 출처가 `cf-mitigated: challenge`로 응답해 보류했다. `rejected`는
    /// 새 세션이 받아들여지지 않았다는 뜻이다.
    ClearanceRequired { rejected: bool },
    /// 한 호스트의 연결 수립 예산을 다 써 보류했다.
    NetworkBlocked,
}

/// A complete, ordered view of the engine's **Download Jobs** and queue hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    pub revision: u64,
    pub jobs: Vec<DownloadJob>,
    /// 대기열 보류. 없으면 `null`이다.
    pub hold: Option<QueueHold>,
}

/// Persistent user Settings.
///
/// `{ "downloadRoot": "...", "metadataSidecars": true, "outputTemplate": "...",
/// "outputMode": "folder" }` JSON으로 직렬화한다. `metadataSidecars`의 기본값은
/// `true`, `outputTemplate`의 기본값은 `[{artist}] {title} ({id})`,
/// `outputMode`의 기본값은 `folder`이며, 변경한 값은 이후에 추가하는
/// **Download Job**부터 적용된다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub download_root: PathBuf,
    pub metadata_sidecars: bool,
    pub output_template: String,
    pub output_mode: OutputMode,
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
    pub output_folder: Option<PathBuf>,
    pub output_archive: Option<PathBuf>,
    pub slide_count: u32,
    #[serde(with = "time::serde::rfc3339")]
    pub completed_at: OffsetDateTime,
}

/// 이미 **Completed History**에 있어 작업을 만들지 않은 **Article**.
///
/// 화면은 이 값으로 `이미 받은 작품` 확인을 띄운다. 파일이 마지막 저장
/// 위치에 남아 있는지는 보지 않는다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AlreadyDownloadedArticle {
    pub article_id: u64,
    pub title: String,
    #[serde(with = "time::serde::rfc3339")]
    pub completed_at: OffsetDateTime,
    pub output_folder: Option<PathBuf>,
    pub output_archive: Option<PathBuf>,
}

/// A newly created **Download Job** reported by `submit_text`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddedJob {
    pub job_id: String,
    pub article_id: u64,
}

/// Why an **Article** id was reported as a duplicate by `submit_text`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateReason {
    RepeatedInSubmission,
    AlreadyActive,
}

/// One duplicate **Article** in a `submit_text` result. There is at most one
/// entry per Article id, and `already_active` wins when both reasons apply.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DuplicateArticle {
    pub article_id: u64,
    pub reason: DuplicateReason,
}

/// Result of one `submit_text` call: the snapshot that includes the added
/// **Download Jobs**, what was added, what was duplicate, and which **Listing**
/// URLs were recognized but are not supported yet.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SubmissionResult {
    pub snapshot: EngineSnapshot,
    pub added: Vec<AddedJob>,
    pub duplicates: Vec<DuplicateArticle>,
    pub listings: Vec<Listing>,
    /// 제출한 **Article** 중 완료 기록에 있고 진행 중인 작업이 없어 작업을
    /// 만들지 않은 항목.
    pub already_downloaded: Vec<AlreadyDownloadedArticle>,
}
