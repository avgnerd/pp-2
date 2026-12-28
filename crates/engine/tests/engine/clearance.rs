//! 챌린지 URL에 따른 ClearanceProvider 호출 게이트와, 확인을 통과한
//! **Clearance Session**을 넣으면 보류가 풀리고 기다리던 다운로드가 사용자 조작
//! 없이 이어지는 것을 실제 loopback HTTP 서버로 검증한다.

use crate::support::{
    install_verified_session, list_dir_sorted, staging_folder, submit_one_article, wait_for_hold,
    wait_for_terminal, EngineHarness, TestArticle, TestResponse, TestSite, VALID_JPEG, VALID_PNG,
    VALID_WEBP,
};
use hentaipaw_engine::{ClearanceSession, ErrorCode, JobStatus, QueueHold, TransportError, Url};

#[tokio::test]
async fn cross_origin_slide_challenge_fails_without_asking_for_clearance() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let slides = TestSite::start().await;
    let article_id = 9_810_001;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    slides.serve(&slide_path, TestResponse::challenge());
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![slides.url(&slide_path)];
    harness.site.publish(&article);

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::ChallengeRequired);
    assert_eq!(error.slide_index, Some(1));
    assert_eq!(error.status, None);
    assert_eq!(error.path, None);
    assert_eq!(error.retry_after_seconds, None);
    assert_eq!(
        harness.clearance.calls(),
        0,
        "a challenge from another origin cannot be solved by the clearance window"
    );
    assert!(
        harness.clearance.received_urls().is_empty(),
        "the provider must not receive a cross-origin challenge"
    );
    assert_eq!(
        slides.request_paths(),
        vec![slide_path],
        "the cross-origin Slide must not be retried"
    );
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path, viewer_path],
        "the configured site only serves the Article and viewer documents on this path"
    );
    assert_eq!(job.progress.completed, 0);
    assert_eq!(job.progress.total, Some(1));
    assert!(
        job.output_folder.is_none(),
        "Slides를 받는 중인 작업의 outputFolder는 null이어야 한다"
    );
    let folder = staging_folder(&harness.database_path(), &submitted.id);
    assert!(
        list_dir_sorted(&folder).is_empty(),
        "no Slide may be saved from a challenged cross-origin response"
    );
    assert!(
        !harness
            .download_root()
            .join(article_id.to_string())
            .exists(),
        "최종 폴더는 아직 나타나면 안 된다"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn challenge_on_a_cross_origin_redirect_hop_fails_without_asking_for_clearance() {
    let harness = EngineHarness::start().await;
    let other = TestSite::start().await;
    let article_id = 9_810_002;
    let article_path = format!("/articles/{article_id}");
    let target_path = format!("/challenged-{article_id}");
    harness.site.serve(
        &article_path,
        TestResponse::status(302).with_header("location", &other.url(&target_path)),
    );
    other.serve(&target_path, TestResponse::challenge());

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::ChallengeRequired);
    assert_eq!(error.slide_index, None);
    assert_eq!(error.status, None);
    assert_eq!(
        harness.clearance.calls(),
        0,
        "a challenge on a redirect hop to another origin cannot be solved by the clearance window"
    );
    assert!(
        harness.clearance.received_urls().is_empty(),
        "the provider must not receive the redirect hop's challenged URL"
    );
    assert_eq!(harness.site.request_paths(), vec![article_path]);
    assert_eq!(
        other.request_paths(),
        vec![target_path],
        "the cross-origin redirect target is requested once and not retried"
    );
    assert!(job.metadata.is_none());
    assert!(job.output_folder.is_none());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn cross_origin_challenge_on_the_retry_after_renewal_fails_without_asking_again() {
    let harness = EngineHarness::start().await;
    let other = TestSite::start().await;
    let article_id = 9_810_003;
    let article_path = format!("/articles/{article_id}");
    let target_path = format!("/challenged-after-renewal-{article_id}");
    let verify_path = format!("/verify-ok-{article_id}");
    let article_url = harness.site.url(&article_path);
    harness
        .site
        .serve(&verify_path, TestResponse::bytes(b"verified".to_vec()));

    // 첫 요청은 같은 출처에서 챌린지를 받고, 갱신 뒤의 재시도는 다른 출처로
    // 리다이렉트되어 그곳에서 챌린지를 받는다.
    harness.site.challenge_path_next(&article_path, 1);
    harness.site.serve(
        &article_path,
        TestResponse::status(302).with_header("location", &other.url(&target_path)),
    );
    other.serve(&target_path, TestResponse::challenge());

    let submitted = submit_one_article(&harness.engine, &article_url).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    assert_eq!(
        harness.clearance.calls(),
        1,
        "the provider is asked once for the same-origin challenge"
    );
    assert_eq!(
        harness.clearance.received_urls(),
        vec![Url::parse(&article_url).expect("valid article URL")],
        "the provider receives the original same-origin challenged URL"
    );

    // 확인을 통과한 세션을 설치하면 같은 출처의 챌린지는 풀리고 요청을 다시 보낸다.
    install_verified_session(
        &harness.transport,
        &harness.site.url(&verify_path),
        "renewed",
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Failed);
    let error = job.error.expect("explicit job failure");
    assert_eq!(error.code, ErrorCode::ChallengeRequired);
    assert_eq!(error.slide_index, None);
    assert_eq!(
        harness.clearance.calls(),
        1,
        "the provider is never asked again for the cross-origin retry"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    assert_eq!(
        harness.site.request_paths(),
        vec![article_path.clone(), verify_path, article_path],
        "the same-origin Article is fetched once and retried once after verification"
    );
    assert_eq!(other.request_paths(), vec![target_path]);
    assert!(job.metadata.is_none());
    assert!(job.output_folder.is_none());
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn same_origin_challenge_on_a_redirect_hop_passes_the_hop_url_to_the_provider() {
    let harness = EngineHarness::start().await;
    let article_id = 9_810_004;
    let article_path = format!("/articles/{article_id}");
    let landing_path = format!("/landing/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let verify_path = format!("/verify-ok-{article_id}");
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness
        .site
        .serve(&verify_path, TestResponse::bytes(b"verified".to_vec()));
    harness.site.serve_html(&viewer_path, article.viewer_html());
    harness.site.serve(
        &article_path,
        TestResponse::status(302).with_header("location", &landing_path),
    );
    harness
        .site
        .serve_html(&landing_path, article.article_html());
    harness.site.challenge_path_next(&landing_path, 1);

    let submitted = submit_one_article(&harness.engine, &harness.site.url(&article_path)).await;
    wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let landing_url = Url::parse(&harness.site.url(&landing_path)).expect("valid landing URL");
    assert_eq!(
        harness.clearance.received_urls(),
        vec![landing_url],
        "the provider must receive the redirect hop that carried the challenge, not the original Article URL"
    );
    assert_eq!(harness.clearance.calls(), 1);

    install_verified_session(
        &harness.transport,
        &harness.site.url(&verify_path),
        "renewed",
    )
    .await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;

    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    assert_eq!(
        harness.site.request_paths(),
        vec![
            article_path.clone(),
            landing_path.clone(),
            verify_path,
            article_path,
            landing_path,
            viewer_path,
            slide_path,
        ],
        "the same-origin redirect is followed, challenged once, and retried from the original Article URL after verification"
    );
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_challenged_url_finishes_downloading_after_a_verified_session_is_inserted() {
    let harness = EngineHarness::start().await;
    harness.use_id_template().await;
    let article_id = 9_820_101;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let slide_specs: [(&str, &[u8]); 3] = [
        ("1.webp", VALID_WEBP),
        ("2.jpg", VALID_JPEG),
        ("3.png", VALID_PNG),
    ];
    let mut article = TestArticle::new(article_id);
    for (file_name, bytes) in slide_specs {
        let path = format!("/cdn/{article_id}/{file_name}");
        harness
            .site
            .serve(&path, TestResponse::bytes(bytes.to_vec()));
        article.slide_urls.push(harness.site.url(&path));
    }
    harness.site.publish(&article);
    let cookie_name = "cf_clearance";
    let cookie_value = "verified-clearance-value";
    let webview_user_agent = "Mozilla/5.0 (Windows NT 10.0) WebView2 Test UA";
    harness
        .site
        .challenge_unless_cookie(cookie_name, cookie_value);
    let article_url = Url::parse(&harness.site.url(&article_path)).expect("valid article URL");

    // 1. 세션이 없으면 Article이 챌린지를 받는다. 작업은 실패하지 않고 Clearance
    // 보류에서 기다린다.
    let submitted = submit_one_article(&harness.engine, article_url.as_str()).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(waiting.status, JobStatus::Resolving);
    assert!(waiting.error.is_none());
    assert_eq!(harness.clearance.calls(), 1);
    assert_eq!(
        harness.clearance.received_urls(),
        vec![article_url.clone()],
        "the provider must receive the challenged Article URL"
    );
    assert_eq!(harness.clearance.rejecteds(), vec![false]);
    let after_challenge = harness.site.requests();
    assert_eq!(
        after_challenge.len(),
        1,
        "only the challenged Article may be requested without a session"
    );
    assert_eq!(after_challenge[0].path, article_path);
    assert!(
        after_challenge[0].cookie.is_none(),
        "no Cookie header may be sent before a Clearance Session exists: {:?}",
        after_challenge[0]
    );
    let app_user_agent = after_challenge[0]
        .user_agent
        .as_deref()
        .expect("every request sends a User-Agent");
    assert!(
        app_user_agent.starts_with("HentaiPawDownloader/"),
        "without a session the app User-Agent is used, not the WebView2 one: {app_user_agent:?}"
    );

    // 2. 챌린지를 받은 URL로 확인한 세션을 다운로드용 연결에 넣으면 보류가 풀린다.
    let session = ClearanceSession::new([(cookie_name, cookie_value)], webview_user_agent);
    let verified = harness
        .transport
        .verify_session(session, &article_url)
        .await
        .expect("the challenged URL accepts the verified session");
    harness
        .transport
        .install_session(verified)
        .expect("verified session installs on the site transport");
    let after_verification = harness.site.requests();
    let verification_requests = &after_verification[after_challenge.len()..];
    assert!(
        !verification_requests.is_empty(),
        "verification must actually request the challenged URL"
    );
    assert_eq!(
        verification_requests.len(),
        1,
        "verification must make exactly one request to the challenged URL"
    );
    for request in verification_requests {
        assert_eq!(request.path, article_path);
        assert!(
            request.has_cookie(cookie_name, cookie_value),
            "the verification request must carry the session cookie: {request:?}"
        );
        assert_eq!(
            request.user_agent.as_deref(),
            Some(webview_user_agent),
            "the verification request must use the WebView2 User-Agent: {request:?}"
        );
        assert_eq!(
            request.accept.as_deref(),
            Some("text/html"),
            "the verification request is a document request: {request:?}"
        );
        assert!(
            request
                .accept_encoding
                .as_deref()
                .is_some_and(|value| value.contains("gzip")),
            "the verification request must advertise gzip: {request:?}"
        );
    }
    let before_continue = after_verification.len();

    // 3. 보류가 풀리면 같은 작업이 챌린지 받은 Article 요청부터 이어서 모든
    // Slide를 저장하며 끝난다. 사용자가 URL을 다시 추가할 필요가 없다.
    let completed = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(
        completed.status,
        JobStatus::Completed,
        "error: {:?}",
        completed.error
    );
    assert_eq!(completed.progress.completed, 3);
    assert_eq!(completed.progress.total, Some(3));

    let after_download = harness.site.requests();
    let download_requests = &after_download[before_continue..];
    assert_eq!(
        download_requests
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>(),
        vec![
            article_path.clone(),
            viewer_path.clone(),
            format!("/cdn/{article_id}/1.webp"),
            format!("/cdn/{article_id}/2.jpg"),
            format!("/cdn/{article_id}/3.png"),
        ],
        "the resumed Download Job must fetch the Article, viewer and every Slide"
    );
    let document_paths = [article_path.clone(), viewer_path.clone()];
    for request in download_requests {
        assert!(
            request.has_cookie(cookie_name, cookie_value),
            "every download request must carry the Clearance Session cookie: {request:?}"
        );
        assert_eq!(
            request.user_agent.as_deref(),
            Some(webview_user_agent),
            "every download request must use the WebView2 User-Agent: {request:?}"
        );
        assert!(
            request
                .accept_encoding
                .as_deref()
                .is_some_and(|value| value.contains("gzip")),
            "every download request must advertise gzip: {request:?}"
        );
        if document_paths.contains(&request.path) {
            assert_eq!(
                request.accept.as_deref(),
                Some("text/html"),
                "document requests must use the document Accept header: {request:?}"
            );
            assert_eq!(
                request.referer, None,
                "document requests must not send a Referer: {request:?}"
            );
        } else {
            assert_eq!(
                request.accept.as_deref(),
                Some("image/*,*/*;q=0.8"),
                "Slide requests must use the image Accept header: {request:?}"
            );
            assert_eq!(
                request.referer.as_deref(),
                Some(harness.site.base_url().as_str()),
                "Slide requests must send the site root as Referer: {request:?}"
            );
        }
    }

    let folder = completed.output_folder.expect("output folder");
    assert_eq!(
        folder,
        harness.download_root().join(article_id.to_string()),
        "Slides must be saved under the Article's download folder"
    );
    let names = list_dir_sorted(&folder);
    assert_eq!(
        names,
        vec![
            "001.webp",
            "002.jpg",
            "003.png",
            "ComicInfo.xml",
            "info.json"
        ]
    );
    for ((_, bytes), name) in slide_specs.iter().zip(&names) {
        assert_eq!(
            std::fs::read(folder.join(name))
                .expect("read saved Slide")
                .as_slice(),
            *bytes,
            "{name} must contain the valid Slide bytes"
        );
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_failed_verification_keeps_the_previous_session() {
    let harness = EngineHarness::start().await;
    let article_id = 9_820_201;
    let article_path = format!("/articles/{article_id}");
    let viewer_path = format!("/viewer?articleId={article_id}&page=1");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    harness.site.publish(&article);
    harness
        .site
        .challenge_unless_cookie("cf_clearance", "good-value");
    let article_url = Url::parse(&harness.site.url(&article_path)).expect("valid article URL");

    let good_user_agent = "WebView2 Good UA";
    let stale_user_agent = "WebView2 Stale UA";
    let good = ClearanceSession::new([("cf_clearance", "good-value")], good_user_agent);
    let verified = harness
        .transport
        .verify_session(good, &article_url)
        .await
        .expect("a session the site accepts must pass verification");
    harness
        .transport
        .install_session(verified)
        .expect("verified session installs on the site transport");

    // 아직 챌린지를 받는 세션은 거부되고, 거부된 세션의 쿠키와 User-Agent로
    // 확인 요청이 실제로 나갔는지 서버 기록으로 확인한다.
    let stale = ClearanceSession::new([("cf_clearance", "stale-value")], stale_user_agent);
    let failure = harness
        .transport
        .verify_session(stale, &article_url)
        .await
        .expect_err("a session that is still challenged must be rejected");
    assert_eq!(
        failure,
        TransportError::ChallengeRequired(article_url.clone()),
        "a rejected verification reports the challenged URL"
    );
    let verification_records = harness.site.requests();
    assert!(
        verification_records
            .iter()
            .any(|request| request.has_cookie("cf_clearance", "good-value")),
        "the first verification must send the accepted session"
    );
    assert!(
        verification_records
            .iter()
            .any(|request| request.has_cookie("cf_clearance", "stale-value")
                && request.user_agent.as_deref() == Some(stale_user_agent)),
        "the rejected verification must have tried the stale session against the site"
    );

    // 실패한 교체는 이전 세션을 건드리지 않으므로, 다운로드 요청은 계속
    // 통과한 세션의 쿠키와 User-Agent를 쓴다.
    let before_submit = verification_records.len();
    let submitted = submit_one_article(&harness.engine, article_url.as_str()).await;
    let job = wait_for_terminal(&harness.engine, &submitted.id).await;
    assert_eq!(job.status, JobStatus::Completed, "error: {:?}", job.error);
    let after_download = harness.site.requests();
    let download_requests = &after_download[before_submit..];
    assert_eq!(
        download_requests
            .iter()
            .map(|request| request.path.clone())
            .collect::<Vec<_>>(),
        vec![article_path, viewer_path, slide_path]
    );
    for request in download_requests {
        assert!(
            request.has_cookie("cf_clearance", "good-value"),
            "the previously verified session must stay in use: {request:?}"
        );
        assert!(
            !request.has_cookie("cf_clearance", "stale-value"),
            "the rejected session must not be used: {request:?}"
        );
        assert_eq!(
            request.user_agent.as_deref(),
            Some(good_user_agent),
            "the rejected session's User-Agent must not be used: {request:?}"
        );
    }
    harness.engine.shutdown().await;
}

#[tokio::test]
async fn a_failed_verification_without_a_previous_session_does_not_insert_the_candidate() {
    let harness = EngineHarness::start().await;
    let article_id = 9_820_301;
    let article_path = format!("/articles/{article_id}");
    let slide_path = format!("/cdn/{article_id}/1.webp");
    harness
        .site
        .serve(&slide_path, TestResponse::bytes(VALID_WEBP.to_vec()));
    let mut article = TestArticle::new(article_id);
    article.slide_urls = vec![harness.site.url(&slide_path)];
    harness.site.publish(&article);
    harness
        .site
        .challenge_unless_cookie("cf_clearance", "good-value");
    let article_url = Url::parse(&harness.site.url(&article_path)).expect("valid article URL");

    let stale_user_agent = "WebView2 Stale UA";
    let stale = ClearanceSession::new([("cf_clearance", "stale-value")], stale_user_agent);
    let failure = harness
        .transport
        .verify_session(stale, &article_url)
        .await
        .expect_err("a session that is still challenged must be rejected");
    assert_eq!(
        failure,
        TransportError::ChallengeRequired(article_url.clone())
    );
    let before_submit = harness.site.requests().len();

    let submitted = submit_one_article(&harness.engine, article_url.as_str()).await;
    let held = wait_for_hold(&harness.engine, |hold| {
        hold == Some(QueueHold::ClearanceRequired { rejected: false })
    })
    .await;
    let waiting = held
        .jobs
        .iter()
        .find(|job| job.id == submitted.id)
        .expect("submitted job");
    assert_eq!(
        waiting.status,
        JobStatus::Resolving,
        "a challenge holds the job instead of failing it"
    );
    assert!(waiting.error.is_none());
    assert_eq!(harness.clearance.received_urls(), vec![article_url]);

    let after_download = harness.site.requests();
    let job_requests = &after_download[before_submit..];
    assert_eq!(
        job_requests.len(),
        1,
        "the challenged Article is requested once and not retried"
    );
    assert!(
        !job_requests[0].has_cookie("cf_clearance", "stale-value"),
        "the rejected candidate cookie must not be attached: {:?}",
        job_requests[0]
    );
    assert_ne!(
        job_requests[0].user_agent.as_deref(),
        Some(stale_user_agent),
        "the rejected candidate User-Agent must not be attached: {:?}",
        job_requests[0]
    );
    harness.engine.shutdown().await;
}
