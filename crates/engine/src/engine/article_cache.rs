use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::model::ArticleMetadata;

/// 알아보기로 읽은 **Article** 메타데이터를 다시 쓰는 시간.
const ARTICLE_METADATA_CACHE_LIFETIME: Duration = Duration::from_secs(60 * 60);

struct CachedArticleMetadata {
    metadata: ArticleMetadata,
    expires_at: Instant,
}

struct ArticleCacheState {
    entries: HashMap<u64, CachedArticleMetadata>,
    /// 유효 시간 시험에서만 움직이는 시계 오프셋.
    clock_offset: Duration,
}

/// 알아보기로 읽은 **Article** 메타데이터의 메모리 캐시.
///
/// 만료된 항목은 읽기와 쓰기 때마다 지워 오래 켜 둔 동안 쌓이지 않게 한다.
pub(super) struct ArticleMetadataCache {
    state: Mutex<ArticleCacheState>,
}

impl ArticleMetadataCache {
    pub(super) fn new() -> Self {
        Self {
            state: Mutex::new(ArticleCacheState {
                entries: HashMap::new(),
                clock_offset: Duration::ZERO,
            }),
        }
    }

    fn now(state: &ArticleCacheState) -> Instant {
        Instant::now() + state.clock_offset
    }

    fn prune(state: &mut ArticleCacheState) {
        let now = Self::now(state);
        state.entries.retain(|_, entry| entry.expires_at > now);
    }

    pub(super) fn get(&self, article_id: u64) -> Option<ArticleMetadata> {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut state);
        state
            .entries
            .get(&article_id)
            .map(|entry| entry.metadata.clone())
    }

    pub(super) fn insert(&self, article_id: u64, metadata: ArticleMetadata) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        Self::prune(&mut state);
        let expires_at = Self::now(&state) + ARTICLE_METADATA_CACHE_LIFETIME;
        state.entries.insert(
            article_id,
            CachedArticleMetadata {
                metadata,
                expires_at,
            },
        );
    }

    pub(super) fn remove(&self, article_id: u64) {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .entries
            .remove(&article_id);
    }

    pub(super) fn advance_clock(&self, elapsed: Duration) {
        let mut state = self
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        state.clock_offset = state.clock_offset.saturating_add(elapsed);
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

    #[test]
    fn expired_entries_do_not_accumulate_in_memory() {
        let cache = ArticleMetadataCache::new();
        cache.insert(1, metadata(1));
        cache.advance_clock(Duration::from_secs(60 * 60 + 1));
        cache.insert(2, metadata(2));
        let state = cache
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(state.entries.len(), 1);
        assert!(state.entries.contains_key(&2));
    }
}
