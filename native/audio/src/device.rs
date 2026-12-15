//! Sound devices through cpal (WASAPI on Windows) and the thread that owns
//! them. The GUI thread only sends small commands and never blocks on audio.
//!
//! The microphone is opened in exactly one place, `Engine::start_mic`, which
//! runs only for `Voice::set_mic(_, true)`. The speaker stream never receives
//! microphone samples: there is no local loopback.

use crate::pipeline::{Downlink, Shared, Uplink};
use anyhow::{Context, Result, anyhow, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample, Stream, StreamConfig};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, SyncSender};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub enum Event {
    SetMic { input: Option<String>, enabled: bool, reply: SyncSender<Result<()>> },
    OutputFailed(u64, String),
    InputFailed(u64, String),
    Quit,
}

/// cpal reports some events through the error callback that leave the stream
/// running: a glitch, a refused thread priority, or the default device
/// changing (the stream follows it by itself). Only the rest end a stream.
fn fatal(error: &cpal::Error) -> bool {
    !matches!(
        error.kind(),
        cpal::ErrorKind::Xrun | cpal::ErrorKind::RealtimeDenied | cpal::ErrorKind::DeviceChanged
    )
}

fn name_of(device: &cpal::Device) -> Option<String> {
    device.description().ok().map(|d| d.name().to_string())
}

/// Names of the microphones and of the speakers, without opening any.
pub fn names() -> (Vec<String>, Vec<String>) {
    let host = cpal::default_host();
    let list = |devices: Option<Vec<cpal::Device>>| {
        let mut names: Vec<String> = Vec::new();
        for name in devices.unwrap_or_default().iter().filter_map(name_of) {
            if !names.contains(&name) {
                names.push(name);
            }
        }
        names
    };
    (
        list(host.input_devices().ok().map(Iterator::collect)),
        list(host.output_devices().ok().map(Iterator::collect)),
    )
}

/// Captured samples on their way from the device callback to the encoder.
struct Ring {
    data: Mutex<VecDeque<f32>>,
    wake: Condvar,
    stop: AtomicBool,
    limit: usize,
}

fn output_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    mut down: Downlink,
    events: Sender<Event>,
    generation: u64,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample + FromSample<f32>,
{
    let channels = config.channels.max(1) as usize;
    let mut mono: Vec<f32> = Vec::new();
    device.build_output_stream::<T, _, _>(
        config,
        move |data: &mut [T], _| {
            mono.resize(data.len() / channels, 0.0);
            down.render(&mut mono);
            for (frame, v) in data.chunks_mut(channels).zip(&mono) {
                for (channel, slot) in frame.iter_mut().enumerate() {
                    // Front left and right carry the voice, the rest stay silent.
                    *slot = if channel < 2 { T::from_sample(*v) } else { T::EQUILIBRIUM };
                }
            }
        },
        move |error| {
            if fatal(&error) {
                let _ = events.send(Event::OutputFailed(generation, error.to_string()));
            }
        },
        None,
    )
}

fn input_stream<T>(
    device: &cpal::Device,
    config: StreamConfig,
    ring: Arc<Ring>,
    events: Sender<Event>,
    generation: u64,
) -> Result<Stream, cpal::Error>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = config.channels.max(1) as usize;
    device.build_input_stream::<T, _, _>(
        config,
        move |data: &[T], _| {
            let Ok(mut queue) = ring.data.lock() else { return };
            for frame in data.chunks(channels) {
                let sum: f32 = frame.iter().map(|s| f32::from_sample(*s)).sum();
                queue.push_back(sum / frame.len() as f32);
            }
            // If the encoder stalls, keep the newest sound and bound the delay.
            let extra = queue.len().saturating_sub(ring.limit);
            queue.drain(..extra);
            drop(queue);
            ring.wake.notify_one();
        },
        move |error| {
            if fatal(&error) {
                let _ = events.send(Event::InputFailed(generation, error.to_string()));
            }
        },
        None,
    )
}

macro_rules! by_format {
    ($format:expr, $build:ident, $($arg:expr),*) => {
        match $format {
            SampleFormat::F32 => $build::<f32>($($arg),*),
            SampleFormat::I16 => $build::<i16>($($arg),*),
            SampleFormat::U16 => $build::<u16>($($arg),*),
            SampleFormat::I32 => $build::<i32>($($arg),*),
            SampleFormat::I8 => $build::<i8>($($arg),*),
            SampleFormat::U8 => $build::<u8>($($arg),*),
            SampleFormat::F64 => $build::<f64>($($arg),*),
            other => bail!("This device uses a sample format Vesper cannot use ({other})"),
        }
    };
}

struct Mic {
    _stream: Stream,
    ring: Arc<Ring>,
    worker: Option<JoinHandle<()>>,
}

impl Drop for Mic {
    fn drop(&mut self) {
        self.ring.stop.store(true, Ordering::Relaxed);
        self.ring.wake.notify_all();
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

pub struct Engine {
    shared: Arc<Shared>,
    send: tokio::sync::mpsc::Sender<Vec<u8>>,
    events: Sender<Event>,
    wanted_output: Option<String>,
    output: Option<Stream>,
    mic: Option<Mic>,
    output_generation: u64,
    mic_generation: u64,
    retry: Option<Instant>,
}

impl Engine {
    pub fn new(
        shared: Arc<Shared>,
        send: tokio::sync::mpsc::Sender<Vec<u8>>,
        events: Sender<Event>,
        output: Option<String>,
    ) -> Self {
        Self {
            shared,
            send,
            events,
            wanted_output: output,
            output: None,
            mic: None,
            output_generation: 0,
            mic_generation: 0,
            retry: None,
        }
    }

    fn open_output(&mut self) {
        self.output = None;
        self.output_generation += 1;
        let result = (|| -> Result<(Stream, Option<String>)> {
            let host = cpal::default_host();
            let mut note = None;
            let mut device = None;
            if let Some(wanted) = &self.wanted_output {
                device = host
                    .output_devices()
                    .ok()
                    .and_then(|mut all| all.find(|d| name_of(d).as_ref() == Some(wanted)));
                if device.is_none() {
                    note = Some(format!("Speakers \"{wanted}\" were not found. Using the default."));
                }
            }
            let device = device
                .or_else(|| host.default_output_device())
                .context("No speakers or headphones were found")?;
            let supported = device.default_output_config()?;
            let config = supported.config();
            let down = Downlink::new(self.shared.clone(), config.sample_rate);
            let events = self.events.clone();
            let generation = self.output_generation;
            let stream = by_format!(
                supported.sample_format(),
                output_stream,
                &device,
                config,
                down,
                events,
                generation
            )?;
            stream.play()?;
            Ok((stream, note))
        })();
        let mut slot = self.shared.output_error.lock().unwrap_or_else(|e| e.into_inner());
        match result {
            Ok((stream, note)) => {
                self.output = Some(stream);
                self.retry = None;
                *slot = note;
            }
            Err(error) => {
                self.shared.output_level.clear();
                self.retry = Some(Instant::now() + Duration::from_secs(2));
                *slot = Some(format!("Sound output is unavailable: {error}"));
            }
        }
    }

    fn stop_mic(&mut self) {
        self.mic = None; // closes the device, then joins the encoder thread
        self.shared.input_level.clear();
    }

    /// The only place a microphone is opened.
    fn start_mic(&mut self, input: Option<String>) -> Result<()> {
        self.stop_mic();
        self.mic_generation += 1;
        let host = cpal::default_host();
        let device = match &input {
            Some(wanted) => host
                .input_devices()?
                .find(|d| name_of(d).as_ref() == Some(wanted))
                .with_context(|| format!("Microphone \"{wanted}\" was not found"))?,
            None => host.default_input_device().context("No microphone was found")?,
        };
        let supported = device.default_input_config()?;
        let config = supported.config();
        let rate = config.sample_rate;
        let ring = Arc::new(Ring {
            data: Mutex::new(VecDeque::new()),
            wake: Condvar::new(),
            stop: AtomicBool::new(false),
            limit: rate as usize / 2,
        });
        let mut uplink = Uplink::new(self.shared.clone(), rate)?;
        let stream = by_format!(
            supported.sample_format(),
            input_stream,
            &device,
            config,
            ring.clone(),
            self.events.clone(),
            self.mic_generation
        )?;
        let (worker_ring, send) = (ring.clone(), self.send.clone());
        let worker = std::thread::Builder::new()
            .name("vesper-voice-encode".into())
            .spawn(move || {
                let mut block: Vec<f32> = Vec::new();
                loop {
                    {
                        let Ok(mut queue) = worker_ring.data.lock() else { return };
                        while queue.is_empty() {
                            if worker_ring.stop.load(Ordering::Relaxed) {
                                return;
                            }
                            queue = match worker_ring.wake.wait_timeout(queue, Duration::from_millis(100)) {
                                Ok((guard, _)) => guard,
                                Err(_) => return,
                            };
                        }
                        block.clear();
                        block.extend(queue.drain(..));
                    }
                    if worker_ring.stop.load(Ordering::Relaxed) {
                        return;
                    }
                    // A full queue means the network is behind: drop, never block.
                    uplink.push(&block, |packet| {
                        let _ = send.try_send(packet);
                    });
                }
            })?;
        let mic = Mic { _stream: stream, ring, worker: Some(worker) };
        mic._stream.play()?;
        self.mic = Some(mic);
        Ok(())
    }

    pub fn run(mut self, commands: Receiver<Event>, ready: SyncSender<()>) {
        self.open_output();
        let _ = ready.send(());
        loop {
            match commands.recv_timeout(Duration::from_millis(500)) {
                Ok(Event::SetMic { input, enabled, reply }) => {
                    let result = if enabled {
                        self.start_mic(input)
                    } else {
                        self.stop_mic();
                        Ok(())
                    };
                    if result.is_err() {
                        self.stop_mic();
                    }
                    let mut slot = self.shared.input_error.lock().unwrap_or_else(|e| e.into_inner());
                    *slot = result.as_ref().err().map(|e| format!("Microphone is unavailable: {e}"));
                    drop(slot);
                    // If the caller gave up waiting, it believes the microphone
                    // is off. Make that true.
                    if reply.send(result).is_err() {
                        self.stop_mic();
                    }
                }
                Ok(Event::OutputFailed(generation, error)) => {
                    if generation == self.output_generation && self.output.is_some() {
                        self.output = None;
                        self.shared.output_level.clear();
                        *self.shared.output_error.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(format!("Sound output stopped: {error}"));
                        self.retry = Some(Instant::now() + Duration::from_millis(300));
                    }
                }
                Ok(Event::InputFailed(generation, error)) => {
                    // The user switches the microphone back on; it never restarts itself.
                    if generation == self.mic_generation && self.mic.is_some() {
                        self.stop_mic();
                        *self.shared.input_error.lock().unwrap_or_else(|e| e.into_inner()) =
                            Some(format!("Microphone stopped: {error}"));
                    }
                }
                Ok(Event::Quit) | Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {}
            }
            if self.output.is_none() && self.retry.is_some_and(|at| Instant::now() >= at) {
                self.open_output();
            }
        }
        // Dropping the engine closes the microphone and the speakers.
        self.stop_mic();
        self.output = None;
    }
}

pub fn request_timeout() -> anyhow::Error {
    anyhow!("The sound system did not answer in time")
}
