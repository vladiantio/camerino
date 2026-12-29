//! Local logging installation and formatting for Camerino.
//!
//! Other crates emit through the `log` facade. Only the composition root
//! (`camerino-app`) installs the logger implemented here, which writes to a
//! size-rotated file under the XDG state directory and mirrors to stderr.

use log::{Level, LevelFilter, Log, Metadata, Record};
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{IsTerminal, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

/// Maximum size of a log file before rotation (5 MiB).
pub const MAX_BYTES: u64 = 5 * 1024 * 1024;
/// Number of rotated backups kept next to the active log file.
pub const BACKUPS: u32 = 3;
/// Text used by the redaction helpers.
pub const REDACTED: &str = "<redacted>";

/// Level filter with optional per-target directives (`RUST_LOG`-like syntax).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Filter {
    default: LevelFilter,
    directives: Vec<(String, LevelFilter)>,
}

impl Default for Filter {
    fn default() -> Self {
        Self {
            default: LevelFilter::Info,
            directives: Vec::new(),
        }
    }
}

impl Filter {
    /// Parses `debug`, `camerino_engine=debug,camerino_output=warn`, etc.
    pub fn parse(spec: &str) -> Result<Self, String> {
        let mut filter = Filter::default();
        for raw in spec.split(',') {
            let directive = raw.trim();
            if directive.is_empty() {
                continue;
            }
            if let Some((target, level)) = directive.split_once('=') {
                let target = target.trim();
                if target.is_empty() {
                    return Err(format!("missing target in directive '{directive}'"));
                }
                let level = parse_level(level.trim()).ok_or_else(|| {
                    format!(
                        "invalid level '{}' in directive '{directive}'",
                        level.trim()
                    )
                })?;
                filter.directives.push((target.to_string(), level));
            } else if let Some(level) = parse_level(directive) {
                filter.default = level;
            } else {
                // RUST_LOG-style bare module name enables that module at trace.
                filter
                    .directives
                    .push((directive.to_string(), LevelFilter::Trace));
            }
        }
        Ok(filter)
    }

    /// Reads `CAMERINO_LOG`, falling back to `CAMERINO_DEBUG=1` (debug) and
    /// finally to `info`.
    pub fn from_env() -> Result<Self, String> {
        filter_from_values(
            std::env::var("CAMERINO_LOG").ok().as_deref(),
            std::env::var("CAMERINO_DEBUG").ok().as_deref(),
        )
    }

    fn max_level(&self) -> LevelFilter {
        self.directives
            .iter()
            .map(|(_, level)| *level)
            .fold(self.default, |a, b| if a >= b { a } else { b })
    }

    fn level_for(&self, target: &str) -> LevelFilter {
        let mut best: Option<(usize, LevelFilter)> = None;
        for (name, level) in &self.directives {
            let matches = target == name
                || target
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.starts_with("::"));
            if !matches {
                continue;
            }
            let len = name.len();
            if best.is_none_or(|(best_len, _)| len > best_len) {
                best = Some((len, *level));
            }
        }
        best.map(|(_, level)| level).unwrap_or(self.default)
    }

    fn enabled(&self, level: Level, target: &str) -> bool {
        level_to_filter(level) <= self.level_for(target)
    }
}

fn filter_from_values(
    camerino_log: Option<&str>,
    camerino_debug: Option<&str>,
) -> Result<Filter, String> {
    if let Some(spec) = camerino_log.map(str::trim).filter(|spec| !spec.is_empty()) {
        return Filter::parse(spec);
    }
    if camerino_debug.map(str::trim) == Some("1") {
        return Filter::parse("debug");
    }
    Ok(Filter::default())
}

fn parse_level(value: &str) -> Option<LevelFilter> {
    match value.to_ascii_lowercase().as_str() {
        "off" => Some(LevelFilter::Off),
        "error" => Some(LevelFilter::Error),
        "warn" | "warning" => Some(LevelFilter::Warn),
        "info" => Some(LevelFilter::Info),
        "debug" => Some(LevelFilter::Debug),
        "trace" => Some(LevelFilter::Trace),
        _ => None,
    }
}

fn level_to_filter(level: Level) -> LevelFilter {
    match level {
        Level::Error => LevelFilter::Error,
        Level::Warn => LevelFilter::Warn,
        Level::Info => LevelFilter::Info,
        Level::Debug => LevelFilter::Debug,
        Level::Trace => LevelFilter::Trace,
    }
}

/// Default log file path under `$XDG_STATE_HOME` (or `~/.local/state`).
pub fn log_file_path() -> PathBuf {
    if let Ok(state) = std::env::var("XDG_STATE_HOME") {
        if !state.is_empty() {
            return PathBuf::from(state).join("camerino").join("camerino.log");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("state")
        .join("camerino")
        .join("camerino.log")
}

/// Installs the process-wide logger. Never aborts the application: if the log
/// file cannot be opened, logging continues on stderr only.
pub fn init() {
    let filter = match Filter::from_env() {
        Ok(filter) => filter,
        Err(e) => {
            eprintln!("camerino: invalid CAMERINO_LOG filter ({e}); using info");
            Filter::default()
        }
    };
    let max_level = filter.max_level();
    let path = log_file_path();
    let logger = match Logger::open(&path, filter.clone()) {
        Ok(logger) => logger,
        Err(e) => {
            eprintln!(
                "camerino: cannot open log file {} ({e}); logging to stderr only",
                path.display()
            );
            Logger::stderr_only(filter)
        }
    };
    if log::set_boxed_logger(Box::new(logger)).is_ok() {
        log::set_max_level(max_level);
    }
}

/// Masks a secret value in log output.
pub fn redact_secret(secret: &str) -> &'static str {
    if secret.is_empty() {
        ""
    } else {
        REDACTED
    }
}

/// Masks the stream-name segment of an RTMP(S) URL where the stream key is
/// appended as the last path segment.
pub fn redact_rtmp_url(url: &str) -> String {
    let Some(scheme_end) = url.find("://") else {
        return url.to_string();
    };
    let after_scheme = scheme_end + 3;
    let Some(rel_slash) = url[after_scheme..].find('/') else {
        return url.to_string();
    };
    let path_start = after_scheme + rel_slash + 1;
    if path_start >= url.len() {
        return url.to_string();
    }
    let path = &url[path_start..];
    if let Some(last_slash) = path.rfind('/') {
        format!("{}{}", &url[..path_start + last_slash + 1], REDACTED)
    } else {
        format!("{}{}", &url[..path_start], REDACTED)
    }
}

struct Sink {
    path: Option<PathBuf>,
    file: Option<File>,
    written: u64,
    max_bytes: u64,
    backups: u32,
    mirror_stderr: bool,
    stderr_color: bool,
}

impl Sink {
    fn write_file(&mut self, line: &str) {
        if self.file.is_none() {
            return;
        }
        let Some(path) = self.path.clone() else {
            return;
        };
        if self.written > 0
            && self.written + line.len() as u64 > self.max_bytes
            && !self.rotate(&path)
        {
            return;
        }
        let result = match self.file.as_mut() {
            Some(file) => file.write_all(line.as_bytes()),
            None => return,
        };
        match result {
            Ok(()) => self.written += line.len() as u64,
            Err(e) => self.disable_file(&format!("write failed: {e}")),
        }
    }

    fn rotate(&mut self, path: &Path) -> bool {
        self.file = None;
        if let Err(e) = rotate_files(path, self.backups) {
            eprintln!("camerino: log rotation failed ({}): {e}", path.display());
            self.path = None;
            return false;
        }
        match open_log_file(path, self.backups, self.max_bytes) {
            Ok(file) => {
                self.file = Some(file);
                self.written = 0;
                true
            }
            Err(e) => {
                eprintln!("camerino: file logging disabled ({}): {e}", path.display());
                self.path = None;
                false
            }
        }
    }

    fn disable_file(&mut self, reason: &str) {
        self.file = None;
        if let Some(path) = self.path.take() {
            eprintln!(
                "camerino: file logging disabled ({}): {reason}",
                path.display()
            );
        }
    }
}

struct Logger {
    filter: Filter,
    sink: Mutex<Sink>,
}

impl Logger {
    fn open(path: &Path, filter: Filter) -> Result<Self, String> {
        Self::open_with(path, filter, MAX_BYTES, BACKUPS)
    }

    fn open_with(
        path: &Path,
        filter: Filter,
        max_bytes: u64,
        backups: u32,
    ) -> Result<Self, String> {
        let file = open_log_file(path, backups, max_bytes)?;
        let written = file.metadata().map(|m| m.len()).unwrap_or(0);
        Ok(Self {
            filter,
            sink: Mutex::new(Sink {
                path: Some(path.to_path_buf()),
                file: Some(file),
                written,
                max_bytes,
                backups,
                mirror_stderr: true,
                stderr_color: std::io::stderr().is_terminal(),
            }),
        })
    }

    fn stderr_only(filter: Filter) -> Self {
        Self {
            filter,
            sink: Mutex::new(Sink {
                path: None,
                file: None,
                written: 0,
                max_bytes: MAX_BYTES,
                backups: BACKUPS,
                mirror_stderr: true,
                stderr_color: std::io::stderr().is_terminal(),
            }),
        }
    }

    fn emit(&self, level: Level, target: &str, message: &str) {
        let timestamp = format_timestamp(SystemTime::now());
        let message = sanitize_message(message);
        let line = format_line(&timestamp, level, target, &message);
        let mut sink = match self.sink.lock() {
            Ok(sink) => sink,
            Err(poisoned) => poisoned.into_inner(),
        };
        if sink.mirror_stderr {
            let mut stderr = std::io::stderr().lock();
            let rendered = if sink.stderr_color {
                format_line_colored(&timestamp, level, target, &message)
            } else {
                line.clone()
            };
            let _ = stderr.write_all(rendered.as_bytes());
        }
        sink.write_file(&line);
    }
}

impl Log for Logger {
    fn enabled(&self, metadata: &Metadata) -> bool {
        self.filter.enabled(metadata.level(), metadata.target())
    }

    fn log(&self, record: &Record) {
        if self.enabled(record.metadata()) {
            self.emit(record.level(), record.target(), &record.args().to_string());
        }
    }

    fn flush(&self) {}
}

fn open_log_file(path: &Path, backups: u32, max_bytes: u64) -> Result<File, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() && !parent.exists() {
            DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(parent)
                .map_err(|e| format!("cannot create {}: {e}", parent.display()))?;
        }
    }
    if let Ok(meta) = fs::metadata(path) {
        fs::set_permissions(path, Permissions::from_mode(0o600))
            .map_err(|e| format!("cannot set permissions on {}: {e}", path.display()))?;
        if meta.len() >= max_bytes {
            rotate_files(path, backups)?;
        }
    }
    let file = OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
        .map_err(|e| format!("cannot open {}: {e}", path.display()))?;
    fs::set_permissions(path, Permissions::from_mode(0o600))
        .map_err(|e| format!("cannot set permissions on {}: {e}", path.display()))?;
    Ok(file)
}

fn backup_path(path: &Path, index: u32) -> PathBuf {
    let mut name = path.as_os_str().to_os_string();
    name.push(format!(".{index}"));
    PathBuf::from(name)
}

fn rotate_files(path: &Path, backups: u32) -> Result<(), String> {
    if backups == 0 {
        match fs::remove_file(path) {
            Ok(()) => return Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(e) => return Err(format!("cannot remove {}: {e}", path.display())),
        }
    }
    let _ = fs::remove_file(backup_path(path, backups));
    for index in (1..backups).rev() {
        let from = backup_path(path, index);
        if from.exists() {
            let to = backup_path(path, index + 1);
            fs::rename(&from, &to).map_err(|e| format!("cannot rename {}: {e}", from.display()))?;
        }
    }
    if path.exists() {
        let first = backup_path(path, 1);
        fs::rename(path, &first).map_err(|e| format!("cannot rename {}: {e}", path.display()))?;
    }
    Ok(())
}

fn sanitize_message(message: &str) -> String {
    message.replace('\r', "\\r").replace('\n', "\\n")
}

fn format_line(timestamp: &str, level: Level, target: &str, message: &str) -> String {
    format!(
        "{} {:<5} {}: {}\n",
        timestamp,
        level.as_str(),
        target,
        message
    )
}

fn format_line_colored(timestamp: &str, level: Level, target: &str, message: &str) -> String {
    let color = match level {
        Level::Error => "31",
        Level::Warn => "33",
        Level::Info => "32",
        Level::Debug => "34",
        Level::Trace => "35",
    };
    format!(
        "{} \x1b[{}m{:<5}\x1b[0m {}: {}\n",
        timestamp,
        color,
        level.as_str(),
        target,
        message
    )
}

/// Formats a UTC timestamp as `YYYY-MM-DDTHH:MM:SS.mmmZ`.
fn format_timestamp(time: SystemTime) -> String {
    let duration = time.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = duration.as_secs();
    let millis = duration.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let rem = total_secs % 86_400;
    let hours = rem / 3_600;
    let minutes = (rem % 3_600) / 60;
    let seconds = rem % 60;
    let (year, month, day) = civil_from_days(days);
    format!("{year:04}-{month:02}-{day:02}T{hours:02}:{minutes:02}:{seconds:02}.{millis:03}Z")
}

/// Howard Hinnant's civil-from-days algorithm (days since 1970-01-01).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if month <= 2 { y + 1 } else { y };
    (year, month, day)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

    fn temp_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let dir = std::env::temp_dir().join(format!(
            "camerino-log-test-{tag}-{}-{nanos}-{counter}",
            std::process::id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn filter_parses_defaults_and_directives() {
        let default = Filter::parse("").unwrap();
        assert_eq!(default, Filter::default());
        assert!(default.enabled(Level::Info, "camerino_host::app"));
        assert!(!default.enabled(Level::Debug, "camerino_host::app"));

        let filter =
            Filter::parse("warn,camerino_engine=debug,camerino_engine::streaming=info").unwrap();
        assert!(filter.enabled(Level::Warn, "camerino_host::app"));
        assert!(!filter.enabled(Level::Info, "camerino_host::app"));
        assert!(filter.enabled(Level::Debug, "camerino_engine::render"));
        assert!(filter.enabled(Level::Info, "camerino_engine::streaming"));
        assert!(!filter.enabled(Level::Debug, "camerino_engine::streaming"));
        assert!(!filter.enabled(Level::Debug, "camerino_engine_extra::x"));
        assert_eq!(filter.max_level(), LevelFilter::Debug);
    }

    #[test]
    fn filter_rejects_invalid_directives() {
        assert!(Filter::parse("bogus=verbose").is_err());
        assert!(Filter::parse("=debug").is_err());
        let filter = Filter::parse("camerino_engine").unwrap();
        assert!(filter.enabled(Level::Trace, "camerino_engine::x"));
        assert!(filter.enabled(Level::Debug, "camerino_engine::x"));
    }

    #[test]
    fn filter_from_values_honors_camerino_log_and_debug_alias() {
        assert_eq!(filter_from_values(None, None).unwrap(), Filter::default());
        assert_eq!(
            filter_from_values(None, Some("1")).unwrap(),
            Filter::parse("debug").unwrap()
        );
        assert_eq!(
            filter_from_values(Some("warn"), Some("1")).unwrap(),
            Filter::parse("warn").unwrap()
        );
        assert_eq!(
            filter_from_values(Some("  "), Some("1")).unwrap(),
            Filter::parse("debug").unwrap()
        );
        assert_eq!(
            filter_from_values(Some(""), Some("0")).unwrap(),
            Filter::default()
        );
    }

    #[test]
    fn line_format_is_mono_line_with_padded_level() {
        let timestamp = "2026-12-29T12:34:56.789Z";
        assert_eq!(
            format_line(
                timestamp,
                Level::Info,
                "camerino_engine::streaming",
                "hello"
            ),
            "2026-12-29T12:34:56.789Z INFO  camerino_engine::streaming: hello\n"
        );
        assert_eq!(
            format_line(timestamp, Level::Error, "x", &sanitize_message("a\nb\rc")),
            "2026-12-29T12:34:56.789Z ERROR x: a\\nb\\rc\n"
        );
    }

    #[test]
    fn timestamp_formats_utc_with_millis() {
        assert_eq!(format_timestamp(UNIX_EPOCH), "1970-01-01T00:00:00.000Z");
        let time = UNIX_EPOCH + std::time::Duration::from_millis(1_798_547_696_789);
        assert_eq!(format_timestamp(time), "2026-12-29T12:34:56.789Z");
        let leap = UNIX_EPOCH + std::time::Duration::from_millis(951_827_696_005);
        assert_eq!(format_timestamp(leap), "2000-02-29T12:34:56.005Z");
    }

    #[test]
    fn rotation_keeps_three_backups_and_respects_size_limit() {
        let dir = temp_dir("rotation");
        let path = dir.join("camerino.log");
        let logger = Logger::open_with(&path, Filter::default(), 120, BACKUPS).unwrap();
        logger.sink.lock().unwrap().mirror_stderr = false;
        for index in 0..6 {
            logger.emit(
                Level::Info,
                "test",
                &format!("message-{index}-{}", "x".repeat(80)),
            );
        }
        let active = fs::read_to_string(&path).unwrap();
        assert!(active.contains("message-5"), "{active}");
        assert!(path.with_file_name("camerino.log.1").exists());
        assert!(path.with_file_name("camerino.log.2").exists());
        assert!(path.with_file_name("camerino.log.3").exists());
        assert!(!path.with_file_name("camerino.log.4").exists());
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn initialization_rotates_oversized_file_and_enforces_permissions() {
        let dir = temp_dir("perms");
        let parent = dir.join("state").join("camerino");
        let path = parent.join("camerino.log");
        fs::create_dir_all(&parent).unwrap();
        fs::write(&path, vec![b'x'; (MAX_BYTES + 1) as usize]).unwrap();
        fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();

        let _logger = Logger::open(&path, Filter::default()).unwrap();
        let backup = parent.join("camerino.log.1");
        assert_eq!(fs::metadata(&backup).unwrap().len(), MAX_BYTES + 1);
        assert_eq!(fs::metadata(&path).unwrap().len(), 0);
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        assert_eq!(
            fs::metadata(&backup).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn new_log_directory_uses_private_permissions() {
        let dir = temp_dir("mkdir");
        let parent = dir.join("nested").join("camerino");
        let path = parent.join("camerino.log");
        let _logger = Logger::open_with(&path, Filter::default(), 120, BACKUPS).unwrap();
        assert_eq!(
            fs::metadata(&parent).unwrap().permissions().mode() & 0o777,
            0o700
        );
        assert_eq!(
            fs::metadata(&path).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn redaction_hides_secrets_and_rtmp_stream_names() {
        assert_eq!(redact_secret(""), "");
        assert_eq!(redact_secret("super-secret"), "<redacted>");
        assert_eq!(
            redact_rtmp_url("rtmp://example.com/live/super-secret"),
            "rtmp://example.com/live/<redacted>"
        );
        assert_eq!(
            redact_rtmp_url("rtmps://example.com:443/app/key"),
            "rtmps://example.com:443/app/<redacted>"
        );
        assert_eq!(
            redact_rtmp_url("rtmp://example.com/live"),
            "rtmp://example.com/<redacted>"
        );
        assert_eq!(redact_rtmp_url("not-a-url"), "not-a-url");
    }
}
