use std::collections::HashMap;
use std::sync::Mutex;
use std::time::Duration;

use tokio::time::Instant;

use crate::model::ArticleMetadata;

/// 알아보기로 읽은 **Article** 메타데이터를 다시 쓰는 시간.
const ARTICLE_METADATA_CACHE_LIFETIME: Duration = Duration::from_secs(60 * 60);

struct CachedArticleMetadata {
    metadata: ArticleMetadata,
    expires_at: Instant,
}

#[derive(Default)]
struct CacheState {
    metadata: HashMap<u64, CachedArticleMetadata>,
    /// 이 작품의 마지막 `Start over` 시각. 이보다 앞서거나 같은 시각에 서버로
    /// 보낸 요청의 응답은 캐시에 쓰지 않는다. 앱이 켜져 있는 동안 남긴다.
    started_over_at: HashMap<u64, Instant>,
}

/// 알아보기로 읽은 **Article** 메타데이터의 메모리 캐시.
///
/// 만료된 항목은 읽기와 쓰기 때마다 지워 오래 켜 둔 동안 쌓이지 않게 한다.
pub(super) struct ArticleMetadataCache {
    state: Mutex<CacheState>,
}

impl ArticleMetadataCache {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(CacheState::default()),
        }
    }

    fn prune(state: &mut CacheState) {
        let now = Instant::now();
        state.metadata.retain(|_, entry| entry.expires_at > now);
    }

    pub(super) fn get(&self, article_id: u64) -> Option<ArticleMetadata> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut state);
        state
            .metadata
            .get(&article_id)
            .map(|entry| entry.metadata.clone())
    }

    pub(super) fn insert(&self, article_id: u64, metadata: ArticleMetadata, sent_at: Instant) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut state);
        if state
            .started_over_at
            .get(&article_id)
            .is_some_and(|started_over_at| sent_at <= *started_over_at)
        {
            return;
        }
        let expires_at = Instant::now() + ARTICLE_METADATA_CACHE_LIFETIME;
        state.metadata.insert(
            article_id,
            CachedArticleMetadata {
                metadata,
                expires_at,
            },
        );
    }

    pub(super) fn remove(&self, article_id: u64) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut state);
        state.metadata.remove(&article_id);
        state.started_over_at.insert(article_id, Instant::now());
    }
}

#[cfg(test)]
mod tests {
    use url::Url;

    use super::*;
    use crate::model::Language;

    fn metadata(article_id: u64) -> ArticleMetadata {
        ArticleMetadata {
            article_id,
            title: format!("Article {article_id}"),
            artists: Vec::new(),
            groups: Vec::new(),
            parodies: Vec::new(),
            characters: Vec::new(),
            tags: Vec::new(),
            language: Language::Missing,
            category: None,
            cover_url: Url::parse(&format!("https://example.invalid/covers/{article_id}.webp"))
                .expect("valid cover URL"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn expired_entries_do_not_accumulate_in_memory() {
        let cache = ArticleMetadataCache::new();
        cache.insert(1, metadata(1), Instant::now());
        tokio::time::advance(Duration::from_secs(60 * 60 + 1)).await;
        cache.insert(2, metadata(2), Instant::now());
        let state = cache
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(state.metadata.len(), 1);
        assert!(state.metadata.contains_key(&2));
    }

    #[tokio::test(start_paused = true)]
    async fn metadata_sent_before_start_over_is_not_cached_after_an_hour() {
        let cache = ArticleMetadataCache::new();
        let sent_at = Instant::now();
        cache.remove(1);
        tokio::time::advance(Duration::from_secs(60 * 60 + 1)).await;
        cache.insert(1, metadata(1), sent_at);
        assert!(
            cache.get(1).is_none(),
            "metadata from a request sent before Start over must not be cached after an hour"
        );
    }
}
