use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

#[test]
fn init_writes_to_xdg_state_home_log_file() {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let base =
        std::env::temp_dir().join(format!("camerino-log-smoke-{}-{nanos}", std::process::id()));
    let state = base.join("state");
    std::env::set_var("XDG_STATE_HOME", &state);
    std::env::set_var("CAMERINO_LOG", "info");
    std::env::remove_var("CAMERINO_DEBUG");

    camerino_log::init();
    log::info!(target: "camerino_smoke", "smoke message {}", 42);
    log::debug!(target: "camerino_smoke", "hidden debug line");

    let path = state.join("camerino").join("camerino.log");
    let content = fs::read_to_string(&path).expect("log file exists");
    assert!(
        content.contains("INFO  camerino_smoke: smoke message 42"),
        "{content}"
    );
    assert!(!content.contains("hidden debug line"), "{content}");
    assert_eq!(
        fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        fs::metadata(path.parent().unwrap())
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o700
    );
    let _ = fs::remove_dir_all(PathBuf::from(&base));
}
