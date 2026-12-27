use std::path::PathBuf;
use std::process::Command;

#[test]
fn workspace_boundaries_hold() {
    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let workspace_root = manifest_dir
        .parent()
        .and_then(|p| p.parent())
        .expect("camerino-app lives under crates/");
    let script = workspace_root.join("scripts/check-boundaries.py");
    assert!(
        script.is_file(),
        "missing boundary script at {}",
        script.display()
    );

    let output = Command::new("python3")
        .arg(&script)
        .current_dir(workspace_root)
        .output()
        .expect("failed to run python3 for boundary check");

    assert!(
        output.status.success(),
        "boundary check failed:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("boundaries OK"),
        "unexpected boundary check output: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}
