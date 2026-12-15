//! Native Windows capture for Vesper: displays through DXGI Desktop
//! Duplication and cameras through Media Foundation. No FFmpeg, no browser,
//! no extra DLLs: only system components.
//!
//! * `sources()` lists displays and cameras without opening any of them, so a
//!   camera light never turns on just because the list was shown.
//! * `start()` opens exactly one source on its own thread. Dropping the
//!   `Capture` stops it and releases the device.
//! * `latest()` hands over only the newest frame; older ones are overwritten,
//!   so memory stays bounded (one frame) whatever the consumer does.
//!
//! Source ids: `display:<adapter>:<output>` and `camera:<symbolic link>`.
use anyhow::{Result, bail};
use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread::JoinHandle,
    time::Duration,
};

pub mod convert;
#[cfg(windows)]
mod camera;
#[cfg(windows)]
mod display;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Source {
    pub id: String,
    pub name: String,
    pub camera: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

/// Highest frame rate a capture will deliver.
pub const MAX_FPS: u32 = 240;

/// What a capture thread shares with its owner.
#[derive(Default)]
pub(crate) struct Shared {
    latest: Mutex<Option<Frame>>,
    error: Mutex<Option<String>>,
    pub(crate) stop: AtomicBool,
}
impl Shared {
    pub(crate) fn publish(&self, f: Frame) {
        *self.latest.lock().unwrap() = Some(f);
    }
    pub(crate) fn fail(&self, e: impl std::fmt::Display) {
        *self.error.lock().unwrap() = Some(e.to_string());
    }
    pub(crate) fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }
}

/// A running capture. Drop it to stop.
pub struct Capture {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<()>>,
    done: mpsc::Receiver<()>,
}

impl Capture {
    /// The newest frame since the last call, if any. Takes it.
    pub fn latest(&self) -> Option<Frame> {
        self.shared.latest.lock().unwrap().take()
    }
    /// Why the capture stopped working, if it did.
    pub fn error(&self) -> Option<String> {
        self.shared.error.lock().unwrap().clone()
    }

    /// Run `work` on a capture thread; it must return when `stop` is set.
    pub(crate) fn spawn(name: &str, work: impl FnOnce(Arc<Shared>) + Send + 'static) -> Result<Self> {
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        let (tx, done) = mpsc::channel();
        let thread = std::thread::Builder::new().name(name.into()).spawn(move || {
            work(s);
            let _ = tx.send(());
        })?;
        Ok(Self { shared, thread: Some(thread), done })
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Relaxed);
        // The thread checks `stop` at least every 100 ms (displays) or once per
        // camera frame. A camera that hangs inside the driver must not freeze
        // the app: wait up to 3 s, then let the thread finish on its own.
        if self.done.recv_timeout(Duration::from_secs(3)).is_ok()
            && let Some(t) = self.thread.take()
        {
            let _ = t.join();
        }
    }
}

/// Displays and cameras. Opens nothing.
pub fn sources() -> Vec<Source> {
    #[cfg(windows)]
    {
        let mut list = display::sources();
        list.extend(camera::sources());
        list
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

/// Start capturing one source. `max_height` 0 means native size; `fps` is
/// clamped to 1..=240. Frames are RGBA, even-sized, never upscaled.
pub fn start(source_id: String, max_height: u32, fps: u32) -> Result<Capture> {
    let fps = fps.clamp(1, MAX_FPS);
    #[cfg(windows)]
    {
        if let Some(rest) = source_id.strip_prefix("display:") {
            let (a, o) = parse_display(rest)?;
            return display::start(a, o, max_height, fps);
        }
        if let Some(link) = source_id.strip_prefix("camera:") {
            if link.is_empty() || link.len() > 1024 || link.chars().any(|c| c.is_control()) {
                bail!("Unknown camera.");
            }
            return camera::start(link.to_string(), max_height, fps);
        }
        bail!("Unknown source.")
    }
    #[cfg(not(windows))]
    {
        let _ = (source_id, max_height, fps);
        bail!("Native capture needs Windows.")
    }
}

fn parse_display(rest: &str) -> Result<(u32, u32)> {
    let (a, o) = rest.split_once(':').ok_or_else(|| anyhow::anyhow!("Unknown display."))?;
    let (a, o): (u32, u32) = (a.parse()?, o.parse()?);
    if a > 15 || o > 15 {
        bail!("Unknown display.");
    }
    Ok((a, o))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Instant;

    #[test]
    fn ids_are_validated() {
        assert_eq!(parse_display("0:1").unwrap(), (0, 1));
        for bad in ["", "0", "x:1", "0:99", "-1:0", "0:1:2"] {
            assert!(parse_display(bad).is_err(), "{bad}");
        }
        for bad in ["", "screen:0", "display:", "display:9:99", "camera:", "camera:a\nb"] {
            assert!(start(bad.into(), 0, 30).is_err(), "{bad}");
        }
    }

    #[test]
    fn latest_hands_over_only_the_newest_frame() {
        let c = Capture::spawn("test", |s| {
            for i in 0..5u8 {
                s.publish(Frame { width: 2, height: 2, rgba: vec![i; 16] });
            }
            while !s.stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(c.latest().unwrap().rgba[0], 4, "older frames were overwritten");
        assert!(c.latest().is_none(), "a frame is handed over once");
        assert!(c.error().is_none());
    }

    #[test]
    fn drop_stops_the_thread_and_reports_errors() {
        let ran = Arc::new(AtomicBool::new(false));
        let r = ran.clone();
        let c = Capture::spawn("test", move |s| {
            s.fail("device lost");
            while !s.stopped() {
                std::thread::sleep(Duration::from_millis(5));
            }
            r.store(true, Ordering::Relaxed);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(20));
        assert_eq!(c.error().as_deref(), Some("device lost"));
        let t = Instant::now();
        drop(c);
        assert!(ran.load(Ordering::Relaxed), "thread finished before drop returned");
        assert!(t.elapsed() < Duration::from_secs(1));
    }

    #[test]
    fn a_hung_thread_cannot_freeze_drop() {
        let c = Capture::spawn("test", |_| std::thread::sleep(Duration::from_secs(6))).unwrap();
        let t = Instant::now();
        drop(c);
        let e = t.elapsed();
        assert!(e >= Duration::from_secs(3) && e < Duration::from_secs(4), "{e:?}");
    }
}
