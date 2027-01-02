use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use url::Url;

use crate::error::EngineError;
use crate::intake::{Listing, ListingKind};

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

    /// 진행 중인 **Download Job**인지. 계약의 `queued`, `resolving`, `downloading`.
    pub fn is_in_progress(self) -> bool {
        matches!(self, Self::Queued | Self::Resolving | Self::Downloading)
    }
}

/// How many **Slides** of the resolved **Slide Sequence** have been saved, and
/// the current download speed.
///
/// `completed`는 DB에 커밋된 검증 **Slide** 수다. `bytes_per_second`는 받는 중인
/// 작업의 최근 몇 초 평균 속도이며, 받는 중이 아니거나 아직 모르면 `None`이다.
/// DB에는 저장하지 않는다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase")]
pub struct JobProgress {
    pub completed: u32,
    pub total: Option<u32>,
    pub bytes_per_second: Option<u64>,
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

/// 요청 제한 때문에 기다리는 **Download Job** 하나와 다시 시작하는 때.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitJobWait {
    pub job_id: String,
    /// 이 작업이 다시 요청을 보낼 수 있는 때(UTC, RFC 3339).
    #[serde(with = "time::serde::rfc3339")]
    pub resume_at: OffsetDateTime,
}

/// 요청 제한 때문에 기다리는 **Listing** 읽기 하나와 다시 시작하는 때.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitListingWait {
    pub request_id: String,
    /// 이 읽기가 다시 요청을 보낼 수 있는 때(UTC, RFC 3339).
    #[serde(with = "time::serde::rfc3339")]
    pub resume_at: OffsetDateTime,
}

/// 요청 제한 때문에 기다리는 언어 알아보기 요청 하나와 다시 시작하는 때.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitResolveWait {
    pub request_id: String,
    /// 이 요청이 다시 요청을 보낼 수 있는 때(UTC, RFC 3339).
    #[serde(with = "time::serde::rfc3339")]
    pub resume_at: OffsetDateTime,
}

/// 요청 제한으로 기다리는 **Download Job**, **Listing** 읽기, 언어 알아보기 요청.
///
/// 표지 요청은 요청 제한 대기를 기다리지 않고 바로 거부하므로 `rateLimit`에
/// 실리지 않는다. 대기 중인 요청이 없어지거나 대기가 끝나면 `null`이 된다.
/// 남은 시간은 줄어드는 중에도 값이 바뀌지 않으며, 대기 시작·종료·재개 시각
/// 변경 때만 스냅샷 `revision`이 커진다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RateLimitState {
    pub jobs: Vec<RateLimitJobWait>,
    pub listings: Vec<RateLimitListingWait>,
    pub resolves: Vec<RateLimitResolveWait>,
}

/// A complete, ordered view of the engine's **Download Jobs** and queue hold.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EngineSnapshot {
    pub revision: u64,
    pub jobs: Vec<DownloadJob>,
    /// 대기열 보류. 없으면 `null`이다.
    pub hold: Option<QueueHold>,
    /// 요청 제한으로 기다리는 작업·**Listing** 읽기·언어 알아보기. 없으면 `null`이다.
    pub rate_limit: Option<RateLimitState>,
}

/// 진행률 갱신에 실린 **Download Job** 하나의 현재 값.
///
/// 증가분이 아니라 그 갱신을 만든 시점의 절댓값이다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgressEntry {
    pub id: String,
    pub progress: JobProgress,
}

/// 진행률과 속도만 바뀐 갱신. 셸의 `jobs-progress` 이벤트 본문이다.
///
/// `base_revision`은 바로 앞에 발행한 갱신(전체 스냅샷이든 진행률이든)의
/// `revision`이고, `revision`은 이 갱신의 revision이다. `jobs`에는 그 사이 값이
/// 바뀐 작업만 들어간다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JobProgressUpdate {
    pub base_revision: u64,
    pub revision: u64,
    pub jobs: Vec<JobProgressEntry>,
}

/// 엔진이 관찰자에게 내보내는 갱신.
///
/// `Snapshot`은 작업 추가·제거, 상태, 작품 정보, 저장 위치, 오류, 대기열 보류
/// 처럼 진행률 간격을 기다리지 않고 알리는 전체 상태다. `Progress`는 진행률과
/// 속도만 바뀐 갱신이다. 모든 갱신의 `revision`은 발행마다 1씩 커진다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineUpdate {
    Snapshot(EngineSnapshot),
    Progress(JobProgressUpdate),
}

/// Persistent user Settings.
///
/// `{ "downloadRoot": "...", "metadataSidecars": true, "outputTemplate": "...",
/// "outputMode": "folder", "maxConcurrentJobs": 2,
/// "maxConcurrentSlidesPerJob": 4, "maxConcurrentRequests": 8,
/// "listingBatchPages": 10, "proxy": { "mode": "system", "address": "" } }`
/// JSON으로 직렬화한다. `metadataSidecars`의 기본값은 `true`, `outputTemplate`의
/// 기본값은 `[{artist}] {title} ({id})`, `outputMode`의 기본값은 `folder`,
/// `proxy`의 기본값은 `system`과 빈 주소다. 저장 폴더, 이름 규칙, **Output
/// Mode**, **Metadata Sidecar**는 **Download Job**을 추가할 때 캡처하지만, 동시
/// 처리 한도 세 값, 한 묶음의 **Listing** 쪽 수와 프록시 설정은 앱 전체의 현재
/// 설정이다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub download_root: PathBuf,
    pub metadata_sidecars: bool,
    pub output_template: String,
    pub output_mode: OutputMode,
    pub max_concurrent_jobs: u32,
    pub max_concurrent_slides_per_job: u32,
    pub max_concurrent_requests: u32,
    pub listing_batch_pages: u32,
    pub proxy: crate::proxy::ProxySettings,
}

/// **Download Job**을 추가할 때 캡처하는 Settings 네 항목.
///
/// 앱 전체의 현재 동시 처리 한도는 작업마다 고정하지 않으므로 여기에 넣지 않는다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct JobSettings {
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

/// 사용자가 **Listing** 선택 창에서 추가하기로 고른 **Listing Candidate** 하나.
///
/// `redownload`가 `true`면 완료 배지를 보고 다시 선택한 작품이라
/// `Force Re-download`로 추가한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListingSelection {
    pub article_id: u64,
    pub redownload: bool,
}

/// 한 쪽 **Listing**에서 읽은 **Listing Candidate**.
///
/// `completed`는 **Completed History**에 남아 있는지, `active`는 끝나지 않은
/// **Download Job**이 있는지를 나타낸다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListingCandidate {
    pub article_id: u64,
    pub title: String,
    pub language: Language,
    pub completed: bool,
    pub active: bool,
}

/// `load_listing` 결과: 한 쪽 **Listing**의 후보 목록, 읽은 쪽 번호, 다음 쪽
/// 표시와 후보를 판정한 시점의 엔진 스냅샷.
///
/// `snapshot`은 `completed`·`active`를 정한 바로 그 시점의 상태이며, 이 결과를
/// 만들기 위해 새 스냅샷을 발행하거나 `revision`을 올리지 않는다.
/// `page`는 요청한 쪽 번호이거나 제출한 주소에서 읽은 쪽 번호다. 쪽 번호가 없는
/// 주소는 `1`이고, 주소의 `page` 값을 `u32`로 읽을 수 없거나 범위를 넘으면
/// `None`이다. `has_next`는 이 격자에 붙은 쪽 이동의 다음 쪽 링크로 정하며,
/// 빈 결과에는 다음 쪽이 없다.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ListingPage {
    pub kind: ListingKind,
    pub url: String,
    pub page: Option<u32>,
    pub has_next: bool,
    pub candidates: Vec<ListingCandidate>,
    pub snapshot: EngineSnapshot,
}
