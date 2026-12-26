//! Slide `src` 합계 검사가 복제보다 먼저인지 할당량으로 확인하는 별도 시험
//! 바이너리다.
//!
//! 계수 전역 할당자를 이 바이너리에만 두어 다른 Flight 시험의 동시 할당이
//! 측정에 섞이지 않게 한다.

use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use hentaipaw_engine::{ClearanceOutcome, ErrorCode, JobStatus};
use serde_json::json;

#[allow(dead_code)]
#[path = "support/mod.rs"]
mod support;

use support::{submit_one_article, wait_for_terminal, EngineHarness, TestArticle};

struct CountingAllocator;

static TRACKING: AtomicBool = AtomicBool::new(false);
static ALLOCATED_BYTES: AtomicUsize = AtomicUsize::new(0);

unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc(layout) };
        if !pointer.is_null() && TRACKING.load(Ordering::Relaxed) {
            ALLOCATED_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let pointer = unsafe { System.alloc_zeroed(layout) };
        if !pointer.is_null() && TRACKING.load(Ordering::Relaxed) {
            ALLOCATED_BYTES.fetch_add(layout.size(), Ordering::Relaxed);
        }
        pointer
    }

    unsafe fn realloc(&self, pointer: *mut u8, layout: Layout, new_size: usize) -> *mut u8 {
        let new_pointer = unsafe { System.realloc(pointer, layout, new_size) };
        if !new_pointer.is_null() && TRACKING.load(Ordering::Relaxed) {
            ALLOCATED_BYTES.fetch_add(new_size, Ordering::Relaxed);
        }
        new_pointer
    }

    unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
        unsafe { System.dealloc(pointer, layout) };
    }
}

#[global_allocator]
static GLOBAL_ALLOCATOR: CountingAllocator = CountingAllocator;

fn begin_allocation_tracking() {
    ALLOCATED_BYTES.store(0, Ordering::SeqCst);
    TRACKING.store(true, Ordering::SeqCst);
}

fn end_allocation_tracking() -> usize {
    TRACKING.store(false, Ordering::SeqCst);
    ALLOCATED_BYTES.load(Ordering::SeqCst)
}

fn t_row(id: u64, text: &str) -> String {
    format!("{id:x}:T{:x},{text}", text.len())
}

fn viewer_document(buffer: &str) -> String {
    let payload = serde_json::to_string(buffer).expect("JSON script string");
    format!(
        concat!(
            "<!DOCTYPE html><html><body><div id=\"viewer\"></div>",
            "<script>(self.__next_f=self.__next_f||[]).push([0]);",
            "self.__next_f.push([2,null])</script>",
            "<script>self.__next_f.push([1,{payload}])</script>",
            "</body></html>",
        ),
        payload = payload,
    )
}

#[tokio::test]
async fn rejects_over_limit_shared_src_before_cloning_them() {
    let article_id = 1_000_039;
    let harness = EngineHarness::start(ClearanceOutcome::Unavailable).await;
    let shared_path = format!("/cdn/1000039/{}.webp", "s".repeat(64 * 1024));
    let shared_url = harness.site.url(&shared_path);
    let slide_count = (16 * 1024 * 1024) / shared_url.len() + 1;
    let slides = (0..slide_count)
        .map(|_| json!({"src": "$a"}))
        .collect::<Vec<_>>();
    let payload = json!({
        "articleId": article_id.to_string(),
        "slides": slides,
    });
    let buffer = format!("{}1:{payload}\n", t_row(0xa, &shared_url));
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    harness
        .site
        .serve_html(&article_path, TestArticle::new(article_id).article_html());
    harness
        .site
        .serve_html(&viewer_path, viewer_document(&buffer));
    let article_url = harness.site.url(&article_path);

    begin_allocation_tracking();
    let submitted = submit_one_article(&harness.engine, &article_url).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    let allocated = end_allocation_tracking();

    assert_eq!(job.status, JobStatus::Failed, "error: {:?}", job.error);
    let error = job.error.as_ref().expect("explicit layout failure");
    assert_eq!(error.code, ErrorCode::SiteLayoutChanged, "{error:?}");
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path, viewer_path],
        "an over-limit src total must not request any Slide"
    );
    // 실측 정상 경로는 1.5 MB 안팎이고, 검사 앞 Vec<String> 복제 변이는 src
    // 합계(16 MiB 초과분)를 통째로 더해 18 MB 안팎이다. 그 사이를 경계로 둔다.
    let allocation_ceiling = 8 * 1024 * 1024;
    assert!(
        allocated < allocation_ceiling,
        "rejecting over-limit shared srcs allocated {allocated} bytes, exceeding the \
         {allocation_ceiling}-byte ceiling; srcs must be checked before they are cloned"
    );
    harness.engine.shutdown().await;
}
