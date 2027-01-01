use std::sync::Arc;

use async_trait::async_trait;
use url::Url;

/// 챌린지를 받았음을 셸에 알리는 포트.
///
/// 엔진은 설정된 사이트 출처에서 받은 챌린지로 새 `Clearance required` 보류를
/// 걸 때 한 번 부른다. 셸은 챌린지 URL을 기록해 `ClearanceStatus`를 바꾸고,
/// `rejected`가 아니면 인증 창을 저절로 한 번 연다. 세션 설치와 보류 해제는
/// 전송의 세션 세대가 바뀌는 것으로 엔진이 안다.
#[async_trait]
pub trait ClearanceProvider: Send + Sync {
    /// `challenged_url`은 챌린지를 받은 요청 또는 리다이렉트 홉의 URL이다.
    /// `rejected`는 새 세션으로도 챌린지가 풀리지 않아 인증이 받아들여지지
    /// 않았다는 뜻이다. 그러면 셸은 인증 창을 저절로 열지 않는다.
    /// `route_generation`은 챌린지를 받은 요청이 나간 경로 세대이며, 셸은 이 값이
    /// 현재 경로 세대와 다르면 이전 경로의 알림으로 보고 무시한다.
    async fn challenge_received(
        self: Arc<Self>,
        challenged_url: Url,
        rejected: bool,
        route_generation: u64,
    );
}
