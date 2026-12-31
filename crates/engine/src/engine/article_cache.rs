use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use crate::model::ArticleMetadata;

/// 알아보기로 읽은 **Article** 메타데이터를 다시 쓰는 시간.
const ARTICLE_METADATA_CACHE_LIFETIME: Duration = Duration::from_secs(60 * 60);

struct CachedArticleMetadata {
    metadata: ArticleMetadata,
    read_at: Instant,
    /// 캐시에 넣을 때의 시계 오프셋. 나중에 앞당긴 만큼만 나이에 더한다.
    inserted_offset: Duration,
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

    fn age(entry: &CachedArticleMetadata, clock_offset: Duration) -> Duration {
        let advanced = clock_offset.saturating_sub(entry.inserted_offset);
        Instant::now()
            .saturating_duration_since(entry.read_at)
            .saturating_add(advanced)
    }

    fn is_expired(entry: &CachedArticleMetadata, clock_offset: Duration) -> bool {
        Self::age(entry, clock_offset) >= ARTICLE_METADATA_CACHE_LIFETIME
    }

    fn prune(state: &mut ArticleCacheState) {
        let clock_offset = state.clock_offset;
        state
            .entries
            .retain(|_, entry| !Self::is_expired(entry, clock_offset));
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
        let inserted_offset = state.clock_offset;
        state.entries.insert(
            article_id,
            CachedArticleMetadata {
                metadata,
                read_at: Instant::now(),
                inserted_offset,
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
    fn expired_entries_are_pruned_and_entries_inserted_after_clock_advance_are_fresh() {
        let cache = ArticleMetadataCache::new();
        cache.insert(1, metadata(1));
        cache.advance_clock(Duration::from_secs(59 * 60 + 59));
        assert!(cache.get(1).is_some());
        cache.advance_clock(Duration::from_secs(2));
        assert!(cache.get(1).is_none());

        cache.insert(2, metadata(2));
        assert!(cache.get(2).is_some());
        cache.advance_clock(Duration::from_secs(60 * 60 + 1));
        cache.insert(3, metadata(3));
        let state = cache
            .state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        assert_eq!(state.entries.len(), 1);
        assert!(state.entries.contains_key(&3));
    }
}
