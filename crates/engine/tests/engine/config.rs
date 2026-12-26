use hentaipaw_engine::{EngineConfig, Url};
use std::path::PathBuf;

#[test]
fn engine_config_owns_site_origin_validation() {
    let root = std::env::temp_dir().join("hentaipaw-engine-config-test");
    for invalid in [
        "ftp://hentaipaw.com/",
        "file:///C:/temp/",
        "https://hentaipaw.com/articles",
        "https://hentaipaw.com/?query=1",
        "https://hentaipaw.com/#fragment",
    ] {
        let url = Url::parse(invalid).expect("valid test URL");
        assert!(
            EngineConfig::new(url, &root).is_err(),
            "{invalid} must be rejected by EngineConfig::new"
        );
    }

    let valid = Url::parse("https://hentaipaw.com/").expect("valid origin");
    let config = EngineConfig::new(valid.clone(), &root).expect("valid origin accepted");
    assert_eq!(config.site_base_url(), &valid);
    assert_eq!(config.download_root(), root.as_path());
    for relative in [
        PathBuf::from("relative-download-root"),
        PathBuf::from(r"nested\downloads"),
        PathBuf::from(r"C:drive-relative-root"),
    ] {
        let error = EngineConfig::new(valid.clone(), &relative)
            .expect_err("a relative download root must be rejected by EngineConfig::new");
        assert!(
            error.0.to_lowercase().contains("absolute"),
            "the ConfigError should say the root must be absolute: {}",
            error.0
        );
    }
    assert!(EngineConfig::new(valid, "").is_err(), "empty root rejected");
}
