//! Keep device callbacks and playout alive even if the UI is minimized,
//! resizing a window or inside a Windows file picker.
use crate::{
    net::{Action, Packet, Session},
    profile::Settings,
};
use std::thread;
use std::{
    sync::{Arc, Mutex, mpsc},
    time::Duration,
};
use vesper_audio::Voice;

pub enum Input {
    Mic(Option<String>, bool),
    Volume(f32),
    Listen(bool),
}
#[derive(Default)]
pub struct Status {
    pub mic: bool,
    pub input: f32,
    pub output: f32,
    pub issue: Option<String>,
    pub ready: bool,
}
pub struct Player {
    pub state: Arc<Mutex<Status>>,
    pub control: mpsc::Sender<Input>,
}
impl Player {
    pub fn start(s: &mut Session, p: &Settings) -> Self {
        let (control, commands) = mpsc::channel();
        let state = Arc::new(Mutex::new(Status::default()));
        let st = state.clone();
        let mut incoming = s.audio.take().expect("Single audio consumer");
        let tx = s.tx.clone();
        let sound = s.sound.clone();
        let output = p.output.clone();
        let volume = p.volume;
        thread::spawn(move || {
            let v = Voice::new(output.clone(), sound.clone());
            let mut voice = match v.or_else(|e| {
                if output.is_some() {
                    Voice::new(None, sound)
                } else {
                    Err(e)
                }
            }) {
                Ok(v) => v,
                Err(e) => {
                    st.lock().unwrap().issue =
                        Some(format!("Speaker unavailable. Check your output. {e}"));
                    return;
                }
            };
            voice.set_volume(volume);
            st.lock().unwrap().ready = true;
            let mut listen = true;
            let mut last = None;
            loop {
                match commands.recv_timeout(Duration::from_millis(4)) {
                    Ok(Input::Mic(device, on)) => {
                        let result = voice.set_mic(device, on);
                        let mut state = st.lock().unwrap();
                        state.mic = result.is_ok() && on;
                        if let Err(e) = result {
                            state.issue = Some(format!("Couldn’t access microphone. {e}"));
                            let _ = voice.set_mic(None, false);
                        }
                        let _ = tx.try_send(Action::Send(Packet::Mic(state.mic)));
                    }
                    Ok(Input::Volume(v)) => voice.set_volume(v),
                    Ok(Input::Listen(enabled)) => listen = enabled,
                    Err(mpsc::RecvTimeoutError::Timeout) => (),
                    Err(_) => return,
                }
                while let Ok(p) = incoming.try_recv() {
                    if listen {
                        voice.receive(p)
                    }
                }
                if incoming.is_closed() {
                    return;
                }
                let (input, output) = voice.levels();
                let mut state = st.lock().unwrap();
                state.input = input;
                state.output = output;
                if let Some(msg) = voice.error() {
                    if last.as_ref() != Some(&msg) {
                        state.issue = Some(msg.clone());
                        last = Some(msg);
                    }
                } else {
                    last = None;
                }
            }
        });
        Self { state, control }
    }
}
/// Private, local loopback of a short recorded sample. Recording ends before
/// playback starts. No network channel or disk handle is available here.
pub struct MicTest {
    pub meter: Arc<Mutex<(String, f32)>>,
    stop: mpsc::Sender<()>,
    task: Option<thread::JoinHandle<()>>,
}
impl MicTest {
    pub fn start(p: &Settings) -> Self {
        let (stop, done) = mpsc::channel();
        let meter = Arc::new(Mutex::new(("Opening microphone…".to_string(), 0.)));
        let status = meter.clone();
        let input = p.input.clone();
        let output = p.output.clone();
        let volume = p.volume;
        let task = thread::spawn(move || {
            let test = || -> anyhow::Result<()> {
                let (send, mut audio) = tokio::sync::mpsc::channel(220);
                let mut voice = Voice::new(output, send)?;
                voice.set_volume(volume);
                if done.try_recv().is_ok() {
                    return Ok(());
                }
                voice.set_mic(input, true)?;
                let now = std::time::Instant::now();
                let mut packets = vec![];
                let mut peak = 0f32;
                while now.elapsed() < Duration::from_secs(4) {
                    if done.recv_timeout(Duration::from_millis(15)).is_ok() {
                        return Ok(());
                    }
                    while let Ok(p) = audio.try_recv() {
                        packets.push(p);
                    }
                    let l = voice.levels().0;
                    peak = peak.max(l);
                    *status.lock().unwrap() = (
                        format!("Speak for {} s", 4 - now.elapsed().as_secs().min(4)),
                        l,
                    );
                }
                voice.set_mic(None, false)?;
                if let Some(e) = voice.error() {
                    anyhow::bail!("{e}")
                }
                if peak < 0.04 || packets.len() < 10 {
                    anyhow::bail!("No voice detected. Try another input.")
                }
                for p in packets {
                    if done.recv_timeout(Duration::from_millis(20)).is_ok() {
                        return Ok(());
                    }
                    voice.receive(p);
                    *status.lock().unwrap() = ("Playing your sample".into(), voice.levels().1);
                }
                let _ = done.recv_timeout(Duration::from_millis(200));
                Ok(())
            };
            let msg = match test() {
                Ok(()) => "Microphone test finished.".into(),
                Err(e) => format!("{e}"),
            };
            *status.lock().unwrap() = (msg, 0.);
        });
        Self {
            meter,
            stop,
            task: Some(task),
        }
    }
    pub fn finished(&self) -> bool {
        self.task.as_ref().is_none_or(|t| t.is_finished())
    }
}
impl Drop for MicTest {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(t) = self.task.take() {
            let _ = t.join();
        }
    }
}
