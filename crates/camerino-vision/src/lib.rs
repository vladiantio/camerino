use std::ffi::{c_char, c_int, CStr};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::Command;

pub const INPUT_WIDTH: u32 = 256;
pub const INPUT_HEIGHT: u32 = 144;
pub const MASK_WIDTH: u32 = 256;
pub const MASK_HEIGHT: u32 = 144;
pub const RGB_BYTES: usize = (INPUT_WIDTH * INPUT_HEIGHT * 3) as usize;

pub const MODNET_INPUT_WIDTH: u32 = 288;
pub const MODNET_INPUT_HEIGHT: u32 = 160;
pub const MODNET_MASK_WIDTH: u32 = MODNET_INPUT_WIDTH;
pub const MODNET_MASK_HEIGHT: u32 = MODNET_INPUT_HEIGHT;
pub const MODNET_RGB_BYTES: usize = (MODNET_INPUT_WIDTH * MODNET_INPUT_HEIGHT * 3) as usize;

/// MediaPipe Selfie Segmentation landscape ONNX, Apache-2.0. See assets/NOTICE.
const MEDIAPIPE_MODEL: &[u8] = include_bytes!("../assets/selfie_segmentation_landscape.onnx");
pub const MODNET_MODEL_FILE: &str = "modnet.onnx";
pub const MODNET_MODEL_URL: &str =
    "https://huggingface.co/Xenova/modnet/resolve/fa2fa546052fba4c08921230a26cc69a333fca12/onnx/model.onnx";
pub const MODNET_MODEL_SHA256: &str =
    "07c308cf0fc7e6e8b2065a12ed7fc07e1de8febb7dc7839d7b7f15dd66584df9";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum Model {
    #[default]
    MediaPipe,
    ModNet,
}

impl Model {
    pub const fn input_width(self) -> u32 {
        match self {
            Self::MediaPipe => INPUT_WIDTH,
            Self::ModNet => MODNET_INPUT_WIDTH,
        }
    }

    pub const fn input_height(self) -> u32 {
        match self {
            Self::MediaPipe => INPUT_HEIGHT,
            Self::ModNet => MODNET_INPUT_HEIGHT,
        }
    }

    pub const fn mask_width(self) -> u32 {
        match self {
            Self::MediaPipe => MASK_WIDTH,
            Self::ModNet => MODNET_MASK_WIDTH,
        }
    }

    pub const fn mask_height(self) -> u32 {
        match self {
            Self::MediaPipe => MASK_HEIGHT,
            Self::ModNet => MODNET_MASK_HEIGHT,
        }
    }

    pub const fn rgb_bytes(self) -> usize {
        match self {
            Self::MediaPipe => RGB_BYTES,
            Self::ModNet => MODNET_RGB_BYTES,
        }
    }

    pub const fn is_external(self) -> bool {
        matches!(self, Self::ModNet)
    }
}

pub fn models_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("CAMERINO_MODELS_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir);
        }
    }
    if let Ok(xdg) = std::env::var("XDG_DATA_HOME") {
        if !xdg.is_empty() {
            return PathBuf::from(xdg).join("camerino").join("models");
        }
    }
    let home = std::env::var("HOME").unwrap_or_else(|_| "/tmp".to_string());
    PathBuf::from(home)
        .join(".local")
        .join("share")
        .join("camerino")
        .join("models")
}

pub fn modnet_model_path() -> PathBuf {
    models_dir().join(MODNET_MODEL_FILE)
}

pub fn modnet_model_present() -> bool {
    modnet_model_path().is_file()
}

fn sha256_file(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let mut file = std::fs::File::open(path)
        .map_err(|e| format!("failed to read model '{}': {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    loop {
        let read = file
            .read(&mut buffer)
            .map_err(|e| format!("failed to read model '{}': {e}", path.display()))?;
        if read == 0 {
            break;
        }
        hasher.update(&buffer[..read]);
    }
    let digest = hasher.finalize();
    let mut hex = String::with_capacity(digest.len() * 2);
    for byte in digest.iter() {
        use std::fmt::Write as _;
        let _ = write!(&mut hex, "{byte:02x}");
    }
    Ok(hex)
}

fn verify_sha256_file(path: &Path, expected: &str) -> Result<(), String> {
    let actual = sha256_file(path)?;
    if actual.eq_ignore_ascii_case(expected) {
        Ok(())
    } else {
        Err(format!(
            "SHA-256 mismatch for '{}': expected {expected}, got {actual}",
            path.display()
        ))
    }
}

fn download_file(url: &str, expected_sha256: &str, path: &Path, force: bool) -> Result<(), String> {
    if !force && path.is_file() && verify_sha256_file(path, expected_sha256).is_ok() {
        return Ok(());
    }
    let dir = path
        .parent()
        .ok_or_else(|| format!("invalid model path '{}'", path.display()))?;
    std::fs::create_dir_all(dir)
        .map_err(|e| format!("failed to create model directory '{}': {e}", dir.display()))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("model");
    let nonce = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let tmp = dir.join(format!(".{file_name}.part-{}-{nonce}", std::process::id()));
    let output = match Command::new("curl")
        .args([
            "--fail",
            "--silent",
            "--show-error",
            "--location",
            "--retry",
            "2",
            "--connect-timeout",
            "15",
            "--output",
        ])
        .arg(&tmp)
        .arg(url)
        .output()
    {
        Ok(output) => output,
        Err(e) => {
            let _ = std::fs::remove_file(&tmp);
            return Err(format!("failed to run curl: {e}"));
        }
    };
    if !output.status.success() {
        let _ = std::fs::remove_file(&tmp);
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("curl exited with {}", output.status)
        } else {
            stderr
        });
    }
    if let Err(e) = verify_sha256_file(&tmp, expected_sha256) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if let Err(e) = std::fs::rename(&tmp, path) {
        let _ = std::fs::remove_file(&tmp);
        return Err(format!(
            "failed to install model at '{}': {e}",
            path.display()
        ));
    }
    Ok(())
}

/// Downloads the optional MODNet model into the models directory, verifying its
/// pinned SHA-256 and installing it atomically. Existing valid files are kept
/// unless `force` is set.
pub fn download_modnet(force: bool) -> Result<PathBuf, String> {
    let path = modnet_model_path();
    download_file(MODNET_MODEL_URL, MODNET_MODEL_SHA256, &path, force)?;
    Ok(path)
}

#[repr(C)]
struct CamerinoVisionSession {
    _private: [u8; 0],
}

extern "C" {
    fn camerino_vision_last_error() -> *const c_char;
    fn camerino_vision_session_create(
        model_data: *const u8,
        model_len: usize,
        input_width: c_int,
        input_height: c_int,
    ) -> *mut CamerinoVisionSession;
    fn camerino_vision_session_run(
        session: *mut CamerinoVisionSession,
        input: *const f32,
        input_len: usize,
        output: *mut f32,
        output_len: usize,
        errbuf: *mut c_char,
        errlen: usize,
    ) -> c_int;
    fn camerino_vision_session_destroy(session: *mut CamerinoVisionSession);
}

pub struct Mask {
    pub width: u32,
    pub height: u32,
    /// Row-major R8 mask, top row first, 0 = background, 255 = foreground.
    pub data: Vec<u8>,
}

pub struct Session {
    ptr: *mut CamerinoVisionSession,
    model: Model,
    input: Vec<f32>,
    output: Vec<f32>,
}

// The session is only accessed by one worker thread at a time (behind a Mutex
// in the engine); raw ORT handles are not tied to a thread.
unsafe impl Send for Session {}

impl Session {
    pub fn new(model: Model) -> Result<Self, String> {
        let modnet_bytes;
        let model_data: &[u8] = match model {
            Model::MediaPipe => MEDIAPIPE_MODEL,
            Model::ModNet => {
                let path = modnet_model_path();
                modnet_bytes = std::fs::read(&path).map_err(|e| {
                    if e.kind() == std::io::ErrorKind::NotFound {
                        format!(
                            "MODNet model not found at '{}' (download it with `camerino models download modnet` or enable automatic download)",
                            path.display()
                        )
                    } else {
                        format!("failed to read MODNet model '{}': {e}", path.display())
                    }
                })?;
                &modnet_bytes
            }
        };
        let ptr = unsafe {
            camerino_vision_session_create(
                model_data.as_ptr(),
                model_data.len(),
                model.input_width() as c_int,
                model.input_height() as c_int,
            )
        };
        if ptr.is_null() {
            return Err(last_error());
        }
        let pixels = (model.input_width() * model.input_height()) as usize;
        Ok(Self {
            ptr,
            model,
            input: vec![0.0; 3 * pixels],
            output: vec![0.0; pixels],
        })
    }

    pub fn model(&self) -> Model {
        self.model
    }

    /// Runs segmentation on a tightly packed RGB8 image of the model's input size.
    pub fn segment_rgb(&mut self, rgb: &[u8]) -> Result<Mask, String> {
        let rgb_bytes = self.model.rgb_bytes();
        if rgb.len() != rgb_bytes {
            return Err(format!(
                "invalid RGB frame size: expected {rgb_bytes}, got {}",
                rgb.len()
            ));
        }
        let pixels = (self.model.input_width() * self.model.input_height()) as usize;
        for i in 0..pixels {
            let p = i * 3;
            if self.model == Model::ModNet {
                self.input[i] = rgb[p] as f32 / 127.5 - 1.0;
                self.input[pixels + i] = rgb[p + 1] as f32 / 127.5 - 1.0;
                self.input[2 * pixels + i] = rgb[p + 2] as f32 / 127.5 - 1.0;
            } else {
                self.input[i] = rgb[p] as f32 * (1.0 / 255.0);
                self.input[pixels + i] = rgb[p + 1] as f32 * (1.0 / 255.0);
                self.input[2 * pixels + i] = rgb[p + 2] as f32 * (1.0 / 255.0);
            }
        }
        let mut errbuf = [0 as c_char; 768];
        let rc = unsafe {
            camerino_vision_session_run(
                self.ptr,
                self.input.as_ptr(),
                self.input.len(),
                self.output.as_mut_ptr(),
                self.output.len(),
                errbuf.as_mut_ptr(),
                errbuf.len(),
            )
        };
        if rc != 0 {
            let msg = unsafe { CStr::from_ptr(errbuf.as_ptr()) }
                .to_string_lossy()
                .into_owned();
            return Err(if msg.is_empty() { last_error() } else { msg });
        }
        let mut data = Vec::with_capacity(pixels);
        for &value in &self.output {
            let v = if value.is_finite() {
                value.clamp(0.0, 1.0)
            } else {
                0.0
            };
            data.push((v * 255.0).round() as u8);
        }
        Ok(Mask {
            width: self.model.mask_width(),
            height: self.model.mask_height(),
            data,
        })
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        if !self.ptr.is_null() {
            unsafe { camerino_vision_session_destroy(self.ptr) };
            self.ptr = std::ptr::null_mut();
        }
    }
}

fn last_error() -> String {
    let msg = unsafe { CStr::from_ptr(camerino_vision_last_error()) }
        .to_string_lossy()
        .into_owned();
    if msg.is_empty() {
        "background removal inference failed".to_string()
    } else {
        msg
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_model_runs_and_missing_library_reports_error() {
        let mut session = Session::new(Model::MediaPipe).expect("system ONNX Runtime should load");
        assert_eq!(session.model(), Model::MediaPipe);
        let rgb = vec![96u8; RGB_BYTES];
        let mask = session.segment_rgb(&rgb).expect("inference should run");
        assert_eq!(mask.width, MASK_WIDTH);
        assert_eq!(mask.height, MASK_HEIGHT);
        assert_eq!(mask.data.len(), (MASK_WIDTH * MASK_HEIGHT) as usize);
        let second = session
            .segment_rgb(&rgb)
            .expect("inference should be repeatable");
        assert_eq!(mask.data, second.data);
        drop(session);

        std::env::set_var("CAMERINO_ORT_LIB", "/nonexistent/libonnxruntime-missing.so");
        let err = Session::new(Model::MediaPipe)
            .err()
            .expect("missing library should fail");
        std::env::remove_var("CAMERINO_ORT_LIB");
        assert!(
            err.contains("failed to load ONNX Runtime"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn model_dimensions_and_modnet_file_hash_verification() {
        assert_eq!(
            (
                Model::MediaPipe.input_width(),
                Model::MediaPipe.input_height()
            ),
            (256, 144)
        );
        assert_eq!(
            (
                Model::MediaPipe.mask_width(),
                Model::MediaPipe.mask_height()
            ),
            (256, 144)
        );
        assert_eq!(Model::MediaPipe.rgb_bytes(), RGB_BYTES);
        assert!(!Model::MediaPipe.is_external());
        assert_eq!(
            (Model::ModNet.input_width(), Model::ModNet.input_height()),
            (288, 160)
        );
        assert_eq!(
            (Model::ModNet.mask_width(), Model::ModNet.mask_height()),
            (288, 160)
        );
        assert_eq!(Model::ModNet.rgb_bytes(), MODNET_RGB_BYTES);
        assert!(Model::ModNet.is_external());

        let dir = std::env::temp_dir().join(format!(
            "camerino-vision-hash-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("sample.bin");
        std::fs::write(&file, b"abc").unwrap();
        let digest = sha256_file(&file).unwrap();
        assert_eq!(
            digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert!(verify_sha256_file(&file, &digest.to_uppercase()).is_ok());
        assert!(verify_sha256_file(&file, "00").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn download_file_is_atomic_idempotent_and_rejects_bad_hash() {
        let dir = std::env::temp_dir().join(format!(
            "camerino-vision-download-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let source_dir = dir.join("source");
        let dest_dir = dir.join("dest");
        std::fs::create_dir_all(&source_dir).unwrap();
        let source = source_dir.join("model.bin");
        std::fs::write(&source, b"abc").unwrap();
        let sha = "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad";
        let url = format!("file://{}", source.display());
        let dest = dest_dir.join("installed.bin");

        download_file(&url, sha, &dest, false).unwrap();
        assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
        let entries: Vec<_> = std::fs::read_dir(&dest_dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .collect();
        assert_eq!(entries, vec![std::ffi::OsString::from("installed.bin")]);

        std::fs::remove_file(&source).unwrap();
        download_file(&url, sha, &dest, false).expect("existing valid file is reused");
        assert_eq!(std::fs::read(&dest).unwrap(), b"abc");
        assert!(download_file(&url, sha, &dest, true).is_err());

        let bad_source = source_dir.join("bad.bin");
        std::fs::write(&bad_source, b"xyz").unwrap();
        let bad_url = format!("file://{}", bad_source.display());
        let bad_dest = dest_dir.join("bad-installed.bin");
        let err = download_file(&bad_url, sha, &bad_dest, false).unwrap_err();
        assert!(err.contains("SHA-256 mismatch"), "unexpected error: {err}");
        assert!(!bad_dest.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn modnet_model_runs_when_installed_and_missing_file_explains_download() {
        let path = modnet_model_path();
        if !path.is_file() {
            let err = Session::new(Model::ModNet)
                .err()
                .expect("missing MODNet model should fail");
            assert!(
                err.contains("MODNet model not found") && err.contains(&path.display().to_string()),
                "unexpected error: {err}"
            );
            return;
        }
        let mut session = Session::new(Model::ModNet).expect("MODNet model should load");
        assert_eq!(session.model(), Model::ModNet);
        let rgb = vec![96u8; MODNET_RGB_BYTES];
        let mask = session
            .segment_rgb(&rgb)
            .expect("MODNet inference should run");
        assert_eq!(mask.width, MODNET_INPUT_WIDTH);
        assert_eq!(mask.height, MODNET_INPUT_HEIGHT);
        assert_eq!(
            mask.data.len(),
            (MODNET_MASK_WIDTH * MODNET_MASK_HEIGHT) as usize
        );
    }
}
