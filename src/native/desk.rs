use crate::paint::Theme;
use crate::{
    desktop, invite,
    net::{Action, Event as Notice, Mode, Packet, Session, Start},
    paint::*,
    player::{Input, Player},
    profile::{Contact, Line, Settings},
};
use eframe::egui::{self, *};
use std::{
    sync::Arc,
    time::{Duration, Instant},
};
use uuid::Uuid;
use vesper_files::{Command as FileCmd, Event as FileEvent};
use vesper_video::{Capture, Frame as VideoFrame, Source};
#[path = "panels.rs"]
mod panels;
#[path = "runcheck.rs"]
pub mod runcheck;

#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum Phase {
    #[default]
    Home,
    Creating,
    Waiting,
    Joining,
    Incoming,
    Live,
}
#[derive(PartialEq, Eq, Clone, Copy, Default)]
enum Pane {
    #[default]
    None,
    Settings,
    Friends,
    Join,
    Camera,
    Screen,
    Preview,
    Contact,
    Layout,
}
struct Transfer {
    id: String,
    name: String,
    size: u64,
    mine: bool,
    bytes: u64,
    paused: bool,
    status: String,
    accepted: bool,
    finished: bool,
    verifying: bool,
}
#[derive(Default)]
struct Call {
    phase: Phase,
    started: Option<Instant>,
    listener: bool,
    session: Option<Session>,
    code: String,
    remote: String,
    friend: String,
    card: Option<(String, u16)>,
    offered: bool,
    voice: Option<Player>,
    mic: bool,
    peer_mic: bool,
    level: f32,
    hearing: f32,
    quiet: bool,
    route: String,
    lines: Vec<Line>,
    draft: String,
    filter: String,
    transfers: Vec<Transfer>,
    unread: usize,
    cap: Option<Capture>,
    pending_camera: bool,
    local: Option<TextureHandle>,
    sending: Option<Uuid>,
    pending_frame: Option<Arc<VideoFrame>>,
    received: Option<Uuid>,
    remote_camera: bool,
    video: Option<TextureHandle>,
    last_frame: Option<Instant>,
    float: bool,
    close_float: Arc<std::sync::atomic::AtomicBool>,
    full: bool,
    chat: bool,
    test_port: u16,
}
pub struct Desk {
    sound: Option<Arc<[u8]>>,
    bell: crate::ring::Bell,
    prefs: Settings,
    cover: TextureHandle,
    call: Call,
    pane: Pane,
    check: Option<runcheck::Check>,
    join: String,
    toast: Option<(String, Instant)>,
    demo_mic: Option<crate::player::MicTest>,
    devices: (Vec<String>, Vec<String>),
    sources: Vec<Source>,
    tray: Option<tokio::sync::broadcast::Receiver<&'static str>>,
    retries: Option<Instant>,
    clipboard_until: Option<Instant>,
    dirty: Option<Instant>,
    focus: bool,
    fullscreen: bool,
}
impl Desk {
    pub fn new(
        cc: &eframe::CreationContext<'_>,
        mut prefs: Settings,
        check: Option<runcheck::Check>,
    ) -> Self {
        if let Some(c) = &check {
            c.configure(&mut prefs)
        }
        let ctx = &cc.egui_ctx;
        fonts(ctx);
        apply(ctx, prefs.night);
        let cover = room(ctx, prefs.room);
        let tray = if prefs.isolated {
            None
        } else {
            desktop::start();
            desktop::subscribe()
        };
        let sound = if prefs.isolated {
            None
        } else {
            prefs
                .ringtone
                .as_deref()
                .and_then(|p| crate::ring::load(p).ok())
        };
        let mut app = Self {
            sound,
            bell: Default::default(),
            cover,
            prefs,
            call: Call::default(),
            check,
            pane: Pane::None,
            join: String::new(),
            toast: None,
            demo_mic: None,
            devices: Default::default(),
            sources: vec![],
            tray,
            retries: None,
            clipboard_until: None,
            dirty: None,
            focus: false,
            fullscreen: false,
        };
        if app.prefs.load_failed {
            app.say("Saved profile unavailable. Your original data is untouched.")
        }
        app
    }
    fn say(&mut self, msg: impl Into<String>) {
        self.toast = Some((msg.into(), Instant::now()));
    }
    fn persist(&mut self) {
        self.dirty = Some(Instant::now());
    }
    fn flush(&mut self) {
        if self.dirty.take().is_some() && self.prefs.save().is_err() {
            self.say("Couldn’t save your settings on this PC.")
        }
    }
    fn remember(&mut self) {
        if let Some(contact) = self.prefs.contact_mut(&self.call.friend) {
            contact.history = self
                .call
                .lines
                .iter()
                .rev()
                .take(400)
                .cloned()
                .rev()
                .collect();
            self.persist();
        }
    }
    fn open(&mut self, pane: Pane) {
        self.pane = pane;
        self.focus = true;
        if self.prefs.isolated {
            return;
        }
        match pane {
            Pane::Settings => self.devices = vesper_audio::devices(),
            Pane::Camera | Pane::Screen => self.sources = vesper_video::sources(),
            _ => (),
        }
    }
    fn dismiss(&mut self) {
        self.bell.stop();
        self.demo_mic = None;
        if self.pane == Pane::Preview {
            self.stop_share();
        }
        self.pane = Pane::None;
    }
    fn begin(&mut self, start: Start, mode: Mode) {
        if self.prefs.isolated && !mode.local() {
            return;
        }
        self.bell.stop();
        self.demo_mic = None;
        self.call = Call::default();
        self.pane = Pane::None;
        self.toast = None;
        self.call.listener = matches!(start, Start::Listen(_));
        self.call.phase = match &start {
            Start::Host => Phase::Creating,
            Start::Listen(_) => Phase::Home,
            _ => Phase::Joining,
        };
        self.call.session = Some(Session::start(
            start,
            self.prefs.name.clone(),
            self.prefs.key(),
            mode,
        ));
    }
    fn end(&mut self, reason: &str) {
        self.remember();
        self.dismiss();
        self.call = Call::default();
        self.clipboard_until = None;
        self.retries = Some(Instant::now() + Duration::from_secs(1));
        if !reason.is_empty() {
            self.say(reason)
        }
    }
    fn action(&self, a: Action) -> bool {
        self.call
            .session
            .as_ref()
            .is_some_and(|s| s.tx.try_send(a).is_ok())
    }
    fn packet(&self, p: Packet) -> bool {
        self.call.phase == Phase::Live && self.call.session.as_ref().is_some_and(|s| s.send(p))
    }
    fn answer(&mut self, accept: bool) {
        if self.call.phase != Phase::Incoming {
            return;
        }
        self.bell.stop();
        if self.action(Action::Approve(accept)) {
            self.call.phase = Phase::Joining;
        } else {
            self.end("This call has ended.")
        }
    }
    fn toggle(&mut self) {
        if let Some(v) = &self.call.voice {
            let _ = v
                .control
                .send(Input::Mic(self.prefs.input.clone(), !self.call.mic));
        }
    }
    fn card(&mut self) {
        if !self.call.friend.is_empty() {
            return;
        }
        if !self.call.offered {
            if !self.action(Action::Add) {
                return;
            }
            self.call.offered = true;
        }
        if let Some((id, route)) = self.call.card.take() {
            if self.prefs.contact_mut(&id).is_none() {
                self.prefs.people.push(Contact {
                    id: id.clone(),
                    name: self.call.remote.clone(),
                    route,
                    history: vec![],
                });
            } else if let Some(old) = self.prefs.contact_mut(&id) {
                old.route = route;
                let mut history = old.history.clone();
                history.append(&mut self.call.lines);
                self.call.lines = history;
            }
            self.call.friend = id;
            self.remember();
            self.flush();
            self.say("Saved on this PC. Next time, call from Friends.");
        } else {
            self.say("Friend request sent.")
        }
        self.pane = Pane::None;
    }
    fn handle(&mut self, event: Notice, ctx: &Context) {
        match event {
            Notice::Closed(s) => {
                if self.call.phase == Phase::Home {
                    self.call.session = None;
                    self.retries = Some(Instant::now() + Duration::from_secs(15));
                    self.say("Friends offline. Retrying soon.");
                } else {
                    self.end(&s)
                }
            }
            Notice::Listening(port) => {
                self.call.test_port = port;
            }
            Notice::Code(s, port) => {
                self.call.phase = Phase::Waiting;
                self.call.code = s;
                self.call.test_port = port;
                self.call.started = Some(Instant::now());
            }
            Notice::Knock(nick) => {
                self.call.remote = nick;
                self.demo_mic = None;
                self.call.phase = Phase::Incoming;
                self.call.code.clear();
                self.pane = Pane::None;
                if !self.prefs.isolated {
                    self.bell.play(self.sound.as_ref());
                    desktop::command("ring");
                    ctx.send_viewport_cmd(ViewportCommand::RequestUserAttention(
                        UserAttentionType::Informational,
                    ));
                }
            }
            Notice::Live(nick, person) => {
                self.bell.stop();
                self.call.phase = Phase::Live;
                self.call.remote = nick;
                self.call.code.clear();
                self.join.clear();
                self.toast = None;
                self.call.started = Some(Instant::now());
                if let Some(id) = person {
                    self.call.friend = id.clone();
                    if let Some(p) = self.prefs.contact_mut(&id) {
                        self.call.lines = p.history.clone();
                        self.call.remote = p.name.clone();
                    }
                    for line in self.call.lines.iter().filter(|l| l.mine && l.pending) {
                        self.packet(Packet::Chat(line.id, line.text.clone()));
                    }
                }
                if !self.prefs.isolated {
                    self.say("Connected. Turn on your mic to talk.");
                    self.call.voice = Some(Player::start(
                        self.call.session.as_mut().unwrap(),
                        &self.prefs,
                    ));
                }
            }
            Notice::Route(relay, ms) => {
                self.call.route = format!("{}  ·  {ms} ms", if relay { "Relay" } else { "Direct" })
            }
            Notice::Card(id, route) => {
                if !self.call.friend.is_empty() || id == self.prefs.key().public().to_string() {
                    return;
                }
                if self.call.card.is_none() {
                    self.call.card = Some((id, route));
                    if self.call.offered {
                        self.card()
                    } else {
                        self.say("Friend request received. Open Add friend to review.")
                    }
                }
            }
            Notice::Packet(p) => match p {
                Packet::Mic(m) => self.call.peer_mic = m,
                Packet::Stream(id, cam) => {
                    self.call.received = id;
                    self.call.remote_camera = cam;
                    self.call.video = None;
                    if id.is_none() {
                        self.call.float = false;
                        self.call.full = false;
                    }
                }
                Packet::Chat(id, s) => {
                    if !self.call.lines.iter().any(|m| m.id == id) {
                        self.call.lines.push(Line {
                            text: s,
                            mine: false,
                            id,
                            pending: false,
                            reaction: String::new(),
                        });
                        if !self.call.chat {
                            self.call.unread += 1;
                        }
                        if self.call.lines.len() > 600 {
                            self.call.lines.remove(0);
                        }
                        self.remember();
                    }
                    self.packet(Packet::Receipt(id));
                }
                Packet::Receipt(id) => {
                    if let Some(l) = self.call.lines.iter_mut().find(|l| l.id == id && l.mine) {
                        l.pending = false;
                        self.remember();
                    }
                }
                Packet::Reaction(id, s) => {
                    if let Some(l) = self.call.lines.iter_mut().find(|l| l.id == id) {
                        l.reaction = s;
                        self.remember();
                    }
                }
                _ => (),
            },
        }
    }
    fn send_message(&mut self) {
        let text = self.call.draft.trim().to_owned();
        if text.is_empty() {
            return;
        }
        if text.len() > 4000 {
            self.say("Please shorten that message.");
            return;
        }
        let id = Uuid::new_v4();
        if self.packet(Packet::Chat(id, text.clone())) {
            self.call.lines.push(Line {
                text,
                mine: true,
                id,
                pending: true,
                reaction: String::new(),
            });
            self.call.draft.clear();
            self.remember();
        } else {
            self.say("Message not sent. Try again.")
        }
    }
    fn file_command(&mut self, c: FileCmd) {
        if !self
            .call
            .session
            .as_ref()
            .is_some_and(|s| s.file.try_send(c).is_ok())
        {
            self.say("Transfer busy. Try again.")
        }
    }
    fn file_update(&mut self, e: FileEvent) {
        let files = &mut self.call.transfers;
        match e {
            FileEvent::Offer {
                id,
                name,
                size,
                mine,
            } => {
                if files.len() >= 80
                    && let Some(index) = files.iter().position(|x| x.finished)
                {
                    files.remove(index);
                }
                files.push(Transfer {
                    id,
                    name,
                    size,
                    mine,
                    bytes: 0,
                    paused: false,
                    status: if mine {
                        "Waiting for approval".into()
                    } else {
                        "Choose where to save".into()
                    },
                    accepted: mine,
                    finished: false,
                    verifying: false,
                });
                self.call.chat = true;
            }
            FileEvent::Verifying { id } => {
                if let Some(f) = files.iter_mut().find(|f| f.id == id) {
                    f.verifying = true;
                    f.status = "Sent · Waiting for verification".into();
                }
            }
            FileEvent::Progress { id, bytes } => {
                if let Some(f) = files.iter_mut().find(|f| f.id == id && !f.verifying) {
                    f.bytes = bytes;
                    f.status = format!(
                        "{:.0}% transferred",
                        100. * bytes as f64 / f.size.max(1) as f64
                    );
                }
            }
            FileEvent::Paused { id, paused } => {
                if let Some(f) = files.iter_mut().find(|f| f.id == id && !f.verifying) {
                    f.paused = paused;
                    f.status = if paused { "Paused" } else { "Resuming" }.into();
                }
            }
            FileEvent::Done { id, sha256 } => {
                if let Some(f) = files.iter_mut().find(|f| f.id == id) {
                    f.status = format!(
                        "Verified  ·  {}",
                        sha256.chars().take(12).collect::<String>()
                    );
                    f.finished = true;
                    f.bytes = f.size;
                    if !self.call.friend.is_empty() {
                        self.call.lines.push(Line {
                            text: format!("File · {}  /  {}", f.name, f.status),
                            mine: f.mine,
                            id: Uuid::new_v4(),
                            pending: false,
                            reaction: String::new(),
                        });
                        self.remember();
                    }
                }
            }
            FileEvent::Failed { id, reason } => {
                if id.is_empty() {
                    for f in files
                        .iter_mut()
                        .filter(|f| !f.mine && !f.finished && f.status == "Opening file…")
                    {
                        f.accepted = false;
                        f.status = "Choose another destination".into();
                    }
                }
                if let Some(f) = files.iter_mut().find(|f| f.id == id) {
                    f.status = reason;
                    f.finished = true;
                } else {
                    self.say(reason)
                }
            }
        }
    }
    fn stop_share(&mut self) {
        if self.call.sending.take().is_some() {
            self.packet(Packet::Stream(None, false));
        }
        self.call.cap = None;
        self.call.pending_frame = None;
        self.call.local = None;
        self.pane = Pane::None;
    }
    fn start_preview(&mut self, src: Source) {
        if self.prefs.isolated {
            return;
        }
        let h = if src.camera {
            720
        } else {
            self.prefs.resolution
        };
        match vesper_video::start(src.id, h, if src.camera { 24 } else { 30 }) {
            Ok(c) => {
                self.call.cap = Some(c);
                self.call.pending_camera = src.camera;
                self.pane = Pane::Preview;
            }
            Err(e) => {
                self.say(format!("Couldn’t open capture. {e}"));
                self.pane = Pane::None;
            }
        }
    }
    fn confirm(&mut self) {
        if self.call.local.is_none() || self.call.cap.is_none() {
            return;
        }
        let id = Uuid::new_v4();
        if self.packet(Packet::Stream(Some(id), self.call.pending_camera)) {
            self.call.sending = Some(id);
            self.pane = Pane::None;
        }
    }
    fn pump(&mut self, ctx: &Context) {
        if let Some(t) = self.dirty
            && t.elapsed() > Duration::from_millis(300)
        {
            self.flush();
        }
        if self.call.session.is_none()
            && self.call.phase == Phase::Home
            && !self.prefs.people.is_empty()
            && !self.prefs.isolated
            && self.retries.is_none_or(|t| t <= Instant::now())
        {
            let allow = self
                .prefs
                .people
                .iter()
                .map(|p| (p.id.clone(), p.name.clone()))
                .collect();
            self.begin(Start::Listen(allow), Mode::Online);
        }
        while let Some(evt) = self.tray.as_mut().and_then(|q| q.try_recv().ok()) {
            match evt {
                "mute" if self.call.phase == Phase::Live => self.toggle(),
                "hangup" if self.call.phase != Phase::Home => self.end("Call ended."),
                "restore" => {
                    ctx.send_viewport_cmd(ViewportCommand::Minimized(false));
                    ctx.send_viewport_cmd(ViewportCommand::Focus);
                }
                _ => (),
            }
        }
        for _ in 0..32 {
            let Some(e) = self
                .call
                .session
                .as_mut()
                .and_then(|s| s.events.try_recv().ok())
            else {
                break;
            };
            self.handle(e, ctx);
        }
        while let Some(e) = self
            .call
            .session
            .as_mut()
            .and_then(|s| s.files.try_recv().ok())
        {
            self.file_update(e);
        }
        if let Some(v) = &self.call.voice {
            let issue = if let Ok(mut s) = v.state.try_lock() {
                self.call.mic = s.mic;
                self.call.level = s.input;
                self.call.hearing = s.output;
                s.issue.take()
            } else {
                None
            };
            if let Some(msg) = issue {
                self.say(msg);
            }
        }
        if let Some(cap) = &self.call.cap {
            if let Some(e) = cap.error() {
                self.stop_share();
                self.say(e);
            } else if let Some(f) = cap.latest() {
                self.local_frame(ctx, Arc::new(f));
            }
        }
        if let (Some(id), Some(s)) = (self.call.sending, &self.call.session)
            && let Some(f) = self.call.pending_frame.take()
            && let Err(tokio::sync::mpsc::error::TrySendError::Full((_, latest))) =
                s.video.try_send((id, f))
        {
            self.call.pending_frame = Some(latest);
        }
        if let Some(session) = &mut self.call.session
            && self.call.received.is_some()
            && session.frames.has_changed().unwrap_or(false)
        {
            let next = session.frames.borrow_and_update().clone();
            if let Some((id, f)) = next
                && Some(id) == self.call.received
            {
                Self::upload(ctx, &mut self.call.video, &f);
                self.call.last_frame = Some(Instant::now());
            }
        }
    }
    fn upload(ctx: &Context, target: &mut Option<TextureHandle>, f: &VideoFrame) {
        if let Some(t) = target {
            t.set(
                ColorImage::from_rgba_unmultiplied([f.width as usize, f.height as usize], &f.rgba),
                TextureOptions::LINEAR,
            );
        } else {
            *target = Some(texture(ctx, "stream", f.width, f.height, &f.rgba));
        }
    }
    fn local_frame(&mut self, ctx: &Context, f: Arc<VideoFrame>) {
        Self::upload(ctx, &mut self.call.local, &f);
        // Keep the final image even if the scene becomes static during preview
        // or while the encoder is busy. Confirmation still gates every send.
        self.call.pending_frame = Some(f);
    }
}
const ROOM: [&str; 3] = ["The Lookout", "In Orbit", "Sundown"];
fn clip(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.into()
    } else {
        format!(
            "{}…",
            s.chars().take(n.saturating_sub(1)).collect::<String>()
        )
    }
}
fn short_time(t: u64) -> String {
    format!("{:02}:{:02}", t / 60, t % 60)
}
impl Desk {
    fn header(&mut self, ui: &mut Ui, r: Rect, t: Theme) {
        let y = r.center().y;
        let w = r.width();
        let live = self.call.phase == Phase::Live;
        if self.call.chat {
            self.call.unread = 0;
        }
        logo(ui.painter(), pos2(r.left() + 3., y - 13.), 1., t.accent);
        text(
            ui,
            pos2(r.left() + 44., y - 1.),
            Align2::LEFT_CENTER,
            "Vesper",
            heavy(23.),
            t.text,
        );
        if w > 710. {
            let pos = pos2(r.left() + 150., y);
            ui.painter().line_segment(
                [pos - vec2(0., 9.), pos + vec2(0., 9.)],
                Stroke::new(1., t.line),
            );
            icon(ui.painter(), pos + vec2(27., 0.), "lock", t.sub, 15.);
            text(
                ui,
                pos + vec2(43., -1.),
                Align2::LEFT_CENTER,
                if live { "Private call" } else { "Private room" },
                medium(14.),
                t.sub,
            );
        }
        let mut x = r.right();
        let mut nav = |id: &str, kind: &str, msg: &str, label: &str, selected: bool| {
            let width = if label.is_empty() {
                39.
            } else {
                label.len() as f32 * 7. + 53.
            };
            x -= width;
            let res = button(
                ui,
                id,
                rc(x, y - 19., width, 38.),
                kind,
                label,
                if selected {
                    t.well
                } else {
                    Color32::TRANSPARENT
                },
                if selected { t.accent } else { t.text },
            )
            .on_hover_text(msg);
            x -= 6.;
            res.clicked()
        };
        if nav(
            "settings",
            "gear",
            "Audio and settings",
            "",
            self.pane == Pane::Settings,
        ) {
            self.open(Pane::Settings)
        }
        if nav(
            "theme",
            if self.prefs.night { "sun" } else { "moon" },
            "Switch theme",
            "",
            false,
        ) {
            self.prefs.night = !self.prefs.night;
            self.persist();
        }
        if live {
            let label = if w < 580. {
                ""
            } else if self.call.unread > 0 {
                "Unread"
            } else {
                "Chat"
            };
            if nav(
                "chat",
                "chat",
                "Chat and files",
                label,
                self.call.chat || self.call.unread > 0,
            ) {
                self.call.chat = !self.call.chat;
                if self.call.chat {
                    self.call.unread = 0;
                }
            }
            if nav("layout", "layout", "Change layout", "", false) {
                self.open(Pane::Layout)
            }
            if self.call.friend.is_empty()
                && nav(
                    "friend",
                    "invite",
                    "Save this friend",
                    if w < 680. {
                        ""
                    } else if self.call.card.is_some() {
                        "Review"
                    } else if self.call.offered {
                        "Sent"
                    } else {
                        "Add friend"
                    },
                    self.call.card.is_some(),
                )
            {
                self.open(Pane::Contact)
            }
        } else if self.call.phase == Phase::Home
            && nav(
                "friends",
                "users",
                "Saved friends",
                if w > 480. { "Friends" } else { "" },
                false,
            )
        {
            self.open(Pane::Friends)
        }
    }
    fn stage(&mut self, ui: &mut Ui, r: Rect) {
        let pad = if r.width() > 620. { 42. } else { 22. };
        let x = r.left() + pad;
        let y = r.bottom() - pad;
        let live = self.call.phase == Phase::Live;
        let has_video = self.call.video.is_some() || self.call.sending.is_some();
        let panel = Color32::from_rgba_unmultiplied(15, 15, 31, 196);
        let muted = col(0xd0cfe6);
        if !live || !has_video {
            picture(ui, r, &self.cover, true, 18);
            shade(ui, r);
            ui.painter().rect_stroke(
                r.expand(10.),
                28,
                Stroke::new(20., theme(self.prefs.night).bg),
                StrokeKind::Middle,
            );
        } else {
            boxy(ui, r, 18, col(0x090a11), col(0x272733));
        }
        if !live {
            let spot = rc(r.right() - 60., r.top() + 16., 44., 44.);
            if button(ui, "wall", spot, "image", "", panel, WHITE)
                .on_hover_text("Change scenery")
                .clicked()
            {
                self.prefs.room = (self.prefs.room + 1) % 3;
                self.cover = room(ui.ctx(), self.prefs.room);
                self.persist();
            }
            let phase = self.call.phase;
            let head = match phase {
                Phase::Home => ROOM[self.prefs.room],
                Phase::Creating => "Opening your room",
                Phase::Waiting => "Invite a friend",
                Phase::Incoming => "Incoming call",
                Phase::Joining => "Connecting…",
                _ => "",
            };
            let compact = r.width() < 515.;
            let title_font = if compact {
                29.
            } else if r.width() < 760. {
                40.
            } else {
                52.
            };
            let by = y - 51.;
            let extra = if phase == Phase::Waiting {
                78.
            } else if phase != Phase::Home {
                35.
            } else {
                0.
            };
            let shift = 1.
                - ui.ctx()
                    .animate_bool_with_time(Id::new("lobby"), phase == Phase::Home, 0.22);
            text(
                ui,
                pos2(x, by - 22. - extra + shift * 2.),
                Align2::LEFT_BOTTOM,
                head,
                heavy(title_font),
                WHITE,
            );
            let w = if compact {
                (r.width() - pad * 2. - 10.) / 2.
            } else {
                172.
            };
            let a = rc(x, by, w, 50.);
            let b = rc(x + w + 11., by, w, 50.);
            match phase {
                Phase::Home => {
                    if button(
                        ui,
                        "host",
                        a,
                        "invite",
                        if compact { "Invite" } else { "Invite a friend" },
                        LILAC,
                        DEEP,
                    )
                    .clicked()
                    {
                        self.begin(Start::Host, Mode::Online)
                    }
                    if button(
                        ui,
                        "join",
                        b,
                        "join",
                        if compact { "Join" } else { "Join with code" },
                        col(0x282836),
                        WHITE,
                    )
                    .clicked()
                    {
                        self.open(Pane::Join)
                    }
                }
                Phase::Waiting => {
                    let elapsed = self
                        .call
                        .started
                        .map(|i| i.elapsed().as_secs())
                        .unwrap_or(0);
                    text(
                        ui,
                        pos2(x, by - 66.),
                        Align2::LEFT_CENTER,
                        &self.call.code,
                        FontId::monospace(if compact { 16. } else { 23. }),
                        WHITE,
                    );
                    text(
                        ui,
                        pos2(x, by - 33.),
                        Align2::LEFT_CENTER,
                        &format!(
                            "One use  ·  Expires in {}",
                            short_time(600u64.saturating_sub(elapsed))
                        ),
                        medium(15.),
                        muted,
                    );
                    let copied = self.clipboard_until.is_some_and(|d| Instant::now() < d);
                    if button(
                        ui,
                        "copy",
                        a,
                        if copied { "check" } else { "copy" },
                        if copied { "Copied" } else { "Copy code" },
                        LILAC,
                        DEEP,
                    )
                    .clicked()
                    {
                        ui.ctx().copy_text(self.call.code.clone());
                        self.clipboard_until = Some(Instant::now() + Duration::from_secs(3));
                    }
                    if button(ui, "cancel", b, "", "Cancel", panel, WHITE).clicked() {
                        self.end("");
                    }
                }
                Phase::Incoming => {
                    text(
                        ui,
                        pos2(x, by - 33.),
                        Align2::LEFT_CENTER,
                        &format!("{} wants to join", clip(&self.call.remote, 21)),
                        medium(17.),
                        WHITE,
                    );
                    if button(ui, "agree", a, "check", "Accept", MINT, DEEP).clicked() {
                        self.answer(true);
                    }
                    if button(ui, "deny", b, "end", "Decline", RED, WHITE).clicked() {
                        self.answer(false);
                    }
                }
                Phase::Joining | Phase::Creating => {
                    text(
                        ui,
                        pos2(x, by - 33.),
                        Align2::LEFT_CENTER,
                        if phase == Phase::Creating {
                            "Preparing a private code"
                        } else {
                            "Waiting for your friend"
                        },
                        medium(16.),
                        muted,
                    );
                    if button(ui, "cancel", a, "close", "Cancel", panel, WHITE).clicked() {
                        self.end("");
                    }
                }
                _ => (),
            }
            return;
        }
        let c = &mut self.call;
        let has_remote = c.video.is_some();
        if has_video {
            let remote = r.shrink(1.);
            let split = self.prefs.layout == 1 && has_remote && c.sending.is_some();
            let wide = r.width() > r.height();
            let mut left = remote;
            let mut right = remote;
            if split {
                if wide {
                    left.max.x = r.center().x - 4.;
                    right.min.x = r.center().x + 4.;
                } else {
                    left.max.y = r.center().y - 4.;
                    right.min.y = r.center().y + 4.;
                }
            }
            if let Some(vid) = &c.video {
                picture(ui, left, vid, false, 14);
            }
            if c.sending.is_some()
                && let Some(local) = &c.local
            {
                if has_remote && !split {
                    let w = (r.width() * 0.22).clamp(110., 245.);
                    let h = (w * local.size_vec2().y / local.size_vec2().x).min(r.height() * 0.42);
                    right = rc(r.right() - w - 18., r.bottom() - h - 18., w, h);
                }
                if self.prefs.layout != 2 || !has_remote {
                    boxy(ui, right, 14, col(0x14141e), col(0x39394b));
                    picture(ui, right.shrink(1.), local, false, 13);
                }
            }
        } else {
            let center = r.center() - vec2(0., 28.);
            let p = ui.painter();
            let amp = c.hearing.clamp(0., 1.) * 16.;
            p.circle_filled(center, 64. + amp, Color32::from_white_alpha(28));
            p.circle_filled(center, 56., LILAC);
            text(
                ui,
                center - vec2(0., 3.),
                Align2::CENTER_CENTER,
                &c.remote
                    .chars()
                    .next()
                    .unwrap_or('?')
                    .to_uppercase()
                    .to_string(),
                heavy(48.),
                DEEP,
            );
            let name = clip(&c.remote, if r.width() < 500. { 16 } else { 24 });
            text(
                ui,
                center + vec2(0., 91.),
                Align2::CENTER_CENTER,
                &name,
                heavy(29.),
                WHITE,
            );
            text(
                ui,
                center + vec2(0., 126.),
                Align2::CENTER_CENTER,
                if c.peer_mic {
                    "Microphone on"
                } else {
                    "Microphone off"
                },
                medium(15.),
                WHITE,
            );
        }
        let timer = short_time(c.started.map(|i| i.elapsed().as_secs()).unwrap_or(0));
        let pill = rc(r.left() + 15., r.top() + 15., 94., 34.);
        boxy(ui, pill, 17, panel, Color32::TRANSPARENT);
        ui.painter()
            .circle_filled(pill.left_center() + vec2(18., 0.), 4., MINT);
        text(
            ui,
            pill.left_center() + vec2(32., -1.),
            Align2::LEFT_CENTER,
            &timer,
            medium(15.),
            WHITE,
        );
        if has_remote {
            if button(
                ui,
                "pop",
                rc(r.right() - 60., r.top() + 14., 43., 41.),
                "float",
                "",
                panel,
                if c.float { MINT } else { WHITE },
            )
            .on_hover_text("Always on top")
            .clicked()
            {
                c.float = !c.float;
            }
            if button(
                ui,
                "expand",
                rc(r.right() - 109., r.top() + 14., 43., 41.),
                "screen",
                "",
                panel,
                WHITE,
            )
            .on_hover_text("Toggle full screen  ·  Esc to exit")
            .clicked()
            {
                c.full = !c.full;
            }
            if let Some(vid) = &c.video {
                let [w, h] = vid.size();
                let label = format!("{}   ·   {} × {}", clip(&c.remote, 12), w, h);
                text(
                    ui,
                    pos2(r.left() + 19., r.bottom() - 19.),
                    Align2::LEFT_BOTTOM,
                    &label,
                    medium(13.),
                    WHITE,
                );
            }
        }
    }
    fn footer(&mut self, ui: &mut Ui, r: Rect, t: Theme) {
        let live = self.call.phase == Phase::Live;
        let y = r.center().y;
        let narrow = r.width() < 718.;
        if !live || !narrow {
            let pos = pos2(r.left() + 22., y);
            ui.painter().circle_filled(pos, 20., LILAC);
            let me = if self.prefs.name.trim().is_empty() {
                "Guest"
            } else {
                self.prefs.name.trim()
            };
            text(
                ui,
                pos,
                Align2::CENTER_CENTER,
                &me.chars().next().unwrap_or('G').to_uppercase().to_string(),
                heavy(17.),
                DEEP,
            );
            text(
                ui,
                pos + vec2(32., -10.),
                Align2::LEFT_CENTER,
                &clip(me, 15),
                medium(15.),
                t.text,
            );
            text(
                ui,
                pos + vec2(32., 10.),
                Align2::LEFT_CENTER,
                if live {
                    if self.call.mic { "Mic on" } else { "Mic off" }
                } else {
                    "Edit profile"
                },
                FontId::proportional(13.),
                t.sub,
            );
            if ui
                .interact(
                    rc(r.left(), y - 24., 145., 48.),
                    Id::new("profile"),
                    Sense::click(),
                )
                .on_hover_cursor(CursorIcon::PointingHand)
                .clicked()
            {
                self.open(Pane::Settings)
            }
        }
        if !live {
            if r.width() > 510. {
                icon(ui.painter(), pos2(r.right() - 197., y), "mute", t.sub, 17.);
                text(
                    ui,
                    pos2(r.right() - 4., y - 1.),
                    Align2::RIGHT_CENTER,
                    "You’ll join with your mic off",
                    medium(14.),
                    t.sub,
                );
            } else {
                text(
                    ui,
                    pos2(r.right() - 2., y),
                    Align2::RIGHT_CENTER,
                    "Mic off on join",
                    medium(14.),
                    t.sub,
                );
            }
            return;
        }
        let wide = r.width() > 835.;
        let mw = if wide || narrow { 136. } else { 51. };
        let sw = if wide { 152. } else { 51. };
        let length = mw + sw + 51. * 3. + 10. * 4.;
        let mut x = r.center().x - length / 2.;
        let mut key =
            |id: &str, kind: &str, label: &str, hint: &str, w: f32, bg: Color32, fg: Color32| {
                let resp =
                    button(ui, id, rc(x, y - 25., w, 50.), kind, label, bg, fg).on_hover_text(hint);
                x += w + 10.;
                resp.clicked()
            };
        let mic = self.call.mic;
        let mic_label = if mic { "Mute" } else { "Turn mic on" };
        let toggle = key(
            "mic",
            if mic { "mic" } else { "mute" },
            if mw > 100. { mic_label } else { "" },
            if mic {
                "Mute microphone"
            } else {
                "Turn on microphone"
            },
            mw,
            if mic { MINT } else { t.primary },
            if mic { DEEP } else { t.on },
        );
        let sharing = self.call.sending.is_some();
        let camera = sharing && self.call.pending_camera;
        let screen = sharing && !camera;
        let cam = key(
            "camera",
            if camera { "cam" } else { "off" },
            "",
            if camera {
                "Stop camera"
            } else {
                "Preview camera"
            },
            51.,
            if camera { t.primary } else { t.well },
            if camera { t.on } else { t.text },
        );
        let share = key(
            "screen",
            "screen",
            if !wide {
                ""
            } else if screen {
                "Stop sharing"
            } else {
                "Share screen"
            },
            "Choose a display",
            sw,
            if screen { t.primary } else { t.well },
            if screen { t.on } else { t.text },
        );
        let hold = key(
            "listen",
            "moon",
            "",
            if self.call.quiet {
                "Hear call audio"
            } else {
                "Silence call audio"
            },
            51.,
            if self.call.quiet { RED } else { t.well },
            if self.call.quiet { WHITE } else { t.text },
        );
        let end = key("end", "end", "", "Leave call", 51., RED, WHITE);
        if mic {
            let start = pos2(r.center().x - length / 2. + 8., y + 30.);
            ui.painter().line_segment(
                [
                    start,
                    start + vec2((mw - 16.) * self.call.level.clamp(0., 1.), 0.),
                ],
                Stroke::new(2., MINT),
            );
        }
        if !narrow {
            text(
                ui,
                pos2(r.right() - 1., y),
                Align2::RIGHT_CENTER,
                &self.call.route,
                medium(13.),
                t.sub,
            );
        }
        if toggle {
            self.toggle();
        }
        if hold {
            self.call.quiet = !self.call.quiet;
            if let Some(v) = &self.call.voice {
                let _ = v.control.send(Input::Listen(!self.call.quiet));
            }
        }
        if cam || share {
            if sharing {
                self.stop_share();
            }
            if !(cam && camera || share && screen) {
                self.open(if cam { Pane::Camera } else { Pane::Screen })
            }
        }
        if end {
            self.end("Call ended.");
        }
    }
}
impl eframe::App for Desk {
    fn update(&mut self, ctx: &Context, _frame: &mut eframe::Frame) {
        self.pump(ctx);
        if !self.prefs.isolated && self.call.phase == Phase::Home && self.pane == Pane::None {
            let pasted = ctx.input(|i| {
                i.events.iter().find_map(|e| match e {
                    Event::Paste(s) if invite::Ticket::parse(s).is_ok() => Some(s.to_owned()),
                    _ => None,
                })
            });
            if let Some(code) = pasted {
                self.join = code;
                self.open(Pane::Join);
            }
        }
        if let Some(mut check) = self.check.take() {
            check.tick(self, ctx);
            self.check = Some(check);
        }
        if ctx.style().visuals.dark_mode != self.prefs.night {
            apply(ctx, self.prefs.night);
        }
        let t = theme(self.prefs.night);
        if ctx.input(|i| i.key_pressed(Key::Escape)) {
            self.call.full = false;
        }
        if self.fullscreen != self.call.full {
            ctx.send_viewport_cmd(ViewportCommand::Fullscreen(self.call.full));
            self.fullscreen = self.call.full;
        }
        CentralPanel::default()
            .frame(Frame::new().fill(t.bg))
            .show(ctx, |ui| {
                let full = ui.max_rect();
                let margin = if full.width() < 600. { 11. } else { 20. };
                let r = full.shrink2(vec2(margin, 0.));
                if !self.call.full {
                    self.header(ui, rc(r.left(), r.top(), r.width(), 70.), t);
                }
                let base = if self.call.full {
                    full
                } else {
                    rc(r.left(), r.top() + 70., r.width(), r.height() - 156.)
                };
                let anim = ctx.animate_bool_with_time(
                    Id::new("show-chat"),
                    self.call.chat && !self.call.full,
                    0.16,
                );
                let chat_w = if r.width() > 788. {
                    (r.width() * 0.32).clamp(310., 415.)
                } else {
                    r.width()
                };
                if self.call.full || !self.call.chat || r.width() > 788. {
                    let cut = if r.width() > 788. {
                        anim * (chat_w + 14.)
                    } else {
                        0.
                    };
                    self.stage(
                        ui,
                        rc(base.left(), base.top(), base.width() - cut, base.height()),
                    );
                }
                if self.call.chat && !self.call.full {
                    self.chat(
                        ui,
                        rc(
                            r.right() - chat_w + (1. - anim) * 34.,
                            base.top(),
                            chat_w,
                            base.height(),
                        ),
                        t,
                    );
                }
                if !self.call.full {
                    self.footer(ui, rc(r.left(), base.bottom(), r.width(), 86.), t);
                }
            });
        self.panel(ctx, t);
        if let Some((s, at)) = &self.toast
            && at.elapsed().as_secs() < 6
        {
            let rect = ctx.screen_rect();
            let painter = ctx.layer_painter(LayerId::new(Order::Tooltip, Id::new("feedback")));
            let text = painter.layout(
                s.clone(),
                medium(14.),
                WHITE,
                (rect.width() - 76.).min(490.),
            );
            let r = Rect::from_center_size(
                rect.center_top() + vec2(0., 94. + text.size().y * 0.5),
                text.size() + vec2(32., 20.),
            );
            painter.rect(
                r,
                13,
                col(0x272539),
                Stroke::new(1., col(0x514969)),
                StrokeKind::Inside,
            );
            painter.galley(r.min + vec2(16., 10.), text, WHITE);
        }
        if self.call.float
            && let Some(texture) = self.call.video.clone()
        {
            let close = self.call.close_float.clone();
            let proof = self.check.as_ref().filter(|ch| ch.allow_float()).is_some();
            let id = ViewportId::from_hash_of("video-popout");
            ctx.show_viewport_deferred(
                id,
                ViewportBuilder::default()
                    .with_title(format!("Vesper   ·   {}", self.call.remote))
                    .with_always_on_top()
                    .with_inner_size([440., 270.])
                    .with_min_inner_size([236., 142.]),
                move |ctx, _| {
                    CentralPanel::default()
                        .frame(Frame::new().fill(col(0x0a0910)))
                        .show(ctx, |ui| {
                            picture(ui, ui.max_rect(), &texture, false, 0);
                        });
                    if proof && !std::path::Path::new("float.png").exists() {
                        runcheck::snap(ctx, "float");
                    }
                    if ctx.input(|i| i.viewport().close_requested() || i.key_pressed(Key::Escape)) {
                        close.store(true, std::sync::atomic::Ordering::Release);
                        ctx.request_repaint_of(ViewportId::ROOT);
                    }
                    ctx.request_repaint_after(Duration::from_millis(30));
                },
            );
            if self
                .call
                .close_float
                .swap(false, std::sync::atomic::Ordering::AcqRel)
            {
                self.call.float = false;
            }
        }
        ctx.request_repaint_after(Duration::from_millis(
            if self.call.phase == Phase::Live || self.check.is_some() || self.demo_mic.is_some() {
                16
            } else if self.call.phase == Phase::Home {
                124
            } else {
                45
            },
        ));
    }
}
impl Drop for Desk {
    fn drop(&mut self) {
        self.remember();
        self.bell.stop();
        self.call = Call::default();
        self.flush();
        if !self.prefs.isolated {
            desktop::close();
        }
    }
}
