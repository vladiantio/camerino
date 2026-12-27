use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixListener;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::thread::JoinHandle;

struct TestEnv {
    root: PathBuf,
    config_dir: PathBuf,
    runtime_dir: PathBuf,
}

impl TestEnv {
    fn new(tag: &str) -> Self {
        let unique = format!(
            "camerino-cli-test-{}-{}-{}",
            std::process::id(),
            tag,
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let root = std::env::temp_dir().join(unique);
        let config_dir = root.join("config");
        let runtime_dir = root.join("runtime");
        fs::create_dir_all(&config_dir).unwrap();
        fs::create_dir_all(&runtime_dir).unwrap();
        Self {
            root,
            config_dir,
            runtime_dir,
        }
    }

    fn write_profile(&self, name: &str) {
        let profiles = self.config_dir.join("profiles");
        fs::create_dir_all(&profiles).unwrap();
        fs::write(profiles.join(format!("{name}.toml")), "").unwrap();
    }

    fn write_global(&self, active_profile: &str) {
        fs::write(
            self.config_dir.join("config.toml"),
            format!("active_profile = \"{active_profile}\"\n"),
        )
        .unwrap();
    }

    fn run(&self, args: &[&str]) -> Output {
        Command::new(env!("CARGO_BIN_EXE_camerino"))
            .args(args)
            .env("CAMERINO_CONFIG_DIR", &self.config_dir)
            .env("XDG_RUNTIME_DIR", &self.runtime_dir)
            .env("XDG_CONFIG_HOME", self.root.join("xdg-config"))
            .output()
            .expect("failed to run camerino binary")
    }
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn stdout(output: &Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

fn spawn_fake_server(
    env: &TestEnv,
    respond: impl FnOnce(&str) -> String + Send + 'static,
) -> JoinHandle<String> {
    let listener = UnixListener::bind(env.runtime_dir.join("camerino.sock")).unwrap();
    std::thread::spawn(move || loop {
        let (mut stream, _) = listener.accept().unwrap();
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).is_err() || line.trim().is_empty() {
            // Readiness probes connect and disconnect without sending a request.
            continue;
        }
        let request = line.trim().to_string();
        let response = respond(&request);
        stream.write_all(response.as_bytes()).unwrap();
        stream.write_all(b"\n").unwrap();
        stream.flush().unwrap();
        return request;
    })
}

#[test]
fn help_flags_print_usage_and_succeed() {
    for args in [&["--help"][..], &["help"][..], &["-h"][..]] {
        let env = TestEnv::new("help");
        let output = env.run(args);
        assert!(
            output.status.success(),
            "args {args:?}: {}",
            stderr(&output)
        );
        let out = stdout(&output);
        assert!(out.contains("Usage:"), "args {args:?}: {out}");
        assert!(out.contains("camerino profile list|switch <name>"), "{out}");
    }
}

#[test]
fn unknown_command_and_arguments_fail_with_usage_error() {
    let env = TestEnv::new("invalid");
    let output = env.run(&["bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Unknown command 'bogus'"));

    let output = env.run(&["record", "bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Unknown record action 'bogus'"));

    let output = env.run(&["stream", "bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Unknown stream action 'bogus'"));

    let output = env.run(&["profile", "bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Unknown profile subcommand 'bogus'"));

    let output = env.run(&["scene"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Usage: camerino scene"));
}

#[test]
fn profile_list_marks_active_profile() {
    let env = TestEnv::new("profile-list");
    env.write_profile("alpha");
    env.write_profile("beta");
    env.write_global("beta");

    let output = env.run(&["profile", "list"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "  alpha\n* beta\n");
}

#[test]
fn profile_switch_updates_global_config_and_reports_missing_profile() {
    let env = TestEnv::new("profile-switch");
    env.write_profile("alpha");
    env.write_profile("beta");
    env.write_global("beta");

    let output = env.run(&["profile", "switch", "alpha"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "Switched to profile 'alpha'\n");
    let saved = fs::read_to_string(env.config_dir.join("config.toml")).unwrap();
    assert!(saved.contains("active_profile = \"alpha\""), "{saved}");

    let output = env.run(&["profile", "switch", "missing"]);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("Profile 'missing' does not exist"));
}

#[test]
fn status_and_quit_report_no_running_instance() {
    let env = TestEnv::new("no-instance");
    let output = env.run(&["status", "--json"]);
    assert!(output.status.success(), "{}", stderr(&output));
    let json: serde_json::Value = serde_json::from_str(&stdout(&output)).unwrap();
    assert_eq!(json["instance"], "none");
    assert_eq!(json["recording"], false);
    assert_eq!(json["streaming"], false);

    let output = env.run(&["quit"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Camerino is not running"));

    let output = env.run(&["quit", "--force"]);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Camerino is not running"));

    let output = env.run(&["quit", "--bogus"]);
    assert_eq!(output.status.code(), Some(2));
    assert!(stderr(&output).contains("Usage: camerino quit [--force]"));
}

#[test]
fn quit_with_unavailable_window_requests_confirmation_and_cancels_when_not_interactive() {
    let env = TestEnv::new("quit-fallback");
    let handle = spawn_fake_server(&env, |_| {
        r#"{"ok":false,"message":"Camerino window is not available","data":{"recording":true,"streaming":false}}"#
            .to_string()
    });
    let output = env.run(&["quit"]);
    let request = handle.join().unwrap();
    assert_eq!(request, r#"{"cmd":"quit","confirmed":false}"#);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("Quit cancelled"));
    assert!(!stdout(&output).contains("Quit anyway"));
}

#[test]
fn quit_reports_cancelled_confirmation_dialog() {
    let env = TestEnv::new("quit-cancelled");
    let handle = spawn_fake_server(&env, |_| {
        r#"{"ok":false,"message":"Quit cancelled"}"#.to_string()
    });
    let output = env.run(&["quit"]);
    let request = handle.join().unwrap();
    assert_eq!(request, r#"{"cmd":"quit","confirmed":false}"#);
    assert_eq!(output.status.code(), Some(1));
    assert!(stderr(&output).contains("Quit cancelled"));
}

#[test]
fn quit_force_bypasses_confirmation() {
    let env = TestEnv::new("quit-force");
    let handle = spawn_fake_server(&env, |_| {
        r#"{"ok":true,"message":"Camerino stopped"}"#.to_string()
    });
    let output = env.run(&["quit", "--force"]);
    let request = handle.join().unwrap();
    assert_eq!(request, r#"{"cmd":"quit","confirmed":true}"#);
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Camerino stopped"));
}
