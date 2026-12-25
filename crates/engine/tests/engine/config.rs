use hentaipaw_engine::{EngineConfig, Url};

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
    assert!(EngineConfig::new(valid, "").is_err(), "empty root rejected");
}
