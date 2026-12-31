//! 앱 명령 ACL 매니페스트를 생성한다.
//!
//! 여기 나열한 명령마다 `allow-<kebab-command>` 권한이 자동 생성된다. 새 앱
//! 명령을 추가하면 이 목록과 `capabilities/default.json`에 함께 넣어야 하며,
//! 빠뜨리면 Tauri ACL이 그 명령을 거부한다.
fn main() {
    let attributes =
        tauri_build::Attributes::new().app_manifest(tauri_build::AppManifest::new().commands(&[
            "submit_text",
            "force_redownload",
            "list_jobs",
            "pause_job",
            "resume_job",
            "cancel_job",
            "retry_job",
            "start_over_job",
            "remove_job",
            "clear_completed_jobs",
            "reset_completed_history",
            "delete_job_files",
            "open_job_output",
            "get_cover",
            "get_stored_cover",
            "load_listing",
            "cancel_listing",
            "add_listing_selection",
            "resolve_language",
            "cancel_resolve_language",
            "get_settings",
            "update_settings",
            "preview_output_path",
            "pick_download_root",
            "get_clearance_status",
            "open_clearance_window",
        ]));
    tauri_build::try_build(attributes).expect("failed to run tauri-build");
}
