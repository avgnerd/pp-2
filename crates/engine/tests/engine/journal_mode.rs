use std::path::{Path, PathBuf};
use std::sync::Arc;

use rusqlite::Connection;
use url::Url;

use crate::support::TestClearanceProvider;
use hentaipaw_engine::{
    database_path, ClearanceOutcome, DownloaderEngine, EngineConfig, ReqwestSiteTransport,
    SiteOrigin,
};

async fn open_engine_on(data_root: &Path) -> DownloaderEngine {
    let downloads = data_root
        .parent()
        .expect("data root under a test directory")
        .join("downloads");
    let base_url = Url::parse("http://127.0.0.1:48777/").expect("valid loopback origin");
    let origin = SiteOrigin::from_url(&base_url).expect("valid loopback origin");
    let config = EngineConfig::new(base_url, downloads).expect("valid engine config");
    let transport = Arc::new(ReqwestSiteTransport::new(origin).expect("build reqwest transport"));
    let clearance = TestClearanceProvider::new(ClearanceOutcome::Unavailable);
    DownloaderEngine::open(config, data_root.to_path_buf(), transport, clearance)
        .await
        .expect("open engine on the test data root")
}

fn observed_journal_mode(database_path: &Path) -> String {
    let connection = Connection::open(database_path).expect("open observer connection");
    connection
        .query_row("PRAGMA journal_mode", [], |row| row.get::<_, String>(0))
        .expect("read journal_mode")
}

/// 현재 temp 디렉터리를 로컬 관리 공유(`\\localhost\<drive>$\...`) 경로로
/// 바꾼다. temp가 이미 UNC 경로이거나 드라이브 문자로 시작하지 않으면 None이다.
fn local_admin_share_temp_dir() -> Option<PathBuf> {
    let temp = std::env::temp_dir();
    let rendered = temp.to_string_lossy();
    let bytes = rendered.as_bytes();
    if bytes.len() < 3 || bytes[1] != b':' || bytes[0] == b'\\' {
        return None;
    }
    let drive = bytes[0] as char;
    let rest = rendered[2..].trim_start_matches(['\\', '/']);
    Some(PathBuf::from(format!(r"\\localhost\{drive}$\{rest}")))
}

/// 네트워크 경로를 만들 수 없으면 개발 환경에서는 skip하되, CI에서는 DELETE
/// journal mode 검증을 생략하지 않도록 명확한 메시지로 실패한다.
fn skip_or_fail_network_test(reason: &str) {
    if std::env::var_os("CI").is_some() {
        panic!("network journal-mode test requires a reachable local administrative share in CI: {reason}");
    }
    eprintln!("SKIP: network journal-mode test skipped: {reason}");
}

#[tokio::test]
async fn opening_the_engine_on_a_local_path_uses_wal_journal_mode() {
    let temp = tempfile::tempdir().expect("create local temp root");
    let data_root = temp.path().join("data");
    let engine = open_engine_on(&data_root).await;
    let mode = observed_journal_mode(&database_path(&data_root));
    engine.shutdown().await;
    drop(engine);
    assert_eq!(
        mode.to_ascii_lowercase(),
        "wal",
        "a local data root opened through DownloaderEngine::open must use WAL; observed {mode}"
    );
}

#[tokio::test]
async fn opening_the_engine_on_a_reachable_network_path_uses_delete_journal_mode() {
    let Some(share_temp) = local_admin_share_temp_dir() else {
        skip_or_fail_network_test("temp directory is not on a local drive letter");
        return;
    };
    let temp = match tempfile::Builder::new()
        .prefix("hentaipaw-network-journal-")
        .tempdir_in(&share_temp)
    {
        Ok(temp) => temp,
        Err(error) => {
            skip_or_fail_network_test(&format!(
                "could not create a directory under {} ({error})",
                share_temp.display()
            ));
            return;
        }
    };
    let data_root = temp.path().join("data");
    let engine = open_engine_on(&data_root).await;
    let mode = observed_journal_mode(&database_path(&data_root));
    engine.shutdown().await;
    drop(engine);
    drop(temp);
    assert_eq!(
        mode.to_ascii_lowercase(),
        "delete",
        "a reachable network data root opened through DownloaderEngine::open must use DELETE; observed {mode}"
    );
}
