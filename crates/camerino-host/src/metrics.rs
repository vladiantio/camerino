use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicI8, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

pub fn recording_status_text(paused: bool, elapsed: Duration) -> String {
    let elapsed = crate::app::fmt_duration(elapsed);
    if paused {
        format!("Recording (paused) {elapsed}")
    } else {
        format!("Recording {elapsed}")
    }
}

pub fn streaming_status_text(reconnecting: bool, elapsed: Duration, kbps: u32) -> String {
    let label = if reconnecting {
        "Reconnecting"
    } else {
        "Streaming"
    };
    format!(
        "{label} {} · {kbps} kbps",
        crate::app::fmt_duration(elapsed)
    )
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GpuReading {
    Unavailable,
    Pending,
    Percent(u32),
}

pub fn format_fps(outputs_active: bool, measured_fps: f64, configured_fps: f64) -> String {
    let measured = if outputs_active {
        format!("{measured_fps:.1}")
    } else {
        "—".to_string()
    };
    format!("FPS {measured}/{configured_fps:.1}")
}

pub fn format_gpu(gpu: GpuReading) -> Option<String> {
    match gpu {
        GpuReading::Unavailable => None,
        GpuReading::Pending => Some("GPU —".to_string()),
        GpuReading::Percent(percent) => Some(format!("GPU {percent}%")),
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VramReading {
    Unavailable,
    Pending,
    Mb(u64),
}

pub fn format_vram(vram: VramReading) -> Option<String> {
    match vram {
        VramReading::Unavailable => None,
        VramReading::Pending => Some("VRAM —".to_string()),
        VramReading::Mb(mb) => Some(format!("VRAM {mb} MB")),
    }
}

pub fn format_cpu(cpu_percent: Option<f64>) -> String {
    match cpu_percent {
        Some(percent) => format!("CPU {percent:.1}%"),
        None => "CPU —".to_string(),
    }
}

pub fn format_ram(ram_mb: Option<u64>) -> String {
    match ram_mb {
        Some(mb) => format!("RAM {mb} MB"),
        None => "RAM —".to_string(),
    }
}

#[derive(Clone, Copy, Debug)]
pub struct SystemSnapshot {
    pub cpu_percent: Option<f64>,
    pub ram_mb: Option<u64>,
}

pub struct SystemSampler {
    cpu: CpuMeter,
}

impl Default for SystemSampler {
    fn default() -> Self {
        Self::new()
    }
}

impl SystemSampler {
    pub fn new() -> Self {
        let clk_tck = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        let clk_tck = if clk_tck > 0 { clk_tck as f64 } else { 100.0 };
        let num_cpus = thread::available_parallelism()
            .map(|n| n.get())
            .unwrap_or(1) as f64;
        Self {
            cpu: CpuMeter::new(clk_tck, num_cpus),
        }
    }

    pub fn reset(&mut self) {
        self.cpu.reset();
    }

    pub fn sample(&mut self, now: Instant) -> SystemSnapshot {
        let table = read_proc_table();
        let ticks = cpu_ticks_from_table(&table);
        let cpu_percent = ticks.and_then(|ticks| self.cpu.update(now, ticks));
        let ram_mb = total_pss_mb_from_table(&table);
        SystemSnapshot {
            cpu_percent,
            ram_mb,
        }
    }
}

/// Background sampler for the status-bar CPU/RAM metrics. Reading the
/// process table and summing PSS takes ~10 ms, so doing it on the GTK main
/// thread once per second stalls preview presentation and can skip a frame.
pub struct SystemMonitor {
    state: Arc<Mutex<Option<SystemSnapshot>>>,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl SystemMonitor {
    pub fn start() -> Self {
        let state = Arc::new(Mutex::new(None));
        let active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_active = active.clone();
        let thread_stop = stop.clone();
        let handle = thread::Builder::new()
            .name("camerino-system-metrics".to_string())
            .spawn(move || system_metrics_loop(thread_state, thread_active, thread_stop))
            .ok();
        Self {
            state,
            active,
            stop,
            handle,
        }
    }

    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }

    pub fn latest(&self) -> Option<SystemSnapshot> {
        self.state.lock().ok().and_then(|guard| *guard)
    }
}

impl Drop for SystemMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn system_metrics_loop(
    state: Arc<Mutex<Option<SystemSnapshot>>>,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
) {
    let mut sampler = SystemSampler::new();
    let mut next_poll = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if !active.load(Ordering::Relaxed) {
            sampler.reset();
            if let Ok(mut guard) = state.lock() {
                *guard = None;
            }
            next_poll = Instant::now();
            sleep_cooperative(&stop, Duration::from_millis(100));
            continue;
        }
        let now = Instant::now();
        if now >= next_poll {
            let snapshot = sampler.sample(now);
            if let Ok(mut guard) = state.lock() {
                *guard = Some(snapshot);
            }
            next_poll = now + Duration::from_secs(1);
        }
        sleep_cooperative(&stop, Duration::from_millis(100));
    }
}

struct CpuMeter {
    clk_tck: f64,
    num_cpus: f64,
    prev: Option<(Instant, u64)>,
}

impl CpuMeter {
    fn new(clk_tck: f64, num_cpus: f64) -> Self {
        Self {
            clk_tck,
            num_cpus: num_cpus.max(1.0),
            prev: None,
        }
    }

    fn reset(&mut self) {
        self.prev = None;
    }

    fn update(&mut self, now: Instant, ticks: u64) -> Option<f64> {
        let percent = self.prev.and_then(|(prev_at, prev_ticks)| {
            let dt = now.saturating_duration_since(prev_at).as_secs_f64();
            if dt <= 0.0 {
                return None;
            }
            let delta = ticks.saturating_sub(prev_ticks) as f64;
            Some(delta / self.clk_tck / dt / self.num_cpus * 100.0)
        });
        self.prev = Some((now, ticks));
        percent
    }
}

#[derive(Debug, PartialEq, Eq)]
struct ProcStat {
    comm: String,
    ppid: u32,
    ticks: u64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct ProcEntry {
    pid: u32,
    ppid: u32,
    comm: String,
    ticks: u64,
}

fn parse_proc_stat(contents: &str) -> Option<ProcStat> {
    let open = contents.find('(')?;
    let close = contents.rfind(')')?;
    if close <= open {
        return None;
    }
    let comm = contents[open + 1..close].to_string();
    let rest = contents.get(close + 1..)?;
    let fields: Vec<&str> = rest.split_whitespace().collect();
    let ppid = fields.get(1)?.parse().ok()?;
    let utime: u64 = fields.get(11)?.parse().ok()?;
    let stime: u64 = fields.get(12)?.parse().ok()?;
    Some(ProcStat {
        comm,
        ppid,
        ticks: utime + stime,
    })
}

fn read_proc_stat(pid: u32) -> Option<ProcStat> {
    let contents = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    parse_proc_stat(&contents)
}

fn read_proc_table() -> Vec<ProcEntry> {
    let mut table = Vec::new();
    let Ok(entries) = std::fs::read_dir("/proc") else {
        return table;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        let Ok(pid) = name.parse::<u32>() else {
            continue;
        };
        if let Some(stat) = read_proc_stat(pid) {
            table.push(ProcEntry {
                pid,
                ppid: stat.ppid,
                comm: stat.comm,
                ticks: stat.ticks,
            });
        }
    }
    table
}

fn collect_descendants(table: &[ProcEntry], root: u32) -> HashSet<u32> {
    let mut children: HashMap<u32, Vec<u32>> = HashMap::new();
    for entry in table {
        children.entry(entry.ppid).or_default().push(entry.pid);
    }
    let mut descendants = HashSet::new();
    let mut stack = vec![root];
    while let Some(pid) = stack.pop() {
        if let Some(kids) = children.get(&pid) {
            for &kid in kids {
                if descendants.insert(kid) {
                    stack.push(kid);
                }
            }
        }
    }
    descendants
}

fn is_browser_child(comm: &str) -> bool {
    comm.starts_with("WPE") || comm.starts_with("WebKit")
}

fn is_measured_child(comm: &str) -> bool {
    comm == "ffmpeg" || is_browser_child(comm)
}

fn measured_process_pids(table: &[ProcEntry]) -> HashSet<u32> {
    let self_pid = std::process::id();
    let descendants = collect_descendants(table, self_pid);
    let mut pids = HashSet::from([self_pid]);
    for entry in table {
        if descendants.contains(&entry.pid) && is_measured_child(&entry.comm) {
            pids.insert(entry.pid);
        }
    }
    pids
}

fn cpu_ticks_from_table(table: &[ProcEntry]) -> Option<u64> {
    let self_pid = std::process::id();
    let self_entry = table.iter().find(|entry| entry.pid == self_pid)?;
    let descendants = collect_descendants(table, self_pid);
    let mut total = self_entry.ticks;
    for entry in table {
        if descendants.contains(&entry.pid) && is_measured_child(&entry.comm) {
            total = total.saturating_add(entry.ticks);
        }
    }
    Some(total)
}

fn parse_pss_kb(contents: &str) -> Option<u64> {
    for line in contents.lines() {
        if let Some(rest) = line.strip_prefix("Pss:") {
            return rest.split_whitespace().next()?.parse().ok();
        }
    }
    None
}

fn read_process_pss_kb(pid: u32) -> Option<u64> {
    let contents = std::fs::read_to_string(format!("/proc/{pid}/smaps_rollup")).ok()?;
    parse_pss_kb(&contents)
}

fn pss_kb_to_mb(kb: u64) -> u64 {
    ((kb as f64) / 1024.0).round() as u64
}

fn total_pss_mb_from_table(table: &[ProcEntry]) -> Option<u64> {
    let self_pid = std::process::id();
    let mut total_kb = read_process_pss_kb(self_pid)?;
    let descendants = collect_descendants(table, self_pid);
    for entry in table {
        if descendants.contains(&entry.pid) && is_measured_child(&entry.comm) {
            if let Some(kb) = read_process_pss_kb(entry.pid) {
                total_kb = total_kb.saturating_add(kb);
            }
        }
    }
    Some(pss_kb_to_mb(total_kb))
}

struct GpuState {
    status: AtomicI8,
    percent: AtomicI32,
    memory_mb: AtomicI64,
}

const GPU_UNKNOWN: i8 = 0;
const GPU_AVAILABLE: i8 = 1;
const GPU_UNAVAILABLE: i8 = -1;
const GPU_MEMORY_PENDING: i64 = -1;
const GPU_MEMORY_UNAVAILABLE: i64 = -2;

pub struct GpuMonitor {
    state: Arc<GpuState>,
    active: Arc<AtomicBool>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl GpuMonitor {
    pub fn start() -> Self {
        let state = Arc::new(GpuState {
            status: AtomicI8::new(GPU_UNKNOWN),
            percent: AtomicI32::new(-1),
            memory_mb: AtomicI64::new(GPU_MEMORY_PENDING),
        });
        let active = Arc::new(AtomicBool::new(false));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_state = state.clone();
        let thread_active = active.clone();
        let thread_stop = stop.clone();
        let handle = thread::Builder::new()
            .name("camerino-gpu-metrics".to_string())
            .spawn(move || gpu_loop(thread_state, thread_active, thread_stop))
            .ok();
        Self {
            state,
            active,
            stop,
            handle,
        }
    }

    pub fn set_active(&self, active: bool) {
        self.active.store(active, Ordering::Relaxed);
    }

    pub fn reading(&self) -> GpuReading {
        if self.state.status.load(Ordering::Relaxed) != GPU_AVAILABLE {
            return GpuReading::Unavailable;
        }
        let percent = self.state.percent.load(Ordering::Relaxed);
        if percent >= 0 {
            GpuReading::Percent((percent as u32).min(100))
        } else {
            GpuReading::Pending
        }
    }

    pub fn vram_reading(&self) -> VramReading {
        if self.state.status.load(Ordering::Relaxed) != GPU_AVAILABLE {
            return VramReading::Unavailable;
        }
        let memory_mb = self.state.memory_mb.load(Ordering::Relaxed);
        if memory_mb >= 0 {
            VramReading::Mb(memory_mb as u64)
        } else if memory_mb == GPU_MEMORY_PENDING {
            VramReading::Pending
        } else {
            VramReading::Unavailable
        }
    }
}

impl Drop for GpuMonitor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn gpu_loop(state: Arc<GpuState>, active: Arc<AtomicBool>, stop: Arc<AtomicBool>) {
    let mut nvml: Option<Nvml> = None;
    let mut next_poll = Instant::now();
    let mut next_init = Instant::now();
    while !stop.load(Ordering::Relaxed) {
        if !active.load(Ordering::Relaxed) {
            state.percent.store(-1, Ordering::Relaxed);
            state.memory_mb.store(GPU_MEMORY_PENDING, Ordering::Relaxed);
            next_poll = Instant::now();
            sleep_cooperative(&stop, Duration::from_millis(100));
            continue;
        }
        let now = Instant::now();
        if nvml.is_none() && now >= next_init {
            match Nvml::load() {
                Some(loaded) => {
                    nvml = Some(loaded);
                    next_poll = now;
                }
                None => {
                    state.status.store(GPU_UNAVAILABLE, Ordering::Relaxed);
                    state.percent.store(-1, Ordering::Relaxed);
                    state.memory_mb.store(GPU_MEMORY_PENDING, Ordering::Relaxed);
                    next_init = now + Duration::from_secs(5);
                }
            }
        }
        if nvml.is_none() {
            sleep_cooperative(&stop, Duration::from_millis(100));
            continue;
        }
        if now >= next_poll {
            let table = read_proc_table();
            let target_pids = measured_process_pids(&table);
            let result = nvml
                .as_ref()
                .and_then(|loaded| loaded.process_gpu_percent(&target_pids, unix_time_micros()));
            let memory_mb = nvml
                .as_ref()
                .and_then(|loaded| loaded.process_gpu_memory_mb(&target_pids));
            match result {
                Some(percent) => {
                    state.percent.store(percent as i32, Ordering::Relaxed);
                    match memory_mb {
                        Some(mb) => state
                            .memory_mb
                            .store(mb.min(i64::MAX as u64) as i64, Ordering::Relaxed),
                        None => state
                            .memory_mb
                            .store(GPU_MEMORY_UNAVAILABLE, Ordering::Relaxed),
                    }
                    state.status.store(GPU_AVAILABLE, Ordering::Relaxed);
                }
                None => {
                    state.status.store(GPU_UNAVAILABLE, Ordering::Relaxed);
                    state.percent.store(-1, Ordering::Relaxed);
                    state.memory_mb.store(GPU_MEMORY_PENDING, Ordering::Relaxed);
                    nvml = None;
                    next_init = now + Duration::from_secs(5);
                }
            }
            next_poll = now + Duration::from_secs(1);
        }
        sleep_cooperative(&stop, Duration::from_millis(100));
    }
}

fn unix_time_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_micros() as u64)
        .unwrap_or(0)
}

fn sleep_cooperative(stop: &AtomicBool, duration: Duration) {
    let deadline = Instant::now() + duration;
    while !stop.load(Ordering::Relaxed) {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        thread::sleep((deadline - now).min(Duration::from_millis(50)));
    }
}

const NVML_SUCCESS: i32 = 0;
const NVML_ERROR_NOT_FOUND: i32 = 6;
const NVML_ERROR_INSUFFICIENT_SIZE: i32 = 7;
const PROCESS_UTILIZATION_LOOKBACK_MICROS: u64 = 3_000_000;
const PROCESS_UTILIZATION_MAX_SAMPLES: u32 = 4096;
const PROCESS_LIST_MAX_SAMPLES: u32 = 4096;

#[repr(C)]
#[derive(Clone, Copy, Default)]
struct NvmlProcessUtilizationSample {
    pid: u32,
    time_stamp: u64,
    sm_util: u32,
    _mem_util: u32,
    _enc_util: u32,
    _dec_util: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct NvmlProcessInfo {
    pid: u32,
    used_gpu_memory: u64,
}

struct Nvml {
    lib: *mut c_void,
    device: *mut c_void,
    shutdown: unsafe extern "C" fn() -> i32,
    get_process_utilization:
        unsafe extern "C" fn(*mut c_void, *mut NvmlProcessUtilizationSample, *mut u32, u64) -> i32,
    get_compute_processes:
        Option<unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfo) -> i32>,
    get_graphics_processes:
        Option<unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfo) -> i32>,
}

unsafe fn nvml_symbol<T: Copy>(lib: *mut c_void, name: &[u8]) -> Option<T> {
    let ptr = libc::dlsym(lib, name.as_ptr().cast());
    if ptr.is_null() {
        None
    } else {
        Some(std::mem::transmute_copy(&ptr))
    }
}

impl Nvml {
    fn load() -> Option<Self> {
        let lib = unsafe {
            libc::dlopen(
                c"libnvidia-ml.so.1".as_ptr(),
                libc::RTLD_LAZY | libc::RTLD_LOCAL,
            )
        };
        if lib.is_null() {
            return None;
        }
        let loaded = (|| unsafe {
            let init: unsafe extern "C" fn() -> i32 = nvml_symbol(lib, b"nvmlInit_v2\0")?;
            let shutdown: unsafe extern "C" fn() -> i32 = nvml_symbol(lib, b"nvmlShutdown\0")?;
            let get_count: unsafe extern "C" fn(*mut u32) -> i32 =
                nvml_symbol(lib, b"nvmlDeviceGetCount_v2\0")?;
            let get_handle: unsafe extern "C" fn(u32, *mut *mut c_void) -> i32 =
                nvml_symbol(lib, b"nvmlDeviceGetHandleByIndex_v2\0")?;
            let get_process_utilization: unsafe extern "C" fn(
                *mut c_void,
                *mut NvmlProcessUtilizationSample,
                *mut u32,
                u64,
            ) -> i32 = nvml_symbol(lib, b"nvmlDeviceGetProcessUtilization\0")?;
            let get_compute_processes = nvml_symbol(lib, b"nvmlDeviceGetComputeRunningProcesses\0");
            let get_graphics_processes =
                nvml_symbol(lib, b"nvmlDeviceGetGraphicsRunningProcesses\0");
            if init() != 0 {
                return None;
            }
            let mut count = 0u32;
            if get_count(&mut count) != 0 || count == 0 {
                let _ = shutdown();
                return None;
            }
            let mut device: *mut c_void = std::ptr::null_mut();
            if get_handle(0, &mut device) != 0 || device.is_null() {
                let _ = shutdown();
                return None;
            }
            Some(Self {
                lib,
                device,
                shutdown,
                get_process_utilization,
                get_compute_processes,
                get_graphics_processes,
            })
        })();
        if loaded.is_none() {
            unsafe {
                libc::dlclose(lib);
            }
        }
        loaded
    }

    fn process_gpu_percent(&self, target_pids: &HashSet<u32>, now_us: u64) -> Option<u32> {
        if target_pids.is_empty() {
            return Some(0);
        }
        let last_seen = now_us.saturating_sub(PROCESS_UTILIZATION_LOOKBACK_MICROS);
        let mut capacity = 64u32;
        loop {
            let mut samples = vec![NvmlProcessUtilizationSample::default(); capacity as usize];
            let mut count = capacity;
            let result = unsafe {
                (self.get_process_utilization)(
                    self.device,
                    samples.as_mut_ptr(),
                    &mut count,
                    last_seen,
                )
            };
            if result == NVML_SUCCESS {
                let written = (count as usize).min(samples.len());
                return Some(scoped_gpu_percent(&samples[..written], target_pids));
            }
            if result == NVML_ERROR_INSUFFICIENT_SIZE {
                let next = if count > capacity && count <= PROCESS_UTILIZATION_MAX_SAMPLES {
                    count
                } else {
                    capacity.saturating_mul(2)
                };
                if next > PROCESS_UTILIZATION_MAX_SAMPLES || next <= capacity {
                    return None;
                }
                capacity = next;
                continue;
            }
            if result == NVML_ERROR_NOT_FOUND {
                return Some(0);
            }
            return None;
        }
    }

    fn process_gpu_memory_mb(&self, target_pids: &HashSet<u32>) -> Option<u64> {
        let mut processes = Vec::new();
        let mut queried = false;
        for query in [self.get_graphics_processes, self.get_compute_processes]
            .into_iter()
            .flatten()
        {
            if let Some(mut list) = self.running_processes(query) {
                processes.append(&mut list);
                queried = true;
            }
        }
        if !queried {
            return None;
        }
        Some(gpu_bytes_to_mb(scoped_gpu_memory_bytes(
            &processes,
            target_pids,
        )))
    }

    fn running_processes(
        &self,
        query: unsafe extern "C" fn(*mut c_void, *mut u32, *mut NvmlProcessInfo) -> i32,
    ) -> Option<Vec<NvmlProcessInfo>> {
        let mut capacity = 64u32;
        loop {
            let mut infos = vec![NvmlProcessInfo::default(); capacity as usize];
            let mut count = capacity;
            let result = unsafe { query(self.device, &mut count, infos.as_mut_ptr()) };
            if result == NVML_SUCCESS {
                let written = (count as usize).min(infos.len());
                infos.truncate(written);
                return Some(infos);
            }
            if result == NVML_ERROR_INSUFFICIENT_SIZE {
                let next = if count > capacity && count <= PROCESS_LIST_MAX_SAMPLES {
                    count
                } else {
                    capacity.saturating_mul(2)
                };
                if next > PROCESS_LIST_MAX_SAMPLES || next <= capacity {
                    return None;
                }
                capacity = next;
                continue;
            }
            if result == NVML_ERROR_NOT_FOUND {
                return Some(Vec::new());
            }
            return None;
        }
    }
}

fn scoped_gpu_memory_bytes(entries: &[NvmlProcessInfo], target_pids: &HashSet<u32>) -> u64 {
    let mut per_pid: HashMap<u32, u64> = HashMap::new();
    for entry in entries {
        if !target_pids.contains(&entry.pid) || entry.used_gpu_memory == u64::MAX {
            continue;
        }
        per_pid
            .entry(entry.pid)
            .and_modify(|used| *used = (*used).max(entry.used_gpu_memory))
            .or_insert(entry.used_gpu_memory);
    }
    per_pid.values().copied().fold(0u64, u64::saturating_add)
}

fn gpu_bytes_to_mb(bytes: u64) -> u64 {
    ((bytes as f64) / (1024.0 * 1024.0)).round() as u64
}

fn scoped_gpu_percent(samples: &[NvmlProcessUtilizationSample], target_pids: &HashSet<u32>) -> u32 {
    let mut newest: HashMap<u32, (u64, u32)> = HashMap::new();
    for sample in samples {
        if !target_pids.contains(&sample.pid) {
            continue;
        }
        let sm_util = sample.sm_util.min(100);
        match newest.get(&sample.pid) {
            Some((time_stamp, _)) if *time_stamp > sample.time_stamp => {}
            _ => {
                newest.insert(sample.pid, (sample.time_stamp, sm_util));
            }
        }
    }
    let total: u32 = newest.values().map(|(_, sm_util)| *sm_util).sum();
    total.min(100)
}

impl Drop for Nvml {
    fn drop(&mut self) {
        unsafe {
            let _ = (self.shutdown)();
            libc::dlclose(self.lib);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn output_widget_texts_follow_output_state() {
        let five = Duration::from_secs(5);
        let seven = Duration::from_secs(7);
        assert_eq!(recording_status_text(false, five), "Recording 00:05");
        assert_eq!(
            recording_status_text(true, five),
            "Recording (paused) 00:05"
        );
        assert_eq!(
            streaming_status_text(false, seven, 6000),
            "Streaming 00:07 · 6000 kbps"
        );
        assert_eq!(
            streaming_status_text(true, seven, 6000),
            "Reconnecting 00:07 · 6000 kbps"
        );
    }

    #[test]
    fn metric_widget_texts_follow_values_and_gpu_availability() {
        assert_eq!(format_fps(true, 59.9, 60.0), "FPS 59.9/60.0");
        assert_eq!(format_fps(false, 0.0, 30.0), "FPS —/30.0");
        assert_eq!(format_gpu(GpuReading::Unavailable), None);
        assert_eq!(format_gpu(GpuReading::Pending).as_deref(), Some("GPU —"));
        assert_eq!(
            format_gpu(GpuReading::Percent(17)).as_deref(),
            Some("GPU 17%")
        );
        assert_eq!(format_vram(VramReading::Unavailable), None);
        assert_eq!(format_vram(VramReading::Pending).as_deref(), Some("VRAM —"));
        assert_eq!(
            format_vram(VramReading::Mb(420)).as_deref(),
            Some("VRAM 420 MB")
        );
        assert_eq!(format_cpu(Some(3.4)), "CPU 3.4%");
        assert_eq!(format_cpu(None), "CPU —");
        assert_eq!(format_ram(Some(70)), "RAM 70 MB");
        assert_eq!(format_ram(None), "RAM —");
    }

    #[test]
    fn proc_stat_parses_comm_ppid_and_ticks() {
        let line = "1234 (ffmpeg) S 1 1234 1234 0 -1 4194304 100 0 0 0 7 5 0 0 20 0 1 0 10 20 30";
        let stat = parse_proc_stat(line).unwrap();
        assert_eq!(stat.comm, "ffmpeg");
        assert_eq!(stat.ppid, 1);
        assert_eq!(stat.ticks, 12);
    }

    #[test]
    fn pss_parser_reads_rollup_total() {
        let text = "1234567-1234567 r-xp 00000000 00:00 0 [rollup]\nRss: 100 kB\nPss: 71680 kB\nPss_Anon: 30000 kB\n";
        assert_eq!(parse_pss_kb(text), Some(71680));
        assert_eq!(pss_kb_to_mb(71680), 70);
    }

    #[test]
    fn descendant_tree_and_child_classification_for_metrics() {
        let table = vec![
            ProcEntry {
                pid: 10,
                ppid: 1,
                comm: "camerino".to_string(),
                ticks: 50,
            },
            ProcEntry {
                pid: 11,
                ppid: 10,
                comm: "ffmpeg".to_string(),
                ticks: 20,
            },
            ProcEntry {
                pid: 12,
                ppid: 10,
                comm: "WPEWebProcess".to_string(),
                ticks: 30,
            },
            ProcEntry {
                pid: 13,
                ppid: 10,
                comm: "WPENetworkProce".to_string(),
                ticks: 10,
            },
            ProcEntry {
                pid: 14,
                ppid: 12,
                comm: "ffmpeg".to_string(),
                ticks: 5,
            },
            ProcEntry {
                pid: 15,
                ppid: 10,
                comm: "pactl".to_string(),
                ticks: 2,
            },
            ProcEntry {
                pid: 16,
                ppid: 20,
                comm: "ffmpeg".to_string(),
                ticks: 99,
            },
        ];
        let descendants = collect_descendants(&table, 10);
        assert!(descendants.contains(&11));
        assert!(descendants.contains(&12));
        assert!(descendants.contains(&13));
        assert!(descendants.contains(&14));
        assert!(descendants.contains(&15));
        assert!(!descendants.contains(&16));
        assert!(is_measured_child("ffmpeg"));
        assert!(is_measured_child("WPEWebProcess"));
        assert!(is_measured_child("WPENetworkProce"));
        assert!(is_measured_child("WebKitWebProces"));
        assert!(!is_measured_child("pactl"));
        assert!(!is_measured_child("camerino"));
    }

    #[test]
    fn measured_process_pids_include_only_self_ffmpeg_and_browser_descendants() {
        let self_pid = std::process::id();
        let table = vec![
            ProcEntry {
                pid: self_pid,
                ppid: 1,
                comm: "camerino".to_string(),
                ticks: 50,
            },
            ProcEntry {
                pid: 11,
                ppid: self_pid,
                comm: "ffmpeg".to_string(),
                ticks: 20,
            },
            ProcEntry {
                pid: 12,
                ppid: self_pid,
                comm: "WPEWebProcess".to_string(),
                ticks: 30,
            },
            ProcEntry {
                pid: 13,
                ppid: 12,
                comm: "WPENetworkProce".to_string(),
                ticks: 10,
            },
            ProcEntry {
                pid: 14,
                ppid: self_pid,
                comm: "pactl".to_string(),
                ticks: 7,
            },
            ProcEntry {
                pid: 15,
                ppid: 999,
                comm: "ffmpeg".to_string(),
                ticks: 99,
            },
        ];
        let pids = measured_process_pids(&table);
        assert_eq!(pids, HashSet::from([self_pid, 11, 12, 13]));
    }

    #[test]
    fn scoped_gpu_percent_uses_newest_sample_per_target_and_clamps() {
        let targets = HashSet::from([1, 2]);
        let samples = [
            NvmlProcessUtilizationSample {
                pid: 1,
                time_stamp: 10,
                sm_util: 50,
                ..Default::default()
            },
            NvmlProcessUtilizationSample {
                pid: 1,
                time_stamp: 20,
                sm_util: 20,
                ..Default::default()
            },
            NvmlProcessUtilizationSample {
                pid: 2,
                time_stamp: 15,
                sm_util: 15,
                ..Default::default()
            },
            NvmlProcessUtilizationSample {
                pid: 3,
                time_stamp: 30,
                sm_util: 90,
                ..Default::default()
            },
        ];
        assert_eq!(scoped_gpu_percent(&samples, &targets), 35);

        let high = [
            NvmlProcessUtilizationSample {
                pid: 1,
                time_stamp: 1,
                sm_util: 80,
                ..Default::default()
            },
            NvmlProcessUtilizationSample {
                pid: 2,
                time_stamp: 1,
                sm_util: 80,
                ..Default::default()
            },
        ];
        assert_eq!(scoped_gpu_percent(&high, &targets), 100);
    }

    #[test]
    fn scoped_gpu_memory_dedupes_processes_and_sums_only_targets() {
        let targets = HashSet::from([1, 2, 3]);
        let mib = 1024 * 1024;
        let entries = [
            NvmlProcessInfo {
                pid: 1,
                used_gpu_memory: 80 * mib,
            },
            NvmlProcessInfo {
                pid: 1,
                used_gpu_memory: 70 * mib,
            },
            NvmlProcessInfo {
                pid: 2,
                used_gpu_memory: 20 * mib,
            },
            NvmlProcessInfo {
                pid: 3,
                used_gpu_memory: u64::MAX,
            },
            NvmlProcessInfo {
                pid: 4,
                used_gpu_memory: 500 * mib,
            },
        ];
        let bytes = scoped_gpu_memory_bytes(&entries, &targets);
        assert_eq!(bytes, 100 * mib);
        assert_eq!(gpu_bytes_to_mb(bytes), 100);
        assert_eq!(gpu_bytes_to_mb(3 * mib / 2), 2);
    }

    #[test]
    fn cpu_ticks_include_ffmpeg_and_browser_children_only() {
        let table = vec![
            ProcEntry {
                pid: std::process::id(),
                ppid: 1,
                comm: "camerino".to_string(),
                ticks: 50,
            },
            ProcEntry {
                pid: 11,
                ppid: std::process::id(),
                comm: "ffmpeg".to_string(),
                ticks: 20,
            },
            ProcEntry {
                pid: 12,
                ppid: std::process::id(),
                comm: "WPEWebProcess".to_string(),
                ticks: 30,
            },
            ProcEntry {
                pid: 13,
                ppid: 12,
                comm: "WPENetworkProce".to_string(),
                ticks: 10,
            },
            ProcEntry {
                pid: 14,
                ppid: std::process::id(),
                comm: "pactl".to_string(),
                ticks: 7,
            },
        ];
        assert_eq!(cpu_ticks_from_table(&table), Some(50 + 20 + 30 + 10));
    }

    #[test]
    fn cpu_meter_normalizes_to_total_machine() {
        let t0 = Instant::now();
        let mut meter = CpuMeter::new(100.0, 12.0);
        assert_eq!(meter.update(t0, 1000), None);
        let percent = meter.update(t0 + Duration::from_secs(1), 1100).unwrap();
        assert!((percent - (100.0 / 100.0 / 12.0 * 100.0)).abs() < 1e-9);
        meter.reset();
        assert_eq!(meter.update(t0 + Duration::from_secs(2), 1200), None);
    }

    #[test]
    fn system_sampler_reads_linux_proc_metrics() {
        let mut sampler = SystemSampler::new();
        let table = read_proc_table();
        assert!(cpu_ticks_from_table(&table).is_some());
        let snapshot = sampler.sample(Instant::now());
        assert!(snapshot.ram_mb.unwrap() > 0);
    }

    #[test]
    fn system_monitor_samples_in_background() {
        let monitor = SystemMonitor::start();
        monitor.set_active(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        loop {
            if let Some(snapshot) = monitor.latest() {
                assert!(snapshot.ram_mb.unwrap_or(0) > 0);
                break;
            }
            assert!(
                Instant::now() < deadline,
                "timed out waiting for background system sample"
            );
            thread::sleep(Duration::from_millis(10));
        }
    }
}
