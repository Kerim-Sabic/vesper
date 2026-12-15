//! Opt-in diagnostic. No devices, tray, real profile, internet transport or
//! arbitrary source files. Synthetic packets never reach the audio device.
use super::*;
use anyhow::Result;
use std::{fs, io::Write, path::Path};
pub struct Check {
    mode: String,
    pub size: [f32; 2],
    begin: Instant,
    step: usize,
    shot: bool,
    float: bool,
    frames: u32,
    played: u32,
    loud: f32,
    quiet: f32,
    received: u32,
    wrote: bool,
    transfer: bool,
    done: Option<Instant>,
    snapshot: bool,
}
pub fn options() -> Result<Option<Check>> {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some("--check-native") {
        return Ok(None);
    }
    let mode = args.next().unwrap_or_default();
    let size = match mode.as_str() {
        "dark" | "light" | "join" | "settings" => [1140., 740.],
        "small" | "small-dark" | "small-join" | "small-settings" => [440., 610.],
        "host" => [1050., 674.],
        "guest" => [914., 624.],
        _ => anyhow::bail!("Unknown check"),
    };
    Ok(Some(Check {
        mode,
        size,
        begin: Instant::now(),
        step: 0,
        shot: false,
        float: false,
        frames: 0,
        played: 0,
        loud: 0.,
        quiet: 0.,
        received: 0,
        wrote: false,
        transfer: false,
        done: None,
        snapshot: false,
    }))
}
fn write_new(name: &str, bytes: &[u8]) {
    if let Ok(mut file) = fs::File::create_new(name) {
        let _ = file.write_all(bytes);
    }
}
pub(super) fn snap(ctx: &Context, name: &str) -> bool {
    let data = ctx.input(|i| {
        i.events.iter().find_map(|e| {
            if let egui::Event::Screenshot { image, .. } = e {
                Some(image.clone())
            } else {
                None
            }
        })
    });
    if let Some(img) = data {
        let raw: Vec<u8> = img.pixels.iter().flat_map(|p| p.to_array()).collect();
        if let Ok(f) = fs::File::create_new(format!("{name}.png")) {
            let _ = image::write_buffer_with_format(
                &mut std::io::BufWriter::new(f),
                &raw,
                img.size[0] as u32,
                img.size[1] as u32,
                image::ColorType::Rgba8,
                image::ImageFormat::Png,
            );
        }
        true
    } else {
        ctx.send_viewport_cmd(ViewportCommand::Screenshot(Default::default()));
        false
    }
}
fn generated() -> Vec<u8> {
    (0..4 * 1024 * 1024usize + 391)
        .map(|n| ((n ^ (n >> 6)) & 255) as u8)
        .collect()
}
fn sample(seq: u32, host: bool) -> Vec<f32> {
    let hz = if host { 178. } else { 259. };
    (0..960)
        .map(|i| {
            if seq % 100 >= 56 {
                return 0.;
            }
            let t = (seq * 960 + i) as f32 / 48000.;
            let x = t * hz * std::f32::consts::TAU;
            (x.sin() + 0.4 * (x * 2.).sin() + 0.18 * (x * 4.).sin())
                * 0.19
                * (0.7 + 0.3 * (t * 25.).cos())
        })
        .collect()
}
fn bars(sequence: u32) -> Arc<VideoFrame> {
    let (w, h) = (1280, 720);
    let mut data = vec![0; w * h * 4];
    for (i, c) in data.chunks_exact_mut(4).enumerate() {
        let x = i % w;
        let y = i / w;
        let u = if (x + sequence as usize * 15) % w < 36 {
            120
        } else {
            0
        };
        c.copy_from_slice(&[
            32 + (x * 88 / w) as u8 + u,
            30 + (y * 96 / h) as u8 + u,
            135 + (x * 84 / w) as u8,
            255,
        ]);
    }
    Arc::new(VideoFrame {
        width: w as u32,
        height: h as u32,
        rgba: data,
    })
}
impl Check {
    pub fn configure(&self, p: &mut Settings) {
        p.night = !matches!(
            self.mode.as_str(),
            "light" | "small" | "small-join" | "small-settings" | "guest"
        );
        p.name = if self.mode == "guest" {
            "Robin"
        } else {
            "Alex"
        }
        .into();
    }
    pub(super) fn allow_float(&self) -> bool {
        self.frames >= 100 && !self.float
    }
    pub(super) fn tick(&mut self, a: &mut Desk, ctx: &Context) {
        self.step += 1;
        if self.begin.elapsed().as_secs() > 40 {
            write_new(&format!("{}.fail",self.mode),format!("timeout step={} received={} voice={} peak={} screenshot={} frames={} files={} phase={} issue={:?}",self.step,self.received,self.played,self.loud,self.shot,self.frames,self.transfer,a.call.phase as i32,a.toast).as_bytes());
            ctx.send_viewport_cmd(ViewportCommand::Close);
            return;
        }
        let host = self.mode == "host";
        if !host && self.mode != "guest" {
            if self.step == 3 {
                if self.mode.ends_with("join") {
                    a.open(Pane::Join);
                }
                if self.mode.ends_with("settings") {
                    // Exercise decline and remote disconnect without opening speakers.
                    a.handle(Notice::Knock("Alex".into()), ctx);
                    assert!(a.bell.armed());
                    a.answer(false);
                    assert!(!a.bell.armed());
                    a.handle(Notice::Knock("Alex".into()), ctx);
                    assert!(a.bell.armed());
                    a.handle(Notice::Closed("Caller left".into()), ctx);
                    assert!(!a.bell.armed());
                    a.toast = None;
                    a.open(Pane::Settings);
                }
            }
            if self.begin.elapsed().as_millis() > 800 && self.step >= 30 && snap(ctx, &self.mode) {
                ctx.send_viewport_cmd(ViewportCommand::Close);
            }
            return;
        }
        if a.call.phase == Phase::Home && !self.wrote {
            if host {
                a.begin(Start::Host, Mode::Local(0));
                self.wrote = true;
            } else if let Ok(text) = fs::read_to_string("invite.txt")
                && let Some((port, code)) = text.split_once(' ')
                && let Ok(port) = port.parse::<u16>()
                && invite::Ticket::parse(code).is_ok()
            {
                a.begin(Start::Join(code.into()), Mode::Local(port));
                self.wrote = true;
            }
        }
        if host && a.call.phase == Phase::Waiting && !self.snapshot {
            self.snapshot = snap(ctx, "invite");
            if self.snapshot {
                write_new(
                    "invite.txt",
                    format!("{} {}", a.call.test_port, a.call.code).as_bytes(),
                );
            }
        }
        if host && a.call.phase == Phase::Incoming && snap(ctx, "incoming") {
            assert!(a.bell.armed());
            a.answer(true);
            assert!(!a.bell.armed());
        }
        if a.call.phase == Phase::Live {
            assert!(!a.bell.armed());
            if self.frames == 0 {
                assert!(!a.call.mic && a.call.cap.is_none() && a.call.voice.is_none());
                a.call.draft = if host {
                    "Can you see the shared screen?"
                } else {
                    "Ready for the call."
                }
                .into();
                a.send_message();
                a.call.chat = true;
                let id = Uuid::new_v4();
                a.packet(Packet::Stream(Some(id), false));
                a.call.sending = Some(id);
                if host {
                    let data = generated();
                    if let Ok(mut f) = fs::File::create_new("fixture.dat") {
                        if f.write_all(&data).is_ok() {
                            drop(f);
                            a.file_command(FileCmd::Send("fixture.dat".into()));
                        }
                    }
                }
            }
            if !host
                && let Some(f) = a.call.transfers.iter_mut().find(|f| {
                    !f.accepted && !f.finished && f.name == "fixture.dat" && f.size == 4194695
                })
            {
                let id = f.id.clone();
                f.accepted = true;
                a.file_command(FileCmd::Accept(id, Path::new("copy.dat").to_path_buf()));
            }
            if !self.transfer
                && a.call
                    .transfers
                    .iter()
                    .any(|f| f.finished && f.status.starts_with("Verified"))
            {
                self.transfer = host || fs::read("copy.dat").is_ok_and(|b| b == generated());
            }
            let elapsed = a.call.started.unwrap().elapsed().as_millis() as u32;
            if elapsed >= self.frames * 20 {
                let seq = self.frames;
                if let Some(s) = a.call.session.as_mut() {
                    let payload = vesper_audio::encode_test(&sample(seq, host), seq).unwrap();
                    let _ = s.sound.try_send(payload);
                }
                if seq % 6 == 0 {
                    a.local_frame(ctx, bars(seq));
                }
                self.frames += 1;
            }
            if let Some(s) = a.call.session.as_mut()
                && let Some(audio) = s.audio.as_mut()
            {
                while let Ok(packet) = audio.try_recv() {
                    let seq = u32::from_be_bytes(packet[2..6].try_into().unwrap());
                    if let Ok(buf) = vesper_audio::decode_test(&packet) {
                        let rms =
                            (buf.iter().map(|v| v * v).sum::<f32>() / buf.len() as f32).sqrt();
                        if seq % 100 >= 85 {
                            self.quiet = self.quiet.max(rms);
                        }
                        self.loud = self.loud.max(rms);
                        self.played += 1;
                    }
                }
            }
            if a.call
                .video
                .as_ref()
                .is_some_and(|v| v.size() == [1280, 720])
            {
                self.received += 1;
            }
            if self.frames >= 85 && !host && a.call.video.is_some() {
                a.call.float = true;
            }
            if !host && Path::new("float.png").is_file() {
                self.float = true;
            }
            if self.frames >= 132 && !self.shot {
                self.shot = snap(ctx, &self.mode);
            }
            if self.played >= 145
                && self.loud > 0.04
                && self.quiet < 0.003
                && self.received > 4
                && self.shot
                && (host || self.float)
                && self.transfer
                && a.call.lines.iter().any(|m| !m.mine)
                && a.call.lines.iter().any(|m| m.mine && !m.pending)
                && self.done.is_none()
            {
                write_new(&format!("{}.ready",self.mode),format!("{} Opus packets decoded · peak RMS {:.5} · quiet RMS {:.7} · chat acknowledged · 1280x720 video · file verified",self.played,self.loud,self.quiet).as_bytes());
                self.done = Some(Instant::now());
            }
            if host && self.done.is_some() && Path::new("guest.ready").exists() {
                a.end("Test complete");
            }
        }
        if self.done.is_some() && a.call.phase == Phase::Home {
            write_new(
                &format!("{}.pass", self.mode),
                b"Call closed. No device active.",
            );
            ctx.send_viewport_cmd(ViewportCommand::Close);
        }
    }
}
