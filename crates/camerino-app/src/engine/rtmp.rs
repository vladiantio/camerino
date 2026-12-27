use crate::engine::aac::SAMPLE_RATE;
use gio::prelude::*;
use std::collections::HashMap;
use std::io;
use std::os::fd::AsRawFd;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

struct SendWrap<T>(T);
unsafe impl<T> Send for SendWrap<T> {}

const CONNECT_TIMEOUT_SECS: u32 = 10;
const OUT_CHUNK_SIZE: usize = 4096;
const MAX_RTMP_MESSAGE: usize = 16 * 1024 * 1024;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RtmpTarget {
    pub tls: bool,
    pub host: String,
    pub port: u16,
    pub app: String,
    pub stream_name: String,
    pub tc_url: String,
}

struct BaseUrl<'a> {
    tls: bool,
    scheme: &'a str,
    authority: &'a str,
    host: String,
    port: u16,
    path: &'a str,
}

fn parse_base_url(url: &str) -> Result<BaseUrl<'_>, String> {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return Err("Stream URL is not configured".to_string());
    }
    let (scheme, rest) = trimmed
        .split_once("://")
        .ok_or_else(|| "Stream URL must start with rtmp:// or rtmps://".to_string())?;
    let tls = match scheme.to_ascii_lowercase().as_str() {
        "rtmp" => false,
        "rtmps" => true,
        _ => return Err("Stream URL must start with rtmp:// or rtmps://".to_string()),
    };
    let (authority, path) = rest
        .find('/')
        .map(|index| (&rest[..index], &rest[index..]))
        .ok_or_else(|| "Stream URL must include an app path".to_string())?;
    if authority.is_empty() {
        return Err("Stream URL must include a host".to_string());
    }
    if authority.contains('@') {
        return Err("Credentials in Stream URL are not supported".to_string());
    }
    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let end = rest
            .find(']')
            .ok_or_else(|| "Stream URL has an invalid host".to_string())?;
        let host = &rest[..end];
        let after = &rest[end + 1..];
        let port = if after.is_empty() {
            None
        } else if let Some(port) = after.strip_prefix(':') {
            Some(parse_port(port)?)
        } else {
            return Err("Stream URL has an invalid host".to_string());
        };
        (host.to_string(), port)
    } else if let Some((host, port)) = authority.rsplit_once(':') {
        if host.contains(':') {
            return Err("Stream URL has an invalid host".to_string());
        }
        (host.to_string(), Some(parse_port(port)?))
    } else {
        (authority.to_string(), None)
    };
    if host.is_empty() {
        return Err("Stream URL must include a host".to_string());
    }
    let default_port = if tls { 443 } else { 1935 };
    let path_trimmed = path.trim_start_matches('/');
    if path_trimmed.is_empty() {
        return Err("Stream URL must include an app path".to_string());
    }
    Ok(BaseUrl {
        tls,
        scheme: if tls { "rtmps" } else { "rtmp" },
        authority,
        host,
        port: port.unwrap_or(default_port),
        path,
    })
}

fn parse_port(text: &str) -> Result<u16, String> {
    let port: u32 = text
        .parse()
        .map_err(|_| "Stream URL has an invalid port".to_string())?;
    if !(1..=65535).contains(&port) {
        return Err("Stream URL has an invalid port".to_string());
    }
    Ok(port as u16)
}

pub fn validate_url(url: &str) -> Result<(), String> {
    parse_base_url(url).map(|_| ())
}

pub fn parse_target(url: &str, stream_key: &str) -> Result<RtmpTarget, String> {
    let base = parse_base_url(url)?;
    let key = stream_key.trim();
    let path = if key.is_empty() {
        base.path.to_string()
    } else {
        format!("{}/{}", base.path.trim_end_matches('/'), key)
    };
    let trimmed = path.trim_start_matches('/');
    let (app, stream_name) = trimmed
        .rsplit_once('/')
        .ok_or_else(|| "Stream key is not configured".to_string())?;
    if app.is_empty() {
        return Err("Stream URL must include an app path".to_string());
    }
    if stream_name.is_empty() {
        return Err("Stream URL must include a stream key".to_string());
    }
    let tc_url = format!("{}://{}/{}", base.scheme, base.authority, app);
    Ok(RtmpTarget {
        tls: base.tls,
        host: base.host,
        port: base.port,
        app: app.to_string(),
        stream_name: stream_name.to_string(),
        tc_url,
    })
}

struct ReadySession {
    writer: Arc<Mutex<RtmpWriter>>,
    stream_id: u32,
}

struct RtmpState {
    session: Option<ReadySession>,
    error: Option<String>,
    stopped: bool,
}

pub struct RtmpShared {
    state: Mutex<RtmpState>,
    cv: Condvar,
    secret: Mutex<String>,
    cancellable: gio::Cancellable,
    fd: Mutex<Option<i32>>,
}

impl RtmpShared {
    pub fn new(secret: String) -> Self {
        Self {
            state: Mutex::new(RtmpState {
                session: None,
                error: None,
                stopped: false,
            }),
            cv: Condvar::new(),
            secret: Mutex::new(secret),
            cancellable: gio::Cancellable::new(),
            fd: Mutex::new(None),
        }
    }

    pub fn error(&self) -> Option<String> {
        self.state.lock().unwrap().error.clone()
    }

    fn is_stopped(&self) -> bool {
        self.state.lock().unwrap().stopped
    }

    fn is_ready(&self) -> bool {
        let state = self.state.lock().unwrap();
        state.session.is_some() && !state.stopped
    }

    fn set_fd(&self, fd: i32) {
        *self.fd.lock().unwrap() = Some(fd);
    }

    fn clear_fd(&self) {
        *self.fd.lock().unwrap() = None;
    }

    fn sanitize(&self, text: &str) -> String {
        let secret = self.secret.lock().unwrap();
        if secret.is_empty() {
            text.to_string()
        } else {
            text.replace(secret.as_str(), "***")
        }
    }

    fn fail(&self, reason: &str) {
        let reason = self.sanitize(reason);
        {
            let mut state = self.state.lock().unwrap();
            if state.stopped {
                return;
            }
            if state.error.is_none() {
                state.error = Some(reason);
            }
            state.stopped = true;
            self.cv.notify_all();
        }
        self.cancel_and_shutdown_socket();
    }

    pub fn shutdown(&self) {
        {
            let mut state = self.state.lock().unwrap();
            state.stopped = true;
            self.cv.notify_all();
        }
        self.cancel_and_shutdown_socket();
    }

    fn cancel_and_shutdown_socket(&self) {
        self.cancellable.cancel();
        let fd = *self.fd.lock().unwrap();
        if let Some(fd) = fd {
            unsafe {
                libc::shutdown(fd, libc::SHUT_RDWR);
            }
        }
    }

    fn set_session(&self, writer: Arc<Mutex<RtmpWriter>>, stream_id: u32) {
        let mut state = self.state.lock().unwrap();
        if state.stopped {
            return;
        }
        state.session = Some(ReadySession { writer, stream_id });
        self.cv.notify_all();
    }

    fn wait_ready(&self) -> Result<(Arc<Mutex<RtmpWriter>>, u32), String> {
        let mut state = self.state.lock().unwrap();
        loop {
            if let Some(error) = state.error.as_ref() {
                return Err(error.clone());
            }
            if state.stopped {
                return Err("RTMP session stopped".to_string());
            }
            if let Some(session) = state.session.as_ref() {
                return Ok((session.writer.clone(), session.stream_id));
            }
            state = self.cv.wait(state).unwrap();
        }
    }

    fn wait_stopped(&self) {
        let mut state = self.state.lock().unwrap();
        while !state.stopped {
            state = self.cv.wait(state).unwrap();
        }
    }
}

#[derive(Clone)]
pub struct RtmpSender {
    shared: Arc<RtmpShared>,
}

impl RtmpSender {
    fn send(&self, csid: u8, type_id: u8, timestamp: u32, payload: &[u8]) -> Result<(), String> {
        let (writer, stream_id) = self.shared.wait_ready()?;
        let result = {
            let mut writer = writer.lock().unwrap();
            writer.send_message(csid, timestamp, type_id, stream_id, payload)
        };
        if let Err(reason) = result {
            if !self.shared.is_stopped() {
                self.shared.fail(&reason);
            }
            return Err(reason);
        }
        Ok(())
    }

    pub fn send_video(&self, timestamp: u32, payload: &[u8]) -> Result<(), String> {
        self.send(5, 9, timestamp, payload)
    }

    pub fn send_audio(&self, timestamp: u32, payload: &[u8]) -> Result<(), String> {
        self.send(4, 8, timestamp, payload)
    }

    pub fn fail(&self, reason: &str) {
        self.shared.fail(reason);
    }

    pub fn is_stopped(&self) -> bool {
        self.shared.is_stopped()
    }

    pub fn is_ready(&self) -> bool {
        self.shared.is_ready()
    }
}

pub struct RtmpMediaSink {
    shared: Arc<RtmpShared>,
    handle: Option<JoinHandle<()>>,
}

impl RtmpMediaSink {
    pub fn error(&self) -> Option<String> {
        self.shared.error()
    }

    pub fn sender(&self) -> RtmpSender {
        RtmpSender {
            shared: self.shared.clone(),
        }
    }

    pub fn shutdown(&self) {
        self.shared.shutdown();
    }

    pub fn join(&mut self) {
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for RtmpMediaSink {
    fn drop(&mut self) {
        self.shared.shutdown();
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

pub struct StreamMetadata {
    pub width: u32,
    pub height: u32,
    pub fps: u32,
    pub video_bitrate_kbps: u32,
    pub audio_bitrate_kbps: u32,
    pub is_hevc: bool,
}

pub fn metadata_payload(metadata: &StreamMetadata) -> Result<Vec<u8>, String> {
    let props = vec![
        ("width".to_string(), Amf0::Number(metadata.width as f64)),
        ("height".to_string(), Amf0::Number(metadata.height as f64)),
        (
            "videodatarate".to_string(),
            Amf0::Number(metadata.video_bitrate_kbps as f64),
        ),
        ("framerate".to_string(), Amf0::Number(metadata.fps as f64)),
        (
            "videocodecid".to_string(),
            Amf0::Number(if metadata.is_hevc {
                f64::from(0x6876_6331u32) // "hvc1" (enhanced RTMP)
            } else {
                7.0
            }),
        ),
        (
            "audiodatarate".to_string(),
            Amf0::Number(metadata.audio_bitrate_kbps as f64),
        ),
        (
            "audiosamplerate".to_string(),
            Amf0::Number(SAMPLE_RATE as f64),
        ),
        ("audiosamplesize".to_string(), Amf0::Number(16.0)),
        ("stereo".to_string(), Amf0::Boolean(true)),
        ("audiocodecid".to_string(), Amf0::Number(10.0)),
    ];
    encode_amf0(&[Amf0::String("onMetaData".into()), Amf0::EcmaArray(props)])
}

pub fn spawn_media_sink(
    target: RtmpTarget,
    metadata: Vec<u8>,
    shared: Arc<RtmpShared>,
    tls_database: Option<gio::TlsDatabase>,
) -> io::Result<RtmpMediaSink> {
    let thread_shared = shared.clone();
    let tls_database = tls_database.map(SendWrap);
    let handle = thread::Builder::new()
        .name("camerino-rtmp".into())
        .spawn(move || {
            if let Err(reason) = session_main(
                target,
                metadata,
                &thread_shared,
                tls_database.as_ref().map(|database| &database.0),
            ) {
                thread_shared.fail(&reason);
            }
            if !thread_shared.is_stopped() {
                thread_shared.shutdown();
            }
        })?;
    Ok(RtmpMediaSink {
        shared,
        handle: Some(handle),
    })
}

struct Streams {
    input: gio::InputStream,
    output: gio::OutputStream,
    socket: gio::Socket,
}

struct FdGuard {
    shared: Arc<RtmpShared>,
    _io: Option<gio::IOStream>,
}

impl Drop for FdGuard {
    fn drop(&mut self) {
        self.shared.clear_fd();
    }
}

fn connect_stream(
    target: &RtmpTarget,
    shared: &Arc<RtmpShared>,
    tls_database: Option<&gio::TlsDatabase>,
) -> Result<(Streams, FdGuard), String> {
    let client = gio::SocketClient::new();
    client.set_timeout(CONNECT_TIMEOUT_SECS);
    client.set_tls(false);
    let started = std::time::Instant::now();
    let connection = client
        .connect_to_host(&target.host, target.port, Some(&shared.cancellable))
        .map_err(|e| {
            format!(
                "RTMP connection to {}:{} failed: {e}",
                target.host, target.port
            )
        })?;
    let socket = connection.socket();
    let fd = socket.as_raw_fd();
    let mut guard = FdGuard {
        shared: shared.clone(),
        _io: None,
    };
    shared.set_fd(fd);
    socket.set_timeout(CONNECT_TIMEOUT_SECS);
    let io: gio::IOStream = if target.tls {
        let identity = gio::NetworkAddress::new(&target.host, target.port);
        let tls = gio::TlsClientConnection::new(&connection, Some(&identity))
            .map_err(|e| format!("RTMPS initialization failed: {e}"))?;
        if let Some(database) = tls_database {
            tls.set_database(Some(database));
        }
        tls.handshake(Some(&shared.cancellable))
            .map_err(|e| format!("RTMPS handshake failed: {e}"))?;
        if started.elapsed() > std::time::Duration::from_secs(CONNECT_TIMEOUT_SECS as u64) {
            return Err("RTMPS handshake timed out".to_string());
        }
        tls.upcast::<gio::IOStream>()
    } else {
        connection.upcast::<gio::IOStream>()
    };
    guard._io = Some(io.clone());
    let streams = Streams {
        input: io.input_stream(),
        output: io.output_stream(),
        socket,
    };
    Ok((streams, guard))
}

fn read_exact_stream(
    input: &gio::InputStream,
    buf: &mut [u8],
    cancellable: &gio::Cancellable,
) -> Result<(), String> {
    let mut offset = 0;
    while offset < buf.len() {
        match input.read(&mut buf[offset..], Some(cancellable)) {
            Ok(0) => return Err("RTMP connection closed".to_string()),
            Ok(n) => offset += n,
            Err(error) if error.matches(gio::IOErrorEnum::Cancelled) => {
                return Err("RTMP cancelled".to_string())
            }
            Err(error) => return Err(format!("RTMP read failed: {error}")),
        }
    }
    Ok(())
}

fn write_all_stream(
    output: &gio::OutputStream,
    data: &[u8],
    cancellable: &gio::Cancellable,
) -> Result<(), String> {
    let mut offset = 0;
    while offset < data.len() {
        match output.write(&data[offset..], Some(cancellable)) {
            Ok(0) => return Err("RTMP connection closed".to_string()),
            Ok(n) => offset += n as usize,
            Err(error) if error.matches(gio::IOErrorEnum::Cancelled) => {
                return Err("RTMP cancelled".to_string())
            }
            Err(error) => return Err(format!("RTMP write failed: {error}")),
        }
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq)]
enum Amf0 {
    Number(f64),
    Boolean(bool),
    String(String),
    Null,
    Undefined,
    Object(Vec<(String, Amf0)>),
    EcmaArray(Vec<(String, Amf0)>),
    StrictArray(Vec<Amf0>),
    Date(f64),
    LongString(String),
}

fn encode_amf0_value(value: &Amf0, out: &mut Vec<u8>) -> Result<(), String> {
    match value {
        Amf0::Number(number) => {
            out.push(0x00);
            out.extend_from_slice(&number.to_be_bytes());
        }
        Amf0::Boolean(flag) => {
            out.push(0x01);
            out.push(u8::from(*flag));
        }
        Amf0::String(text) | Amf0::LongString(text) => {
            let bytes = text.as_bytes();
            if bytes.len() <= u16::MAX as usize && !matches!(value, Amf0::LongString(_)) {
                out.push(0x02);
                out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
            } else {
                out.push(0x0c);
                out.extend_from_slice(&(bytes.len() as u32).to_be_bytes());
            }
            out.extend_from_slice(bytes);
        }
        Amf0::Null => out.push(0x05),
        Amf0::Undefined => out.push(0x06),
        Amf0::Object(props) => {
            out.push(0x03);
            encode_amf0_props(props, out)?;
        }
        Amf0::EcmaArray(props) => {
            out.push(0x08);
            out.extend_from_slice(&(props.len() as u32).to_be_bytes());
            encode_amf0_props(props, out)?;
        }
        Amf0::StrictArray(values) => {
            out.push(0x0a);
            out.extend_from_slice(&(values.len() as u32).to_be_bytes());
            for value in values {
                encode_amf0_value(value, out)?;
            }
        }
        Amf0::Date(value) => {
            out.push(0x0b);
            out.extend_from_slice(&value.to_be_bytes());
            out.extend_from_slice(&0i16.to_be_bytes());
        }
    }
    Ok(())
}

fn encode_amf0_props(props: &[(String, Amf0)], out: &mut Vec<u8>) -> Result<(), String> {
    for (key, value) in props {
        let bytes = key.as_bytes();
        if bytes.len() > u16::MAX as usize {
            return Err("AMF0 property name too long".to_string());
        }
        out.extend_from_slice(&(bytes.len() as u16).to_be_bytes());
        out.extend_from_slice(bytes);
        encode_amf0_value(value, out)?;
    }
    out.extend_from_slice(&[0x00, 0x00, 0x09]);
    Ok(())
}

fn encode_amf0(values: &[Amf0]) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    for value in values {
        encode_amf0_value(value, &mut out)?;
    }
    Ok(out)
}

struct Cursor<'a> {
    data: &'a [u8],
    pos: usize,
}

impl<'a> Cursor<'a> {
    fn remaining(&self) -> usize {
        self.data.len().saturating_sub(self.pos)
    }

    fn take(&mut self, len: usize) -> Result<&'a [u8], String> {
        if self.remaining() < len {
            return Err("truncated AMF0 data".to_string());
        }
        let slice = &self.data[self.pos..self.pos + len];
        self.pos += len;
        Ok(slice)
    }

    fn u8(&mut self) -> Result<u8, String> {
        Ok(self.take(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, String> {
        let bytes = self.take(2)?;
        Ok(u16::from_be_bytes([bytes[0], bytes[1]]))
    }

    fn u32(&mut self) -> Result<u32, String> {
        let bytes = self.take(4)?;
        Ok(u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
    }

    fn f64(&mut self) -> Result<f64, String> {
        let bytes = self.take(8)?;
        Ok(f64::from_be_bytes([
            bytes[0], bytes[1], bytes[2], bytes[3], bytes[4], bytes[5], bytes[6], bytes[7],
        ]))
    }
}

fn decode_amf0_value(cursor: &mut Cursor<'_>) -> Result<Amf0, String> {
    let marker = cursor.u8()?;
    decode_amf0_marker(marker, cursor)
}

fn decode_amf0_marker(marker: u8, cursor: &mut Cursor<'_>) -> Result<Amf0, String> {
    match marker {
        0x00 => Ok(Amf0::Number(cursor.f64()?)),
        0x01 => Ok(Amf0::Boolean(cursor.u8()? != 0)),
        0x02 => {
            let len = cursor.u16()? as usize;
            let bytes = cursor.take(len)?;
            Ok(Amf0::String(String::from_utf8_lossy(bytes).into_owned()))
        }
        0x03 => Ok(Amf0::Object(decode_amf0_props(cursor)?)),
        0x05 => Ok(Amf0::Null),
        0x06 => Ok(Amf0::Undefined),
        0x08 => {
            let _count = cursor.u32()?;
            Ok(Amf0::EcmaArray(decode_amf0_props(cursor)?))
        }
        0x0a => {
            let count = cursor.u32()? as usize;
            let mut values = Vec::with_capacity(count.min(1024));
            for _ in 0..count {
                values.push(decode_amf0_value(cursor)?);
            }
            Ok(Amf0::StrictArray(values))
        }
        0x0b => {
            let value = cursor.f64()?;
            let _timezone = cursor.take(2)?;
            Ok(Amf0::Date(value))
        }
        0x0c => {
            let len = cursor.u32()? as usize;
            if len > cursor.remaining() {
                return Err("truncated AMF0 data".to_string());
            }
            let bytes = cursor.take(len)?;
            Ok(Amf0::LongString(
                String::from_utf8_lossy(bytes).into_owned(),
            ))
        }
        other => Err(format!("unsupported AMF0 marker 0x{other:02x}")),
    }
}

fn decode_amf0_props(cursor: &mut Cursor<'_>) -> Result<Vec<(String, Amf0)>, String> {
    let mut props = Vec::new();
    loop {
        let len = cursor.u16()? as usize;
        if len == 0 && cursor.remaining() >= 1 && cursor.data[cursor.pos] == 0x09 {
            cursor.pos += 1;
            return Ok(props);
        }
        let key_bytes = cursor.take(len)?;
        let key = String::from_utf8_lossy(key_bytes).into_owned();
        let value = decode_amf0_value(cursor)?;
        props.push((key, value));
        if props.len() > 1024 {
            return Err("AMF0 object too large".to_string());
        }
    }
}

fn decode_amf0_all(data: &[u8]) -> Result<Vec<Amf0>, String> {
    let mut cursor = Cursor { data, pos: 0 };
    let mut values = Vec::new();
    while cursor.remaining() > 0 {
        values.push(decode_amf0_value(&mut cursor)?);
        if values.len() > 64 {
            return Err("AMF0 command too large".to_string());
        }
    }
    Ok(values)
}

fn parse_command(payload: &[u8]) -> Result<(String, f64, Vec<Amf0>), String> {
    let values = decode_amf0_all(payload)?;
    let name = match values.first() {
        Some(Amf0::String(name)) => name.clone(),
        _ => return Err("RTMP command without a name".to_string()),
    };
    let txn = match values.get(1) {
        Some(Amf0::Number(txn)) => *txn,
        _ => 0.0,
    };
    Ok((name, txn, values.into_iter().skip(2).collect()))
}

fn command_info(values: &[Amf0]) -> (String, String, String) {
    let mut level = String::new();
    let mut code = String::new();
    let mut description = String::new();
    fn visit(value: &Amf0, level: &mut String, code: &mut String, description: &mut String) {
        match value {
            Amf0::Object(props) | Amf0::EcmaArray(props) => {
                for (key, value) in props {
                    if let Amf0::String(text) = value {
                        match key.as_str() {
                            "level" => *level = text.clone(),
                            "code" => *code = text.clone(),
                            "description" => *description = text.clone(),
                            _ => {}
                        }
                    } else {
                        visit(value, level, code, description);
                    }
                }
            }
            Amf0::StrictArray(values) => {
                for value in values {
                    visit(value, level, code, description);
                }
            }
            _ => {}
        }
    }
    for value in values {
        visit(value, &mut level, &mut code, &mut description);
    }
    (level, code, description)
}

fn describe_command_failure(prefix: &str, values: &[Amf0]) -> String {
    let (level, code, description) = command_info(values);
    let mut parts = Vec::new();
    if !code.is_empty() {
        parts.push(code);
    }
    if !description.is_empty() {
        parts.push(description);
    }
    if parts.is_empty() {
        if level.is_empty() {
            prefix.to_string()
        } else {
            format!("{prefix} ({level})")
        }
    } else {
        format!("{prefix}: {}", parts.join(" - "))
    }
}

fn is_publish_rejection(code: &str, level: &str) -> bool {
    if level.eq_ignore_ascii_case("error") {
        return true;
    }
    let lower = code.to_ascii_lowercase();
    lower.contains("badname")
        || lower.contains("denied")
        || lower.contains("rejected")
        || lower.contains("failed")
        || lower.contains("error")
}

#[derive(Default)]
struct ChunkState {
    timestamp: u32,
    timestamp_delta: u32,
    message_length: u32,
    message_type: u8,
    buffer: Vec<u8>,
    extended_timestamp: bool,
}

struct RtmpMessage {
    #[cfg(test)]
    timestamp: u32,
    type_id: u8,
    payload: Vec<u8>,
}

struct RtmpReader {
    input: SendWrap<gio::InputStream>,
    cancellable: gio::Cancellable,
    chunk_size: usize,
    window_ack_size: Option<u32>,
    total_received: u64,
    bytes_since_ack: u64,
    states: HashMap<u32, ChunkState>,
}

struct IncomingAction {
    ping_response: Option<[u8; 4]>,
    ack: Option<u32>,
}

impl RtmpReader {
    fn new(input: gio::InputStream, cancellable: gio::Cancellable) -> Self {
        Self {
            input: SendWrap(input),
            cancellable,
            chunk_size: 128,
            window_ack_size: None,
            total_received: 0,
            bytes_since_ack: 0,
            states: HashMap::new(),
        }
    }

    fn read_raw(&mut self, buf: &mut [u8]) -> Result<(), String> {
        let before = self.total_received;
        read_exact_stream(&self.input.0, buf, &self.cancellable)?;
        let read = buf.len() as u64;
        self.total_received = before + read;
        self.bytes_since_ack += read;
        Ok(())
    }

    fn read_byte(&mut self) -> Result<u8, String> {
        let mut byte = [0u8; 1];
        self.read_raw(&mut byte)?;
        Ok(byte[0])
    }

    fn read_u24(&mut self) -> Result<u32, String> {
        let mut bytes = [0u8; 3];
        self.read_raw(&mut bytes)?;
        Ok(((bytes[0] as u32) << 16) | ((bytes[1] as u32) << 8) | bytes[2] as u32)
    }

    fn read_u32_be(&mut self) -> Result<u32, String> {
        let mut bytes = [0u8; 4];
        self.read_raw(&mut bytes)?;
        Ok(u32::from_be_bytes(bytes))
    }

    fn read_u32_le(&mut self) -> Result<u32, String> {
        let mut bytes = [0u8; 4];
        self.read_raw(&mut bytes)?;
        Ok(u32::from_le_bytes(bytes))
    }

    fn read_message(&mut self) -> Result<RtmpMessage, String> {
        loop {
            let first = self.read_byte()?;
            let fmt = first >> 6;
            let mut csid = (first & 0x3f) as u32;
            if csid == 0 {
                csid = self.read_byte()? as u32 + 64;
            } else if csid == 1 {
                let low = self.read_byte()? as u32;
                let high = self.read_byte()? as u32;
                csid = low + high * 256 + 64;
            }
            let mut state = self.states.remove(&csid).unwrap_or_default();
            match fmt {
                0 => {
                    let raw_ts = self.read_u24()?;
                    let extended = raw_ts == 0xffffff;
                    let timestamp = if extended {
                        self.read_u32_be()?
                    } else {
                        raw_ts
                    };
                    let length = self.read_u24()?;
                    let message_type = self.read_byte()?;
                    let _stream_id = self.read_u32_le()?;
                    state = ChunkState {
                        timestamp,
                        timestamp_delta: 0,
                        message_length: length,
                        message_type,
                        buffer: Vec::new(),
                        extended_timestamp: extended,
                    };
                }
                1 => {
                    let raw_delta = self.read_u24()?;
                    let extended = raw_delta == 0xffffff;
                    let delta = if extended {
                        self.read_u32_be()?
                    } else {
                        raw_delta
                    };
                    let length = self.read_u24()?;
                    let message_type = self.read_byte()?;
                    state.timestamp_delta = delta;
                    state.timestamp = state.timestamp.wrapping_add(delta);
                    state.message_length = length;
                    state.message_type = message_type;
                    state.extended_timestamp = extended;
                    state.buffer.clear();
                }
                2 => {
                    let raw_delta = self.read_u24()?;
                    let extended = raw_delta == 0xffffff;
                    let delta = if extended {
                        self.read_u32_be()?
                    } else {
                        raw_delta
                    };
                    state.timestamp_delta = delta;
                    state.timestamp = state.timestamp.wrapping_add(delta);
                    state.extended_timestamp = extended;
                    state.buffer.clear();
                }
                3 => {
                    if state.extended_timestamp {
                        let _extended = self.read_u32_be()?;
                    }
                    if state.buffer.is_empty() && state.timestamp_delta != 0 {
                        // A new message reusing the previous header (fmt 3).
                        state.timestamp = state.timestamp.wrapping_add(state.timestamp_delta);
                    }
                }
                _ => unreachable!(),
            }
            if state.message_length as usize > MAX_RTMP_MESSAGE {
                return Err("RTMP message too large".to_string());
            }
            let remaining = state.message_length as usize - state.buffer.len();
            let to_read = remaining.min(self.chunk_size);
            if to_read > 0 {
                let start = state.buffer.len();
                state.buffer.resize(start + to_read, 0);
                let mut chunk = std::mem::take(&mut state.buffer);
                let result = self.read_raw(&mut chunk[start..start + to_read]);
                state.buffer = chunk;
                result?;
            }
            if state.buffer.len() as u32 == state.message_length {
                let payload = std::mem::take(&mut state.buffer);
                let message = RtmpMessage {
                    #[cfg(test)]
                    timestamp: state.timestamp,
                    type_id: state.message_type,
                    payload,
                };
                match message.type_id {
                    1 if message.payload.len() >= 4 => {
                        let size = u32::from_be_bytes([
                            message.payload[0],
                            message.payload[1],
                            message.payload[2],
                            message.payload[3],
                        ]) & 0x7fffffff;
                        if size == 0 {
                            return Err("RTMP peer set an invalid chunk size".to_string());
                        }
                        self.chunk_size = size as usize;
                    }
                    5 if message.payload.len() >= 4 => {
                        let size = u32::from_be_bytes([
                            message.payload[0],
                            message.payload[1],
                            message.payload[2],
                            message.payload[3],
                        ]);
                        self.window_ack_size = Some(size);
                    }
                    _ => {}
                }
                self.states.insert(csid, state);
                return Ok(message);
            }
            self.states.insert(csid, state);
        }
    }

    fn action_for(&mut self, message: &RtmpMessage) -> IncomingAction {
        let mut action = IncomingAction {
            ping_response: None,
            ack: None,
        };
        if message.type_id == 4 && message.payload.len() >= 6 {
            let event = u16::from_be_bytes([message.payload[0], message.payload[1]]);
            if event == 6 {
                let mut response = [0u8; 4];
                response.copy_from_slice(&message.payload[2..6]);
                action.ping_response = Some(response);
            }
        }
        if let Some(window) = self.window_ack_size {
            if window > 0 && self.bytes_since_ack >= window as u64 {
                action.ack = Some(self.total_received as u32);
                self.bytes_since_ack = 0;
            }
        }
        action
    }
}

struct RtmpWriter {
    output: SendWrap<gio::OutputStream>,
    cancellable: gio::Cancellable,
    chunk_size: usize,
}

impl RtmpWriter {
    fn new(output: gio::OutputStream, cancellable: gio::Cancellable) -> Self {
        Self {
            output: SendWrap(output),
            cancellable,
            chunk_size: 128,
        }
    }

    fn send_message(
        &mut self,
        csid: u8,
        timestamp: u32,
        type_id: u8,
        message_stream_id: u32,
        payload: &[u8],
    ) -> Result<(), String> {
        if payload.len() > 0xffffff {
            return Err("RTMP message too large".to_string());
        }
        let extended = timestamp >= 0xffffff;
        let ts_field = if extended { 0xffffff } else { timestamp };
        let mut out = Vec::with_capacity(payload.len() + 32);
        out.push(csid & 0x3f);
        out.push(((ts_field >> 16) & 0xff) as u8);
        out.push(((ts_field >> 8) & 0xff) as u8);
        out.push((ts_field & 0xff) as u8);
        let len = payload.len() as u32;
        out.push(((len >> 16) & 0xff) as u8);
        out.push(((len >> 8) & 0xff) as u8);
        out.push((len & 0xff) as u8);
        out.push(type_id);
        out.extend_from_slice(&message_stream_id.to_le_bytes());
        if extended {
            out.extend_from_slice(&timestamp.to_be_bytes());
        }
        let first = payload.len().min(self.chunk_size);
        out.extend_from_slice(&payload[..first]);
        let mut offset = first;
        while offset < payload.len() {
            out.push(0xc0 | (csid & 0x3f));
            if extended {
                out.extend_from_slice(&timestamp.to_be_bytes());
            }
            let next = (offset + self.chunk_size).min(payload.len());
            out.extend_from_slice(&payload[offset..next]);
            offset = next;
        }
        write_all_stream(&self.output.0, &out, &self.cancellable)
    }

    fn send_set_chunk_size(&mut self, size: usize) -> Result<(), String> {
        let payload = (size as u32).to_be_bytes();
        self.send_message(2, 0, 1, 0, &payload)?;
        self.chunk_size = size;
        Ok(())
    }

    fn send_command(
        &mut self,
        csid: u8,
        message_stream_id: u32,
        values: &[Amf0],
    ) -> Result<(), String> {
        let payload = encode_amf0(values)?;
        self.send_message(csid, 0, 20, message_stream_id, &payload)
    }

    fn send_action(&mut self, action: IncomingAction) -> Result<(), String> {
        if let Some(data) = action.ping_response {
            let mut payload = vec![0x00, 0x07];
            payload.extend_from_slice(&data);
            self.send_message(2, 0, 4, 0, &payload)?;
        }
        if let Some(ack) = action.ack {
            self.send_message(2, 0, 3, 0, &ack.to_be_bytes())?;
        }
        Ok(())
    }
}

fn handle_incoming(
    reader: &mut RtmpReader,
    writer: &mut RtmpWriter,
    message: &RtmpMessage,
) -> Result<(), String> {
    let action = reader.action_for(message);
    writer.send_action(action)
}

enum WaitOutcome {
    Continue,
    Done,
    Failed(String),
}

fn wait_command(
    reader: &mut RtmpReader,
    writer: &mut RtmpWriter,
    mut predicate: impl FnMut(&str, f64, &[Amf0]) -> WaitOutcome,
) -> Result<(), String> {
    loop {
        let message = reader.read_message()?;
        handle_incoming(reader, writer, &message)?;
        if message.type_id != 20 {
            continue;
        }
        let (name, txn, rest) = parse_command(&message.payload)?;
        match predicate(&name, txn, &rest) {
            WaitOutcome::Continue => {}
            WaitOutcome::Done => return Ok(()),
            WaitOutcome::Failed(reason) => return Err(reason),
        }
    }
}

fn txn_matches(value: f64, expected: f64) -> bool {
    (value - expected).abs() < 0.5
}

fn setup_session(
    reader: &mut RtmpReader,
    writer: &mut RtmpWriter,
    target: &RtmpTarget,
) -> Result<u32, String> {
    writer.send_set_chunk_size(OUT_CHUNK_SIZE)?;

    let connect_props = Amf0::Object(vec![
        ("app".into(), Amf0::String(target.app.clone())),
        ("type".into(), Amf0::String("nonprivate".into())),
        ("tcUrl".into(), Amf0::String(target.tc_url.clone())),
        (
            "flashVer".into(),
            Amf0::String("FMLE/3.0 (compatible; Camerino)".into()),
        ),
        ("fpad".into(), Amf0::Boolean(false)),
        ("capabilities".into(), Amf0::Number(15.0)),
        ("audioCodecs".into(), Amf0::Number(3575.0)),
        ("videoCodecs".into(), Amf0::Number(252.0)),
        ("videoFunction".into(), Amf0::Number(1.0)),
    ]);
    writer.send_command(
        3,
        0,
        &[
            Amf0::String("connect".into()),
            Amf0::Number(1.0),
            connect_props,
        ],
    )?;
    wait_command(reader, writer, |name, txn, rest| {
        if name == "_result" && txn_matches(txn, 1.0) {
            WaitOutcome::Done
        } else if name == "_error" && txn_matches(txn, 1.0) {
            WaitOutcome::Failed(describe_command_failure("RTMP connect rejected", rest))
        } else if name == "onStatus" {
            let (level, code, _description) = command_info(rest);
            if is_publish_rejection(&code, &level) {
                WaitOutcome::Failed(describe_command_failure("RTMP connect rejected", rest))
            } else {
                WaitOutcome::Continue
            }
        } else {
            WaitOutcome::Continue
        }
    })?;

    let _ = writer.send_command(
        3,
        0,
        &[
            Amf0::String("releaseStream".into()),
            Amf0::Number(2.0),
            Amf0::Null,
            Amf0::String(target.stream_name.clone()),
        ],
    );
    let _ = writer.send_command(
        3,
        0,
        &[
            Amf0::String("FCPublish".into()),
            Amf0::Number(3.0),
            Amf0::Null,
            Amf0::String(target.stream_name.clone()),
        ],
    );

    writer.send_command(
        3,
        0,
        &[
            Amf0::String("createStream".into()),
            Amf0::Number(4.0),
            Amf0::Null,
        ],
    )?;
    let mut stream_id: Option<u32> = None;
    wait_command(reader, writer, |name, txn, rest| {
        if name == "_result" && txn_matches(txn, 4.0) {
            for value in rest {
                if let Amf0::Number(number) = value {
                    if number.is_finite() && *number >= 0.0 {
                        stream_id = Some((*number as u32).max(1));
                        break;
                    }
                }
            }
            WaitOutcome::Done
        } else if name == "_error" && txn_matches(txn, 4.0) {
            WaitOutcome::Failed(describe_command_failure("RTMP createStream rejected", rest))
        } else {
            WaitOutcome::Continue
        }
    })?;
    let stream_id = stream_id.unwrap_or(1);

    writer.send_command(
        3,
        stream_id,
        &[
            Amf0::String("publish".into()),
            Amf0::Number(5.0),
            Amf0::Null,
            Amf0::String(target.stream_name.clone()),
            Amf0::String("live".into()),
        ],
    )?;
    wait_command(reader, writer, |name, txn, rest| {
        if name == "_error" && txn_matches(txn, 5.0) {
            WaitOutcome::Failed(describe_command_failure("RTMP publish rejected", rest))
        } else if name == "_result" && txn_matches(txn, 5.0) {
            WaitOutcome::Done
        } else if name == "onStatus" {
            let (level, code, _description) = command_info(rest);
            if code.contains("Publish.Start") {
                WaitOutcome::Done
            } else if is_publish_rejection(&code, &level) || level.eq_ignore_ascii_case("error") {
                WaitOutcome::Failed(describe_command_failure("RTMP publish rejected", rest))
            } else {
                WaitOutcome::Continue
            }
        } else {
            WaitOutcome::Continue
        }
    })?;
    Ok(stream_id)
}

fn spawn_reader_loop(
    mut reader: RtmpReader,
    writer: Arc<Mutex<RtmpWriter>>,
    shared: Arc<RtmpShared>,
) -> io::Result<JoinHandle<()>> {
    thread::Builder::new()
        .name("camerino-rtmp-reader".into())
        .spawn(move || loop {
            if shared.is_stopped() {
                break;
            }
            let message = match reader.read_message() {
                Ok(message) => message,
                Err(reason) => {
                    shared.fail(&reason);
                    break;
                }
            };
            let action = reader.action_for(&message);
            if action.ping_response.is_some() || action.ack.is_some() {
                if let Ok(mut writer) = writer.lock() {
                    if let Err(reason) = writer.send_action(action) {
                        shared.fail(&reason);
                        break;
                    }
                }
            }
            if message.type_id == 20 {
                match parse_command(&message.payload) {
                    Ok((name, _txn, rest)) => {
                        if name == "_error" {
                            shared.fail(&describe_command_failure("RTMP error", &rest));
                            break;
                        } else if name == "onStatus" {
                            let (level, code, _description) = command_info(&rest);
                            if is_publish_rejection(&code, &level) {
                                shared.fail(&describe_command_failure(
                                    "RTMP publish rejected",
                                    &rest,
                                ));
                                break;
                            }
                        }
                    }
                    Err(reason) => {
                        shared.fail(&format!("invalid RTMP command: {reason}"));
                        break;
                    }
                }
            }
        })
}

fn build_c1() -> [u8; 1536] {
    let mut c1 = [0u8; 1536];
    let mut state: u32 = 0x9e37_79b9 ^ std::process::id();
    for byte in c1[8..].iter_mut() {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        *byte = (state >> 24) as u8;
    }
    c1
}

fn rtmp_handshake(
    input: &gio::InputStream,
    output: &gio::OutputStream,
    shared: &Arc<RtmpShared>,
) -> Result<(), String> {
    let mut c0c1 = Vec::with_capacity(1537);
    c0c1.push(3u8);
    c0c1.extend_from_slice(&build_c1());
    write_all_stream(output, &c0c1, &shared.cancellable)?;
    let mut s0 = [0u8; 1];
    read_exact_stream(input, &mut s0, &shared.cancellable)?;
    if s0[0] != 3 {
        return Err("unsupported RTMP handshake version".to_string());
    }
    let mut s1 = [0u8; 1536];
    read_exact_stream(input, &mut s1, &shared.cancellable)?;
    let mut s2 = [0u8; 1536];
    read_exact_stream(input, &mut s2, &shared.cancellable)?;
    write_all_stream(output, &s1, &shared.cancellable)?;
    Ok(())
}

fn session_main(
    target: RtmpTarget,
    metadata: Vec<u8>,
    shared: &Arc<RtmpShared>,
    tls_database: Option<&gio::TlsDatabase>,
) -> Result<(), String> {
    let (streams, guard) = connect_stream(&target, shared, tls_database)?;
    let Streams {
        input,
        output,
        socket,
    } = streams;
    rtmp_handshake(&input, &output, shared)?;
    let mut reader = RtmpReader::new(input, shared.cancellable.clone());
    let mut writer = RtmpWriter::new(output, shared.cancellable.clone());
    let stream_id = setup_session(&mut reader, &mut writer, &target)?;
    socket.set_timeout(0);

    let mut script = encode_amf0(&[Amf0::String("@setDataFrame".into())])?;
    script.extend_from_slice(&metadata);
    writer.send_message(6, 0, 18, stream_id, &script)?;

    let writer = Arc::new(Mutex::new(writer));
    let reader_handle = spawn_reader_loop(reader, writer.clone(), shared.clone())
        .map_err(|e| format!("thread spawn failed: {e}"))?;
    shared.set_session(writer.clone(), stream_id);
    shared.wait_stopped();
    shared.shutdown();
    let _ = reader_handle.join();
    drop(writer);
    drop(guard);
    Ok(())
}

#[cfg(test)]
pub(crate) mod test_server {
    use super::*;
    use std::net::{TcpListener, TcpStream};
    use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    const CA_PEM: &str = include_str!("testdata/rtmp_ca.pem");
    const SERVER_PEM: &str = include_str!("testdata/rtmp_server.pem");

    #[derive(Clone, Copy, PartialEq, Eq)]
    pub enum ServerMode {
        Normal,
        RejectPublishError,
        RejectPublishStatus,
        CloseAfterPublish,
    }

    #[derive(Clone, Default)]
    pub struct ConnRecord {
        pub app: String,
        pub tc_url: String,
        pub publish_name: String,
        pub script: Vec<Vec<u8>>,
        pub video: Vec<(u32, Vec<u8>)>,
        pub audio: Vec<(u32, Vec<u8>)>,
        pub ping_requests: usize,
        pub ping_responses: usize,
        pub acks: usize,
    }

    pub fn ca_cert_path(name: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "camerino-rtmp-test-ca-{}-{name}.pem",
            std::process::id()
        ));
        std::fs::write(&path, CA_PEM).unwrap();
        path
    }

    pub struct FakeRtmpServer {
        port: u16,
        tls: bool,
        records: Arc<Mutex<Vec<Arc<Mutex<ConnRecord>>>>>,
        stop: Arc<AtomicBool>,
        active_fds: Arc<Mutex<Vec<i32>>>,
        accept_handle: Option<JoinHandle<()>>,
    }

    impl FakeRtmpServer {
        pub fn start(mode: ServerMode) -> Self {
            Self::start_inner(false, mode)
        }

        pub fn start_tls(mode: ServerMode) -> Self {
            Self::start_inner(true, mode)
        }

        fn start_inner(tls: bool, mode: ServerMode) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let port = listener.local_addr().unwrap().port();
            listener.set_nonblocking(true).unwrap();
            let records: Arc<Mutex<Vec<Arc<Mutex<ConnRecord>>>>> = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let active_fds = Arc::new(Mutex::new(Vec::new()));
            let accept_records = records.clone();
            let accept_stop = stop.clone();
            let accept_fds = active_fds.clone();
            let accept_handle = thread::Builder::new()
                .name("camerino-rtmp-fake-server".into())
                .spawn(move || {
                    let mut workers: Vec<JoinHandle<()>> = Vec::new();
                    while !accept_stop.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((stream, _addr)) => {
                                let record = Arc::new(Mutex::new(ConnRecord::default()));
                                accept_records.lock().unwrap().push(record.clone());
                                let fd = stream.as_raw_fd();
                                accept_fds.lock().unwrap().push(fd);
                                let worker_stop = accept_stop.clone();
                                let worker = thread::Builder::new()
                                    .name("camerino-rtmp-fake-conn".into())
                                    .spawn(move || {
                                        if let Err(reason) =
                                            serve_connection(stream, tls, mode, record)
                                        {
                                            if worker_stop.load(Ordering::SeqCst) {
                                                return;
                                            }
                                            eprintln!("fake RTMP server error: {reason}");
                                        }
                                    })
                                    .unwrap();
                                workers.push(worker);
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(3));
                            }
                            Err(_) => break,
                        }
                        workers.retain(|worker| !worker.is_finished());
                    }
                    for fd in accept_fds.lock().unwrap().drain(..) {
                        unsafe {
                            libc::shutdown(fd, libc::SHUT_RDWR);
                        }
                    }
                    for worker in workers {
                        let _ = worker.join();
                    }
                })
                .unwrap();
            Self {
                port,
                tls,
                records,
                stop,
                active_fds,
                accept_handle: Some(accept_handle),
            }
        }

        pub fn url(&self, app: &str) -> String {
            if self.tls {
                format!("rtmps://localhost:{}/{app}", self.port)
            } else {
                format!("rtmp://127.0.0.1:{}/{app}", self.port)
            }
        }

        pub fn connections(&self) -> Vec<ConnRecord> {
            self.records
                .lock()
                .unwrap()
                .iter()
                .map(|record| record.lock().unwrap().clone())
                .collect()
        }
    }

    impl Drop for FakeRtmpServer {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            for fd in self.active_fds.lock().unwrap().drain(..) {
                unsafe {
                    libc::shutdown(fd, libc::SHUT_RDWR);
                }
            }
            if let Some(handle) = self.accept_handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn object_string(values: &[Amf0], key: &str) -> String {
        for value in values {
            if let Amf0::Object(props) | Amf0::EcmaArray(props) = value {
                for (name, value) in props {
                    if name == key {
                        if let Amf0::String(text) = value {
                            return text.clone();
                        }
                    }
                }
            }
        }
        String::new()
    }

    fn serve_connection(
        stream: TcpStream,
        tls: bool,
        mode: ServerMode,
        record: Arc<Mutex<ConnRecord>>,
    ) -> Result<(), String> {
        stream.set_nonblocking(false).unwrap();
        let _ = stream.set_read_timeout(None);
        let fd = unsafe { OwnedFd::from_raw_fd(stream.into_raw_fd()) };
        let socket = gio::Socket::from_fd(fd).map_err(|e| format!("socket: {e}"))?;
        socket.set_blocking(true);
        let base = socket.connection_factory_create_connection();
        let io: gio::IOStream = if tls {
            let certificate =
                gio::TlsCertificate::from_pem(SERVER_PEM).map_err(|e| format!("cert: {e}"))?;
            let tls_conn = gio::TlsServerConnection::new(&base, Some(&certificate))
                .map_err(|e| format!("tls server: {e}"))?;
            tls_conn
                .handshake(Option::<&gio::Cancellable>::None)
                .map_err(|e| format!("tls handshake: {e}"))?;
            tls_conn.upcast()
        } else {
            base.upcast()
        };
        let input = io.input_stream();
        let output = io.output_stream();
        let cancel = gio::Cancellable::new();
        let mut c0c1 = [0u8; 1537];
        read_exact_stream(&input, &mut c0c1, &cancel)?;
        if c0c1[0] != 3 {
            return Err("bad handshake version".to_string());
        }
        let mut s = Vec::with_capacity(3073);
        s.push(3u8);
        s.extend_from_slice(&[0u8; 1536]);
        s.extend_from_slice(&c0c1[1..]);
        write_all_stream(&output, &s, &cancel)?;
        let mut c2 = [0u8; 1536];
        read_exact_stream(&input, &mut c2, &cancel)?;

        let mut reader = RtmpReader::new(input, cancel.clone());
        let mut writer = RtmpWriter::new(output, cancel.clone());
        writer.send_set_chunk_size(64)?;
        let mut stream_id = 1u32;
        let mut sent_connect_ack = false;
        while let Ok(message) = reader.read_message() {
            match message.type_id {
                1 => continue,
                3 => {
                    record.lock().unwrap().acks += 1;
                    continue;
                }
                4 => {
                    if message.payload.len() >= 6 {
                        let event = u16::from_be_bytes([message.payload[0], message.payload[1]]);
                        if event == 7 {
                            record.lock().unwrap().ping_responses += 1;
                        }
                    }
                    continue;
                }
                8 => {
                    record
                        .lock()
                        .unwrap()
                        .audio
                        .push((message.timestamp, message.payload));
                    continue;
                }
                9 => {
                    record
                        .lock()
                        .unwrap()
                        .video
                        .push((message.timestamp, message.payload));
                    continue;
                }
                18 => {
                    record.lock().unwrap().script.push(message.payload);
                    continue;
                }
                20 => {}
                _ => continue,
            }
            let (name, txn, rest) = match parse_command(&message.payload) {
                Ok(command) => command,
                Err(_) => break,
            };
            match name.as_str() {
                "connect" => {
                    {
                        let mut rec = record.lock().unwrap();
                        rec.app = object_string(&rest, "app");
                        rec.tc_url = object_string(&rest, "tcUrl");
                    }
                    if !sent_connect_ack {
                        writer.send_message(2, 0, 5, 0, &64u32.to_be_bytes())?;
                        sent_connect_ack = true;
                    }
                    let props = Amf0::Object(vec![
                        ("level".into(), Amf0::String("status".into())),
                        (
                            "code".into(),
                            Amf0::String("NetConnection.Connect.Success".into()),
                        ),
                        ("description".into(), Amf0::String("Connected".into())),
                    ]);
                    writer.send_command(
                        3,
                        0,
                        &[
                            Amf0::String("_result".into()),
                            Amf0::Number(txn),
                            Amf0::Null,
                            props,
                        ],
                    )?;
                }
                "releaseStream" | "FCPublish" => {
                    let props = Amf0::Object(vec![
                        ("level".into(), Amf0::String("status".into())),
                        (
                            "code".into(),
                            Amf0::String("NetConnection.Call.Success".into()),
                        ),
                    ]);
                    writer.send_command(
                        3,
                        0,
                        &[
                            Amf0::String("_result".into()),
                            Amf0::Number(txn),
                            Amf0::Null,
                            props,
                        ],
                    )?;
                }
                "createStream" => {
                    stream_id = 1;
                    writer.send_command(
                        3,
                        0,
                        &[
                            Amf0::String("_result".into()),
                            Amf0::Number(txn),
                            Amf0::Null,
                            Amf0::Number(stream_id as f64),
                        ],
                    )?;
                }
                "publish" => {
                    let stream_name = rest
                        .iter()
                        .find_map(|value| match value {
                            Amf0::String(text) => Some(text.clone()),
                            _ => None,
                        })
                        .unwrap_or_default();
                    record.lock().unwrap().publish_name = stream_name.clone();
                    match mode {
                        ServerMode::RejectPublishError => {
                            let props = Amf0::Object(vec![
                                ("level".into(), Amf0::String("error".into())),
                                (
                                    "code".into(),
                                    Amf0::String("NetStream.Publish.BadName".into()),
                                ),
                                (
                                    "description".into(),
                                    Amf0::String(format!("Bad name {stream_name}")),
                                ),
                            ]);
                            writer.send_command(
                                3,
                                0,
                                &[
                                    Amf0::String("_error".into()),
                                    Amf0::Number(txn),
                                    Amf0::Null,
                                    props,
                                ],
                            )?;
                        }
                        ServerMode::RejectPublishStatus => {
                            let props = Amf0::Object(vec![
                                ("level".into(), Amf0::String("error".into())),
                                (
                                    "code".into(),
                                    Amf0::String("NetStream.Publish.BadName".into()),
                                ),
                                (
                                    "description".into(),
                                    Amf0::String(format!("Bad name {stream_name}")),
                                ),
                            ]);
                            writer.send_command(
                                3,
                                stream_id,
                                &[
                                    Amf0::String("onStatus".into()),
                                    Amf0::Number(0.0),
                                    Amf0::Null,
                                    props,
                                ],
                            )?;
                        }
                        ServerMode::Normal | ServerMode::CloseAfterPublish => {
                            let props = Amf0::Object(vec![
                                ("level".into(), Amf0::String("status".into())),
                                (
                                    "code".into(),
                                    Amf0::String("NetStream.Publish.Start".into()),
                                ),
                                ("description".into(), Amf0::String("Publishing".into())),
                            ]);
                            writer.send_command(
                                3,
                                stream_id,
                                &[
                                    Amf0::String("onStatus".into()),
                                    Amf0::Number(0.0),
                                    Amf0::Null,
                                    props,
                                ],
                            )?;
                            if mode == ServerMode::Normal {
                                let mut payload = vec![0x00, 0x06];
                                payload.extend_from_slice(&[0xde, 0xad, 0xbe, 0xef]);
                                writer.send_message(2, 0, 4, 0, &payload)?;
                                record.lock().unwrap().ping_requests += 1;
                            } else {
                                break;
                            }
                        }
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_rtmp_and_rtmps_targets() {
        let target = parse_target("rtmp://server.example/app", "secret-key").unwrap();
        assert_eq!(target.host, "server.example");
        assert_eq!(target.port, 1935);
        assert_eq!(target.app, "app");
        assert_eq!(target.stream_name, "secret-key");
        assert_eq!(target.tc_url, "rtmp://server.example/app");
        assert!(!target.tls);

        let target = parse_target("rtmps://server.example:4443/live/stream", "").unwrap();
        assert_eq!(target.port, 4443);
        assert_eq!(target.app, "live");
        assert_eq!(target.stream_name, "stream");
        assert_eq!(target.tc_url, "rtmps://server.example:4443/live");
        assert!(target.tls);

        let target = parse_target("rtmp://[::1]:1940/app/", "key?token=abc").unwrap();
        assert_eq!(target.host, "::1");
        assert_eq!(target.app, "app");
        assert_eq!(target.stream_name, "key?token=abc");

        let target = parse_target("rtmp://host/app/sub/key", "").unwrap();
        assert_eq!(target.app, "app/sub");
        assert_eq!(target.stream_name, "key");
    }

    #[test]
    fn rejects_invalid_stream_urls() {
        assert!(validate_url("").is_err());
        assert!(validate_url("/tmp/out.flv").is_err());
        assert!(validate_url("http://host/app").is_err());
        assert!(validate_url("rtmp://host").is_err());
        assert!(validate_url("rtmp:///app").is_err());
        assert!(validate_url("rtmp://host:0/app").is_err());
        assert!(validate_url("rtmp://host:70000/app").is_err());
        assert!(validate_url("rtmp://user:pass@host/app").is_err());
        assert!(validate_url("rtmp://host/app").is_ok());
        assert!(parse_target("rtmp://host/app", "").is_err());
        assert!(parse_target("rtmp://host/", "key").is_err());
    }

    #[test]
    fn amf0_roundtrip() {
        let values = vec![
            Amf0::String("connect".into()),
            Amf0::Number(1.0),
            Amf0::Object(vec![
                ("app".into(), Amf0::String("live".into())),
                ("flag".into(), Amf0::Boolean(true)),
                ("none".into(), Amf0::Null),
            ]),
        ];
        let encoded = encode_amf0(&values).unwrap();
        let decoded = decode_amf0_all(&encoded).unwrap();
        assert_eq!(decoded, values);
    }
}
