use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use url::Url;

/// **Clearance Session**을 새로 요청한 결과.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ClearanceOutcome {
    /// 새 세션을 받았다. 엔진은 챌린지를 받은 요청을 한 번 다시 시도할 수 있다.
    Renewed,
    /// 확인이 끝나기 전에 사용자가 인증을 취소했다.
    Dismissed,
    /// 지금은 인증을 제공할 수 없다.
    Unavailable,
}

/// 챌린지를 받은 뒤 사람이 마치는 인증을 조율하는 포트.
///
/// 구현은 원시 쿠키 값을 노출하면 안 된다. 엔진은
/// [`crate::TransportError::ChallengeRequired`]가 실어 온 챌린지 URL을 넘기며 한
/// 번 묻고, `Renewed`이면 그 요청을 한 번만 다시 시도한다. 설정된 사이트 출처
/// 밖에서 받은 챌린지는 인증 창으로 풀 수 없으므로 이 포트를 부르지 않는다.
#[async_trait]
pub trait ClearanceProvider: Send + Sync {
    /// `challenged_url`은 챌린지를 받은 요청 또는 리다이렉트 홉의 URL이다.
    /// 인증이 끝난 뒤에는 이 URL로 세션이 다운로드용 연결에 통하는지 확인한다.
    async fn provide_clearance(&self, challenged_url: Url) -> ClearanceOutcome;
}
