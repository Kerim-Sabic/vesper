//! Native Windows screen sharing: Desktop Duplication (FFmpeg `ddagrab`) on
//! the GPU, a hardware H.264 encoder (NVENC, AMF or Quick Sync), then one QUIC
//! stream per access unit to the friend, who decodes with WebCodecs.
//!
//! * FFmpeg is the user's own installed `ffmpeg.exe`; Vesper never ships it.
//!   Path: `VESPER_FFMPEG` (absolute) or an absolute PATH entry, nothing relative.
//! * Nothing reaches the peer before the local browser confirms the exact
//!   capture it has just previewed (`preview` -> `confirm`).
//! * No B-frames, so decode order equals display order. IDR every second.
//! * Bounded everywhere: 4 frames in flight to the peer, 4 queued from the
//!   encoder, 8 MiB per frame. When the link cannot keep up, frames are
//!   dropped until the next IDR instead of queueing.
//! * `VESPER_GPU_TEST=1` switches every share to the synthetic `testsrc2`
//!   source, so a test can never capture a real display.
//! * A running capture is never re-opened behind the person's back: a display
//!   topology, scale or refresh change stops the share, and congestion is
//!   handled by dropping to IDR frames instead of restarting the encoder.
//!
//! Wire frame: [255,254] + 22-byte header + Annex B access unit.
//!   2 version (1)  3 flags (1 key, 2 end, 4 local preview)
//!   4..8 sequence u32 BE   8..16 microseconds since start u64 BE
//!   16..18 width u16   18..20 height u16   20 fps   21 pace level
//!   22..24 session u16
use anyhow::{Context, Result, anyhow, bail};
use axum::extract::ws::Message;
use bytes::Bytes;
use iroh::endpoint::Connection;
use serde_json::{Value, json};
use std::{
    collections::VecDeque,
    path::{Path, PathBuf},
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU8, AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, BufReader},
    process::{Child, Command},
    sync::{Semaphore, mpsc},
    time::{interval, timeout},
};

pub const MAGIC: [u8; 2] = [255, 254];
pub const HEADER: usize = 24;
pub const MAX_FRAME: usize = 8 * 1024 * 1024;
const IN_FLIGHT: usize = 4;
const QUEUE: usize = 4;
/// H.264 level 5.2: 36,864 macroblocks per frame, 2,073,600 per second.
const MAX_MBS: u64 = 36_864;
const MAX_MBS_PER_SEC: u64 = 2_073_600;
const FLAG_KEY: u8 = 1;
const FLAG_END: u8 = 2;
const FLAG_PREVIEW: u8 = 4;

// ------------------------------------------------------------------ ffmpeg

/// The FFmpeg to run: an explicit absolute `VESPER_FFMPEG`, else the first
/// `ffmpeg.exe` in an absolute PATH directory. Never the working directory.
pub fn ffmpeg_path() -> Option<PathBuf> {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    if let Some(p) = std::env::var_os("VESPER_FFMPEG") {
        let p = PathBuf::from(p);
        return (p.is_absolute()
            && p.is_file()
            && p.file_name().is_some_and(|f| f.eq_ignore_ascii_case(name)))
        .then_some(p);
    }
    std::env::split_paths(&std::env::var_os("PATH")?)
        .filter(|d| d.is_absolute())
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

fn command(ffmpeg: &Path) -> Command {
    let mut c = Command::new(ffmpeg);
    c.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .kill_on_drop(true);
    #[cfg(windows)]
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Engine {
    Nvidia,
    Amd,
    Intel,
}
impl Engine {
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "nvidia" => Some(Self::Nvidia),
            "amd" => Some(Self::Amd),
            "intel" => Some(Self::Intel),
            _ => None,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Self::Nvidia => "nvidia",
            Self::Amd => "amd",
            Self::Intel => "intel",
        }
    }
    fn codec(self) -> &'static str {
        match self {
            Self::Nvidia => "h264_nvenc",
            Self::Amd => "h264_amf",
            Self::Intel => "h264_qsv",
        }
    }
}

/// What this PC can do. Encoders are proven with a 3-frame synthetic encode.
pub async fn probe() -> Value {
    let Some(ffmpeg) = ffmpeg_path() else {
        return json!({"type":"gpu","kind":"probe","ffmpeg":null,"engines":{},"monitors":monitors(),
            "message":"FFmpeg was not found. Install FFmpeg and add it to PATH, or set VESPER_FFMPEG."});
    };
    let version = output(&ffmpeg, &["-hide_banner", "-version"]).await;
    let filters = output(&ffmpeg, &["-hide_banner", "-filters"]).await;
    let ddagrab = filters.contains(" ddagrab ");
    let mut engines = serde_json::Map::new();
    let mut copy = serde_json::Map::new();
    for e in [Engine::Nvidia, Engine::Amd, Engine::Intel] {
        let path = encoding_path(&ffmpeg, e).await;
        engines.insert(e.name().into(), json!(path.is_some() && ddagrab));
        copy.insert(e.name().into(), json!(path == Some(true)));
    }
    json!({"type":"gpu","kind":"probe","ffmpeg":ffmpeg.display().to_string(),
        "gpl":version.contains("--enable-gpl"),"ddagrab":ddagrab,"engines":engines,"copy":copy,
        "monitors":monitors(),"test":test_mode()})
}

async fn output(ffmpeg: &Path, args: &[&str]) -> String {
    let mut c = command(ffmpeg);
    c.args(args).stdout(Stdio::piped());
    match timeout(Duration::from_secs(8), c.output()).await {
        Ok(Ok(o)) => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => String::new(),
    }
}

/// Use the very same FFmpeg arguments and frame splitter as a real share.
/// The display GPU may differ from the encoder. In that case copy through
/// system memory and select the hardware encoder's adapter by PCI vendor.
async fn encodes(ffmpeg: &Path, engine: Engine, cpu_copy: bool) -> bool {
    let p = Plan {
        engine,
        monitor: 0,
        width: 256,
        height: 256,
        fps: 30,
        scale: false,
        cpu_copy,
        bitrate: 4_000_000,
        test: true,
    };
    let Ok(mut enc) = Encoder::spawn(ffmpeg, &p, p.bitrate) else {
        return false;
    };
    timeout(Duration::from_secs(5), async {
        let mut key = false;
        for _ in 0..3 {
            let Some(unit) = enc.units.recv().await else {
                return false;
            };
            key |= unit.key;
        }
        key
    })
    .await
    .unwrap_or(false)
}

async fn encoding_path(ffmpeg: &Path, e: Engine) -> Option<bool> {
    if encodes(ffmpeg, e, false).await {
        Some(false)
    } else if encodes(ffmpeg, e, true).await {
        Some(true)
    } else {
        None
    }
}

fn test_mode() -> bool {
    std::env::var("VESPER_GPU_TEST").is_ok_and(|v| v == "1")
}

// ---------------------------------------------------------------- monitors

#[derive(Clone, Debug, PartialEq)]
pub struct Monitor {
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub hz: u32,
    pub primary: bool,
    pub name: String,
}

pub fn monitor_list() -> Vec<Monitor> {
    #[cfg(windows)]
    {
        win::monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}
fn monitors() -> Value {
    Value::Array(
        monitor_list()
            .iter()
            .enumerate()
            .map(|(i, m)| json!({"index":i,"width":m.width,"height":m.height,"hz":m.hz,"primary":m.primary,"name":m.name}))
            .collect(),
    )
}

#[cfg(windows)]
mod win {
    use super::Monitor;
    use windows_sys::Win32::{
        Foundation::{LPARAM, RECT, TRUE},
        Graphics::Gdi::{
            DEVMODEW, ENUM_CURRENT_SETTINGS, EnumDisplayMonitors, EnumDisplaySettingsW,
            GetMonitorInfoW, HDC, HMONITOR, MONITORINFO, MONITORINFOEXW,
        },
    };
    unsafe extern "system" fn each(m: HMONITOR, _: HDC, _: *mut RECT, data: LPARAM) -> i32 {
        let list = unsafe { &mut *(data as *mut Vec<Monitor>) };
        let mut info: MONITORINFOEXW = unsafe { std::mem::zeroed() };
        info.monitorInfo.cbSize = size_of::<MONITORINFOEXW>() as u32;
        if unsafe { GetMonitorInfoW(m, &mut info as *mut _ as *mut MONITORINFO) } != 0 {
            let r = info.monitorInfo.rcMonitor;
            let mut mode: DEVMODEW = unsafe { std::mem::zeroed() };
            mode.dmSize = size_of::<DEVMODEW>() as u16;
            let hz = if unsafe {
                EnumDisplaySettingsW(info.szDevice.as_ptr(), ENUM_CURRENT_SETTINGS, &mut mode)
            } != 0
            {
                mode.dmDisplayFrequency
            } else {
                0
            };
            let len = info.szDevice.iter().position(|&c| c == 0).unwrap_or(32);
            list.push(Monitor {
                left: r.left,
                top: r.top,
                width: (r.right - r.left).max(0) as u32,
                height: (r.bottom - r.top).max(0) as u32,
                hz,
                primary: info.monitorInfo.dwFlags & 1 != 0,
                name: String::from_utf16_lossy(&info.szDevice[..len]),
            });
        }
        TRUE
    }
    pub fn monitors() -> Vec<Monitor> {
        let mut list: Vec<Monitor> = Vec::new();
        unsafe {
            EnumDisplayMonitors(
                std::ptr::null_mut(),
                std::ptr::null(),
                Some(each),
                &mut list as *mut _ as LPARAM,
            );
        }
        list
    }
}

// ------------------------------------------------------------------ config

#[derive(Clone, Debug, PartialEq)]
pub struct Plan {
    pub engine: Engine,
    pub monitor: u32,
    pub width: u32,
    pub height: u32,
    pub scale: bool,
    pub cpu_copy: bool,
    pub fps: u32,
    pub bitrate: u32,
    pub test: bool,
}

fn even(v: u32) -> u32 {
    v & !1
}

/// Validate a request from the local browser against the real monitor.
pub fn plan(cmd: &Value, monitors: &[Monitor], test: bool) -> Result<Plan> {
    let engine = Engine::parse(cmd["engine"].as_str().unwrap_or(""))
        .context("Choose an NVIDIA, AMD or Intel encoder.")?;
    if cmd["test"].as_bool() == Some(true) && !test {
        bail!("Synthetic source is only for tests.");
    }
    // Under VESPER_GPU_TEST=1 every share is synthetic: no display is captured.
    let synthetic = test;
    let monitor = cmd["monitor"]
        .as_u64()
        .filter(|&m| m < 16)
        .context("Choose a monitor.")? as u32;
    let (nw, nh, hz) = if synthetic {
        (3840, 2160, 120)
    } else {
        let m = monitors
            .get(monitor as usize)
            .context("That monitor is not connected.")?;
        (m.width, m.height, m.hz)
    };
    if nw < 64 || nh < 64 {
        bail!("That monitor reports no size.");
    }
    let fps: u32 = match &cmd["rate"] {
        Value::String(s) => s.parse().ok(),
        Value::Number(n) => n.as_u64().map(|v| v as u32),
        _ => None,
    }
    .filter(|f| (1..=240).contains(f))
    .context("Choose a frame rate.")?;
    let fps = if hz >= 24 { fps.min(hz.max(30)) } else { fps };
    let cap = match cmd["resolution"].as_str().unwrap_or("source") {
        "source" => None,
        "4k" => Some((3840, 2160)),
        "1440" => Some((2560, 1440)),
        "1080" => Some((1920, 1080)),
        "720" => Some((1280, 720)),
        _ => bail!("Choose a resolution."),
    };
    let (mut w, mut h) = (nw, nh);
    if let Some((cw, ch)) = cap {
        let k = (cw as f64 / nw as f64).min(ch as f64 / nh as f64).min(1.0);
        w = (nw as f64 * k).round() as u32;
        h = (nh as f64 * k).round() as u32;
    }
    // Largest H.264 level 5.2 picture.
    let mbs = |w: u32, h: u32| (w as u64).div_ceil(16) * (h as u64).div_ceil(16);
    if mbs(w, h) > MAX_MBS {
        let k = (MAX_MBS as f64 / mbs(w, h) as f64).sqrt() * 0.99;
        w = (w as f64 * k) as u32;
        h = (h as f64 * k) as u32;
    }
    let (w, h) = (even(w), even(h));
    let fps = fps.min((MAX_MBS_PER_SEC / mbs(w, h)) as u32).max(1);
    // Generate directly at the requested size in throughput tests. The
    // scaling test uploads a full 3840x2160 pattern onto a D3D11 surface.
    let scale =
        (w, h) != (even(nw), even(nh)) && (!synthetic || cmd["testScale"].as_bool() == Some(true));
    let bitrate = ((w as u64 * h as u64 * fps as u64) as f64 * 0.08).clamp(4e6, 80e6) as u32;
    Ok(Plan {
        engine,
        monitor,
        width: w,
        height: h,
        scale,
        cpu_copy: false,
        fps,
        bitrate,
        test: synthetic,
    })
}

/// FFmpeg arguments for one encoder run. Output is Annex B on stdout.
pub fn args(p: &Plan, bitrate: u32) -> Vec<String> {
    let mut a: Vec<String> = ["-hide_banner", "-loglevel", "error", "-nostdin"]
        .map(String::from)
        .to_vec();
    let qsv = p.engine == Engine::Intel;
    let mut vf = Vec::new();
    if p.test {
        a.extend(["-init_hw_device", "d3d11va=d3d", "-filter_hw_device", "d3d"].map(String::from));
    }
    if p.cpu_copy {
        let vendor = match p.engine {
            Engine::Amd => "0x1002",
            Engine::Intel => "0x8086",
            Engine::Nvidia => "0x10de",
        };
        a.extend([
            "-init_hw_device".into(),
            format!("d3d11va=encode:,vendor_id={vendor}"),
        ]);
    }
    if p.test {
        a.extend(
            [
                "-readrate",
                "1",
                "-readrate_initial_burst",
                "0",
                "-readrate_catchup",
                "1",
                "-f",
                "lavfi",
                "-i",
            ]
            .map(String::from),
        );
        let (width, height) = if p.scale {
            (3840, 2160)
        } else {
            (p.width, p.height)
        };
        a.push(format!("testsrc2=size={width}x{height}:rate={}", p.fps));
        vf.push("format=bgra,hwupload".to_string());
    } else {
        a.extend(["-f", "lavfi", "-i"].map(String::from));
        a.push(format!(
            "ddagrab=output_idx={}:framerate={}:draw_mouse=1:dup_frames=1",
            p.monitor, p.fps
        ));
    }
    if p.cpu_copy {
        vf.push("hwdownload,format=bgra".into());
        if p.scale {
            vf.push(format!("scale={}:{}:flags=bicubic", p.width, p.height));
        }
        vf.push("format=nv12".into());
    } else if qsv {
        vf.push("hwmap=derive_device=qsv,format=qsv".into());
        if p.scale {
            vf.push(format!("scale_qsv=w={}:h={}", p.width, p.height));
        }
    } else if p.scale {
        vf.push(format!(
            "scale_d3d11=width={}:height={}:format=nv12",
            p.width, p.height
        ));
    }
    if !vf.is_empty() {
        a.push("-vf".into());
        a.push(vf.join(","));
    }
    let b = bitrate.to_string();
    let buf = (bitrate / p.fps.max(1) * 2).to_string();
    let gop = p.fps.to_string(); // one IDR per second
    a.extend(
        [
            "-an",
            "-c:v",
            p.engine.codec(),
            "-bf",
            "0",
            "-g",
            &gop,
            "-b:v",
            &b,
            "-maxrate",
            &b,
            "-bufsize",
            &buf,
        ]
        .map(String::from),
    );
    match p.engine {
        Engine::Nvidia => a.extend(
            [
                "-preset",
                "p1",
                "-tune",
                "ull",
                "-zerolatency",
                "1",
                "-delay",
                "0",
                "-rc",
                "cbr",
                "-forced-idr",
                "1",
                "-aud",
                "1",
                "-profile:v",
                "high",
            ]
            .map(String::from),
        ),
        Engine::Amd => a.extend(
            [
                "-usage",
                "ultralowlatency",
                "-quality",
                "speed",
                "-rc",
                "cbr",
                "-aud",
                "1",
                "-profile:v",
                "high",
            ]
            .map(String::from),
        ),
        Engine::Intel => a.extend(
            [
                "-preset",
                "veryfast",
                "-async_depth",
                "1",
                "-look_ahead",
                "0",
                "-aud",
                "1",
                "-profile:v",
                "high",
            ]
            .map(String::from),
        ),
    }
    // AMF ultra-low-latency can ignore -g. Force independently decodable
    // pictures so confirmation or loss never waits for a missing first IDR.
    if p.engine != Engine::Nvidia {
        a.extend([
            "-force_key_frames".into(),
            format!("expr:gte(n,n_forced*{gop})"),
            "-forced_idr".into(),
            "1".into(),
        ]);
    }
    if p.engine == Engine::Amd {
        a.extend(["-header_spacing".into(), gop]);
    }
    a.extend(["-flush_packets", "1", "-f", "h264", "-"].map(String::from));
    a
}

// ------------------------------------------------------- access unit split

#[derive(Debug)]
pub struct Unit {
    pub data: Vec<u8>,
    pub key: bool,
}

/// Splits an Annex B byte stream into access units (one coded picture each).
#[derive(Default)]
pub struct Splitter {
    buf: Vec<u8>,
    au: Vec<u8>,
    vcl: bool,
    key: bool,
}

fn start_code(b: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i + 3 <= b.len() {
        if b[i] == 0 && b[i + 1] == 0 && b[i + 2] == 1 {
            let s = if i > from && b[i - 1] == 0 { i - 1 } else { i };
            return Some((s, i + 3));
        }
        i += 1;
    }
    None
}

impl Splitter {
    pub fn push(&mut self, data: &[u8], out: &mut Vec<Unit>) {
        self.buf.extend_from_slice(data);
        loop {
            let Some((s, e)) = start_code(&self.buf, 0) else {
                // Keep a possible partial start code; drop garbage otherwise.
                let keep = self.buf.len().min(3);
                self.buf.drain(..self.buf.len() - keep);
                return;
            };
            if s > 0 {
                self.buf.drain(..s);
                continue;
            }
            let Some((next, _)) = start_code(&self.buf, e) else {
                if self.buf.len() > MAX_FRAME * 2 {
                    self.buf.clear(); // corrupt stream, resynchronise
                }
                return;
            };
            let nal: Vec<u8> = self.buf.drain(..next).collect();
            self.nal(nal, e, out);
        }
    }
    pub fn finish(&mut self, out: &mut Vec<Unit>) {
        if let Some((_, e)) = start_code(&self.buf, 0) {
            let nal = std::mem::take(&mut self.buf);
            self.nal(nal, e, out);
        }
        self.emit(out);
    }
    fn nal(&mut self, nal: Vec<u8>, payload: usize, out: &mut Vec<Unit>) {
        let Some(&head) = nal.get(payload) else {
            return;
        };
        let kind = head & 0x1f;
        let vcl = kind == 1 || kind == 5;
        let first_slice = vcl && nal.get(payload + 1).is_some_and(|b| b & 0x80 != 0);
        if self.vcl && (matches!(kind, 6..=9) || first_slice) {
            self.emit(out);
        }
        self.au.extend_from_slice(&nal);
        if vcl {
            self.vcl = true;
            self.key |= kind == 5;
        }
    }
    fn emit(&mut self, out: &mut Vec<Unit>) {
        if self.vcl {
            out.push(Unit {
                data: std::mem::take(&mut self.au),
                key: self.key,
            });
        } else {
            self.au.clear();
        }
        self.vcl = false;
        self.key = false;
    }
}

pub fn frame(
    flags: u8,
    seq: u32,
    micros: u64,
    p: &Plan,
    level: u8,
    session: u16,
    au: &[u8],
) -> Vec<u8> {
    let mut b = Vec::with_capacity(HEADER + au.len());
    b.extend_from_slice(&MAGIC);
    b.push(1);
    b.push(flags);
    b.extend_from_slice(&seq.to_be_bytes());
    b.extend_from_slice(&micros.to_be_bytes());
    b.extend_from_slice(&(p.width.min(65535) as u16).to_be_bytes());
    b.extend_from_slice(&(p.height.min(65535) as u16).to_be_bytes());
    b.push(p.fps.min(255) as u8);
    b.push(level);
    b.extend_from_slice(&session.to_be_bytes());
    b.extend_from_slice(au);
    b
}

// ----------------------------------------------------------------- encoder

pub struct Encoder {
    _child: Child,
    pub units: mpsc::Receiver<Unit>,
    errors: Arc<Mutex<VecDeque<String>>>,
    pub started: Instant,
}

impl Encoder {
    pub fn spawn(ffmpeg: &Path, p: &Plan, bitrate: u32) -> Result<Self> {
        let mut c = command(ffmpeg);
        c.args(args(p, bitrate))
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = c.spawn().context("FFmpeg could not start")?;
        let mut stdout = child.stdout.take().context("no encoder output")?;
        let stderr = child.stderr.take().context("no encoder log")?;
        let errors = Arc::new(Mutex::new(VecDeque::new()));
        let log = errors.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                let mut q = log.lock().unwrap();
                if q.len() == 8 {
                    q.pop_front();
                }
                q.push_back(line.chars().take(300).collect());
            }
        });
        let (tx, units) = mpsc::channel(QUEUE);
        tokio::spawn(async move {
            let mut split = Splitter::default();
            let mut chunk = vec![0u8; 256 * 1024];
            let mut out = Vec::new();
            loop {
                let n = match stdout.read(&mut chunk).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) => n,
                };
                split.push(&chunk[..n], &mut out);
                for u in out.drain(..) {
                    // Bounded: a full queue holds the encoder back instead of growing.
                    if tx.send(u).await.is_err() {
                        return;
                    }
                }
            }
            split.finish(&mut out);
            for u in out {
                let _ = tx.send(u).await;
            }
        });
        Ok(Self {
            _child: child,
            units,
            errors,
            started: Instant::now(),
        })
    }
    pub fn error(&self) -> String {
        let q = self.errors.lock().unwrap();
        q.iter()
            .rev()
            .find(|l| !l.trim().is_empty())
            .cloned()
            .unwrap_or_else(|| "The encoder stopped.".into())
    }
}

// --------------------------------------------------------------- the share

#[derive(PartialEq, Clone, Copy)]
enum Phase {
    Idle,
    Preview,
    Live,
}

#[derive(Default)]
struct Stats {
    frames: u64,
    bytes: u64,
    sent: u64,
    dropped: u64,
    keys: u64,
    failed: u64,
    restarts: u64,
    window_frames: u64,
    window_bytes: u64,
}

fn status(kind: &str, mut extra: Value) -> Message {
    extra["type"] = json!("gpu");
    extra["kind"] = json!(kind);
    Message::Text(extra.to_string().into())
}

/// Bitrate for a new preview at the call's current congestion level.
const LEVEL_SCALE: [f64; 4] = [1.0, 0.8, 0.5, 0.25];

pub async fn run(
    c: &Connection,
    mut commands: mpsc::Receiver<Value>,
    out: &mpsc::Sender<Message>,
    pace: &AtomicU8,
) -> Result<()> {
    let slots = Arc::new(Semaphore::new(IN_FLIGHT));
    let in_flight = Arc::new(AtomicUsize::new(0));
    let failures = Arc::new(AtomicUsize::new(0));
    let mut phase = Phase::Idle;
    let mut copies = Value::Null;
    let mut enc: Option<Encoder> = None;
    let mut plan: Option<Plan> = None;
    let mut bitrate = 0u32;
    let mut session = 0u16;
    let mut seq = 0u32;
    let mut need_key = true;
    let mut st = Stats::default();
    let mut fell_back = false;
    let mut displays: Vec<Monitor> = Vec::new();
    let mut tick = interval(Duration::from_secs(1));
    let ffmpeg = ffmpeg_path();

    loop {
        tokio::select! {
            cmd = commands.recv() => {
                let Some(cmd) = cmd else { break };
                match cmd["op"].as_str().unwrap_or("") {
                    "probe" => {
                        let info = probe().await;
                        copies = info["copy"].clone();
                        let _ = out.send(Message::Text(info.to_string().into())).await;
                    }
                    "preview" => {
                        if phase == Phase::Live { end(c, plan.as_ref(), seq, session).await; }
                        enc = None;
                        phase = Phase::Idle;
                        let made = ffmpeg.clone().ok_or_else(|| anyhow!("FFmpeg was not found."))
                            .and_then(|f| { let p = plan_from(&cmd)?; Ok((f, p)) })
                            .and_then(|(f, mut p)| {
                                p.cpu_copy = copies[p.engine.name()].as_bool().unwrap_or(false);
                                p.bitrate = (p.bitrate as f64 * LEVEL_SCALE[pace.load(Ordering::Relaxed).min(3) as usize]) as u32;
                                let e = Encoder::spawn(&f, &p, p.bitrate)?;
                                Ok((p, e))
                            });
                        match made {
                            Ok((p, e)) => {
                                session = session.wrapping_add(1).max(1);
                                bitrate = p.bitrate;
                                st = Stats::default();
                                seq = 0;
                                need_key = true;
                                fell_back = false;
                                displays = if p.test { Vec::new() } else { monitor_list() };
                                let _ = out.send(status("preview", json!({"session":session,"engine":p.engine.name(),"monitor":p.monitor,
                                    "width":p.width,"height":p.height,"fps":p.fps,"bitrate":bitrate,"test":p.test,
                                    "note":if p.cpu_copy {"Frames pass through system memory to the encoder."} else {""}}))).await;
                                plan = Some(p);
                                enc = Some(e);
                                phase = Phase::Preview;
                            }
                            Err(e) => { let _ = out.send(status("error", json!({"message":e.to_string()}))).await; }
                        }
                    }
                    "confirm" => {
                        if phase == Phase::Preview && cmd["session"].as_u64() == Some(session as u64) {
                            if !displays.is_empty() && monitor_list() != displays {
                                enc = None;
                                phase = Phase::Idle;
                                displays.clear();
                                let _ = out.send(status("stopped", json!({"reason":"displays",
                                    "message":"Your display setup changed. Pick a display again to preview it."}))).await;
                                continue;
                            }
                            phase = Phase::Live;
                            need_key = true;
                            let _ = out.send(status("live", json!({"session":session}))).await;
                        }
                    }
                    "stop" => {
                        if phase == Phase::Live { end(c, plan.as_ref(), seq, session).await; }
                        enc = None;
                        phase = Phase::Idle;
                        let _ = out.send(status("stopped", json!({"reason":"stopped"}))).await;
                    }
                    _ => {}
                }
            }
            unit = async { match enc.as_mut() { Some(e) => e.units.recv().await, None => std::future::pending().await } } => {
                let Some(unit) = unit else {
                    // Encoder exited. Retry a failed GPU scaler once at the original requested dimensions.
                    let (message, early) = enc.as_ref().map(|e| (e.error(), e.started.elapsed() < Duration::from_secs(4))).unwrap_or_default();
                    enc = None;
                    if let (Some(p), Some(f)) = (plan.as_mut(), ffmpeg.as_ref()) {
                        // Only while previewing, and as a new preview the person must confirm again.
                        if phase == Phase::Preview && early && p.scale && !p.cpu_copy && !fell_back && (p.test || monitor_list() == displays) {
                            fell_back = true;
                            p.cpu_copy = true;
                            if let Ok(e) = Encoder::spawn(f, p, bitrate) {
                                enc = Some(e);
                                st.restarts += 1;
                                session = session.wrapping_add(1).max(1);
                                seq = 0;
                                let _ = out.send(status("preview", json!({"session":session,"engine":p.engine.name(),"monitor":p.monitor,
                                    "width":p.width,"height":p.height,"fps":p.fps,"bitrate":bitrate,"test":p.test,
                                    "note":"CPU resizing with GPU encoding. Check this new preview before sharing."}))).await;
                                continue;
                            }
                        }
                    }
                    if phase == Phase::Live { end(c, plan.as_ref(), seq, session).await; }
                    phase = Phase::Idle;
                    let _ = out.send(status("error", json!({"message":message}))).await;
                    continue;
                };
                let Some(p) = plan.as_ref() else { continue };
                st.frames += 1;
                st.window_frames += 1;
                st.bytes += unit.data.len() as u64;
                st.window_bytes += unit.data.len() as u64;
                if unit.key { st.keys += 1; }
                let flags = if unit.key { FLAG_KEY } else { 0 };
                let micros = enc.as_ref().map(|e| e.started.elapsed().as_micros() as u64).unwrap_or(0);
                let level = pace.load(Ordering::Relaxed).min(3);
                if HEADER + unit.data.len() > MAX_FRAME {
                    st.dropped += 1;
                    need_key = true;
                    continue;
                }
                match phase {
                    Phase::Preview => {
                        let bytes = frame(flags | FLAG_PREVIEW, seq, micros, p, level, session, &unit.data);
                        seq = seq.wrapping_add(1);
                        // Local preview only: never wait for the page.
                        if out.try_send(Message::Binary(Bytes::from(bytes))).is_err() { st.dropped += 1; }
                    }
                    Phase::Live => {
                        if need_key && !unit.key { st.dropped += 1; continue; }
                        // Severe congestion: send only the once-a-second IDR frames.
                        if level >= 3 && !unit.key { st.dropped += 1; need_key = true; continue; }
                        let Ok(permit) = slots.clone().try_acquire_owned() else {
                            // The link is behind: skip to the next IDR instead of queueing.
                            st.dropped += 1;
                            need_key = true;
                            continue;
                        };
                        need_key = false;
                        let bytes = frame(flags, seq, micros, p, level, session, &unit.data);
                        seq = seq.wrapping_add(1);
                        st.sent += 1;
                        let conn = c.clone();
                        let (fl, fa) = (in_flight.clone(), failures.clone());
                        fl.fetch_add(1, Ordering::Relaxed);
                        tokio::spawn(async move {
                            let ok = send_frame(&conn, &bytes).await.is_ok();
                            if !ok { fa.fetch_add(1, Ordering::Relaxed); }
                            fl.fetch_sub(1, Ordering::Relaxed);
                            drop(permit);
                        });
                    }
                    Phase::Idle => {}
                }
            }
            _ = tick.tick() => {
                if phase == Phase::Idle { continue; }
                let level = pace.load(Ordering::Relaxed).min(3) as usize;
                st.failed = failures.load(Ordering::Relaxed) as u64;
                let _ = out.try_send(status("stats", json!({"session":session,"phase":if phase==Phase::Live {"live"} else {"preview"},
                    "fps":st.window_frames,"mbps":(st.window_bytes as f64*8.0/1e6*100.0).round()/100.0,"frames":st.frames,
                    "sent":st.sent,"dropped":st.dropped,"failed":st.failed,"keyframes":st.keys,"inflight":in_flight.load(Ordering::Relaxed),
                    "restarts":st.restarts,"level":level,"bitrate":bitrate,"keyframesOnly":phase==Phase::Live && level>=3,
                    "width":plan.as_ref().map(|p|p.width),"height":plan.as_ref().map(|p|p.height)})));
                st.window_frames = 0;
                st.window_bytes = 0;
                // The display setup changed: what is captured may no longer be what
                // was confirmed. Stop rather than re-open anything.
                if !displays.is_empty() && monitor_list() != displays {
                    if phase == Phase::Live { end(c, plan.as_ref(), seq, session).await; }
                    enc = None;
                    phase = Phase::Idle;
                    displays.clear();
                    let _ = out.send(status("stopped", json!({"reason":"displays",
                        "message":"Your display setup changed, so screen sharing stopped. Share again to pick the display."}))).await;
                }
            }
            _ = c.closed() => break,
        }
    }
    if phase == Phase::Live {
        end(c, plan.as_ref(), seq, session).await;
    }
    Ok(())
}

fn plan_from(cmd: &Value) -> Result<Plan> {
    plan(cmd, &monitor_list(), test_mode())
}

async fn send_frame(c: &Connection, bytes: &[u8]) -> Result<()> {
    let (mut tx, rx) = c.open_bi().await?;
    drop(rx);
    timeout(Duration::from_secs(3), tx.write_all(bytes)).await??;
    tx.finish()?;
    Ok(())
}

/// Tell the viewer the share ended (header only, flag END).
async fn end(c: &Connection, p: Option<&Plan>, seq: u32, session: u16) {
    if let Some(p) = p {
        let _ = timeout(
            Duration::from_secs(2),
            send_frame(c, &frame(FLAG_END, seq, 0, p, 0, session, &[])),
        )
        .await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn nal(kind: u8, first: bool, body: usize) -> Vec<u8> {
        let mut v = vec![0, 0, 0, 1, 0x60 | kind];
        v.push(if first { 0x88 } else { 0x08 });
        v.extend(std::iter::repeat_n(0x55, body));
        v
    }

    #[test]
    fn splits_access_units_on_aud_and_new_pictures() {
        let mut s = Vec::new();
        for (i, key) in [true, false, false].into_iter().enumerate() {
            s.extend(nal(9, true, 1));
            if key {
                s.extend(nal(7, true, 8));
                s.extend(nal(8, true, 3));
            }
            s.extend(nal(if key { 5 } else { 1 }, true, 40 + i));
            s.extend(nal(if key { 5 } else { 1 }, false, 10)); // second slice, same picture
        }
        // no AUD: a new picture is still detected by first_mb_in_slice == 0
        s.extend(nal(1, true, 7));
        let mut out = Vec::new();
        let mut sp = Splitter::default();
        for chunk in s.chunks(5) {
            sp.push(chunk, &mut out);
        }
        sp.finish(&mut out);
        assert_eq!(out.len(), 4);
        assert!(out[0].key && !out[1].key && !out[2].key && !out[3].key);
        assert_eq!(out[0].data[4] & 0x1f, 9);
        assert_eq!(out.iter().map(|u| u.data.len()).sum::<usize>(), s.len());
    }

    #[test]
    fn resyncs_after_garbage() {
        let mut sp = Splitter::default();
        let mut out = Vec::new();
        sp.push(&[7, 7, 7, 7], &mut out);
        let mut s = nal(5, true, 3);
        s.extend(nal(1, true, 3));
        sp.push(&s, &mut out);
        sp.finish(&mut out);
        assert_eq!(out.len(), 2);
    }

    fn mon(w: u32, h: u32, hz: u32) -> Vec<Monitor> {
        vec![Monitor {
            left: 0,
            top: 0,
            width: w,
            height: h,
            hz,
            primary: true,
            name: "x".into(),
        }]
    }

    #[test]
    fn plans_are_validated_and_capped() {
        let p = plan(
            &json!({"engine":"nvidia","monitor":0,"rate":"60","resolution":"source"}),
            &mon(3840, 2160, 60),
            false,
        )
        .unwrap();
        assert_eq!((p.width, p.height, p.fps, p.scale), (3840, 2160, 60, false));
        let p = plan(
            &json!({"engine":"nvidia","monitor":0,"rate":"120","resolution":"source"}),
            &mon(2560, 1440, 144),
            false,
        )
        .unwrap();
        assert_eq!((p.width, p.height, p.fps), (2560, 1440, 120));
        // 4K cannot run at 120 within H.264 level 5.2
        let p = plan(
            &json!({"engine":"amd","monitor":0,"rate":"120","resolution":"source"}),
            &mon(3840, 2160, 144),
            false,
        )
        .unwrap();
        assert_eq!(p.fps, 64);
        // 5K is scaled into the level's largest picture
        let p = plan(
            &json!({"engine":"amd","monitor":0,"rate":"60","resolution":"source"}),
            &mon(5120, 2880, 60),
            false,
        )
        .unwrap();
        assert!(p.scale && p.width <= 4096 && p.width.is_multiple_of(2));
        // the monitor's refresh rate caps the frame rate
        let p = plan(
            &json!({"engine":"nvidia","monitor":0,"rate":"120","resolution":"1080"}),
            &mon(3840, 2160, 60),
            false,
        )
        .unwrap();
        assert_eq!((p.width, p.height, p.fps, p.scale), (1920, 1080, 60, true));
        for bad in [
            json!({"engine":"x","monitor":0,"rate":"60"}),
            json!({"engine":"nvidia","monitor":3,"rate":"60"}),
            json!({"engine":"nvidia","monitor":0,"rate":"0"}),
            json!({"engine":"nvidia","monitor":0,"rate":"999"}),
            json!({"engine":"nvidia","monitor":0,"rate":"60","resolution":"8k"}),
            json!({"engine":"nvidia","monitor":0,"rate":"60","test":true}),
        ] {
            assert!(plan(&bad, &mon(1920, 1080, 60), false).is_err(), "{bad}");
        }
    }

    #[test]
    fn test_mode_is_always_synthetic() {
        let p = plan(
            &json!({"engine":"nvidia","monitor":0,"rate":"60"}),
            &[],
            true,
        )
        .unwrap();
        assert!(p.test, "no display capture under VESPER_GPU_TEST=1");
        assert!(
            args(&p, p.bitrate)
                .iter()
                .any(|a| a.starts_with("testsrc2"))
        );
        assert!(!args(&p, p.bitrate).iter().any(|a| a.contains("ddagrab")));
        let a = args(&p, p.bitrate).join(" ");
        assert!(a.contains("-readrate 1 -readrate_initial_burst 0 -readrate_catchup 1"));
    }

    #[test]
    fn resize_fallback_keeps_resolution_and_hardware_encoding() {
        let mut p = plan(
            &json!({"engine":"nvidia","monitor":0,"rate":60,"resolution":"720","testScale":true}),
            &[],
            true,
        )
        .unwrap();
        let first = args(&p, p.bitrate).join(" ");
        assert!(first.contains("testsrc2=size=3840x2160"));
        assert!(first.contains("scale_d3d11=width=1280:height=720"));
        p.cpu_copy = true;
        let retry = args(&p, p.bitrate).join(" ");
        assert!(retry.contains("scale=1280:720:flags=bicubic"));
        assert!(retry.contains("h264_nvenc"));
        assert!(!retry.contains("ddagrab"));
    }

    #[test]
    fn cross_adapter_encoder_uses_hardware_and_periodic_keyframes() {
        for (name, vendor, codec) in [
            ("amd", "0x1002", "h264_amf"),
            ("intel", "0x8086", "h264_qsv"),
        ] {
            let mut p = plan(
                &json!({"engine":name,"monitor":0,"rate":60}),
                &mon(1920, 1080, 60),
                false,
            )
            .unwrap();
            p.cpu_copy = true;
            let line = args(&p, p.bitrate).join(" ");
            assert!(line.contains(&format!("vendor_id={vendor}")));
            assert!(line.contains("ddagrab=output_idx=0"));
            assert!(line.contains("hwdownload,format=bgra,format=nv12"));
            assert!(line.contains(codec));
            assert!(line.contains("-forced_idr 1"));
            assert!(line.contains("expr:gte(n,n_forced*60)"));
            assert!(!line.contains("testsrc2"));
        }
    }

    #[test]
    fn frames_carry_the_header() {
        let p = plan(
            &json!({"engine":"nvidia","monitor":0,"rate":"60"}),
            &mon(3840, 2160, 60),
            false,
        )
        .unwrap();
        let f = frame(FLAG_KEY, 7, 1234, &p, 2, 9, &[0, 0, 1, 9]);
        assert_eq!(&f[..4], &[255, 254, 1, 1]);
        assert_eq!(u32::from_be_bytes(f[4..8].try_into().unwrap()), 7);
        assert_eq!(u16::from_be_bytes(f[16..18].try_into().unwrap()), 3840);
        assert_eq!((f[20], f[21]), (60, 2));
        assert_eq!(f.len(), HEADER + 4);
    }

    #[test]
    fn ffmpeg_path_is_never_relative() {
        if let Some(p) = ffmpeg_path() {
            assert!(p.is_absolute());
        }
    }

    /// Real hardware encode of a synthetic source through the same arguments.
    #[tokio::test]
    #[ignore]
    async fn synthetic_hardware_encode() {
        let ffmpeg = ffmpeg_path().expect("ffmpeg");
        let mut exercised = 0;
        for (engine, w, h, fps) in [
            ("nvidia", 3840, 2160, 60),
            ("nvidia", 2560, 1440, 120),
            ("amd", 1920, 1080, 60),
            ("intel", 1920, 1080, 60),
        ] {
            let e = Engine::parse(engine).unwrap();
            let Some(cpu_copy) = encoding_path(&ffmpeg, e).await else {
                eprintln!("{engine}: unavailable");
                continue;
            };
            let p = Plan {
                engine: e,
                monitor: 0,
                width: w,
                height: h,
                scale: false,
                cpu_copy,
                fps,
                bitrate: 40_000_000,
                test: true,
            };
            let mut enc = Encoder::spawn(&ffmpeg, &p, p.bitrate).unwrap();
            let mut first = None;
            let (mut n, mut keys, mut bytes) = (0, 0, 0);
            // Startup can queue pictures while the device initializes. Use
            // the same six-second measurement window as native-call.cjs.
            let warmup = 2 * fps;
            let seconds = 8;
            while n < fps * seconds {
                let u = timeout(Duration::from_secs(5), enc.units.recv())
                    .await
                    .unwrap()
                    .unwrap_or_else(|| panic!("{}", enc.error()));
                n += 1;
                if n == warmup {
                    first = Some(Instant::now());
                }
                keys += u.key as u32;
                bytes += u.data.len();
            }
            // Steady rate after warm-up: neither slower nor faster than asked.
            let rate = (n - warmup) as f64 / first.unwrap().elapsed().as_secs_f64();
            eprintln!(
                "{engine} {w}x{h}@{fps}: {n} frames at {rate:.2} fps, {keys} IDR, {:.1} Mbps",
                bytes as f64 * 8.0 / 1e6 / seconds as f64
            );
            exercised += 1;
            assert!(keys >= seconds, "one IDR per second");
            assert!(
                (rate - fps as f64).abs() <= fps as f64 * 0.02,
                "real time: {rate:.2} fps for {fps}"
            );
        }
        assert!(exercised > 0, "no working hardware encoders");
    }
}
