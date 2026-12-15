use super::{
    invite::{self, Ticket},
    pictures,
};
use anyhow::{Context, Result, bail, ensure};
use iroh::{
    Endpoint, EndpointId, RelayMode, SecretKey,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use serde::{Deserialize, Serialize};
use std::{sync::Arc, time::Duration};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    sync::{mpsc, watch},
    time::{interval, timeout},
};
use uuid::Uuid;
use vesper_video::Frame;

// Dropping the last Endpoint immediately can strand the peer until its
// idle timeout. Keep the UDP runtime alive for the QUIC close exchange
// even on cancellation, a declined knock or an expired code.
struct Drain(Endpoint);
impl Drop for Drain {
    fn drop(&mut self) {
        let ep = self.0.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                ep.close().await;
            });
        }
    }
}
const ALPN: &[u8] = b"vesper/native/4";
const LIMIT: usize = 32000;
type Stream = (SendStream, RecvStream);
#[derive(Clone, Copy, Default)]
pub enum Mode {
    Local(u16),
    #[cfg(test)]
    Relay,
    #[default]
    Online,
}
impl Mode {
    pub fn local(self) -> bool {
        matches!(self, Mode::Local(_))
    }
}
pub enum Start {
    Host,
    Join(String),
    Listen(Vec<(String, String)>),
    Dial(String, u16),
}
pub enum Action {
    Approve(bool),
    Send(Packet),
    Add,
}
pub enum Event {
    Listening(u16),
    Code(String, u16),
    Knock(String),
    Live(String, Option<String>),
    Card(String, u16),
    Packet(Packet),
    Route(bool, u32),
    Closed(String),
}
#[derive(Serialize, Deserialize, Clone, Debug)]
#[serde(deny_unknown_fields)]
pub enum Packet {
    Chat(Uuid, String),
    Receipt(Uuid),
    Reaction(Uuid, String),
    Mic(bool),
    Stream(Option<Uuid>, bool),
    Ping,
    Card(String, u16, Vec<u8>),
}
impl Packet {
    fn valid(&self) -> bool {
        match self {
            Self::Chat(_, s) => !s.trim().is_empty() && s.len() <= 4000,
            Self::Reaction(_, s) => matches!(s.as_str(), "Love" | "Like" | "Laugh" | "Wow" | ""),
            Self::Card(id, _, sig) => id.len() <= 70 && sig.len() == 64,
            _ => true,
        }
    }
}
#[derive(Serialize, Deserialize)]
struct Hello {
    name: String,
    pass: [u8; 32],
    identity: Option<String>,
    proof: Vec<u8>,
}
fn name(s: &str) -> String {
    let v = s
        .trim()
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(28)
        .collect::<String>();
    if v.trim().is_empty() {
        "Guest".into()
    } else {
        v
    }
}
struct Wire {
    actions: mpsc::Receiver<Action>,
    events: mpsc::Sender<Event>,
    audio_rx: mpsc::Receiver<Vec<u8>>,
    audio_tx: mpsc::Sender<Vec<u8>>,
    images: mpsc::Receiver<(Uuid, Arc<Frame>)>,
    frames: watch::Sender<Option<(Uuid, Arc<Frame>)>>,
    commands: mpsc::Receiver<vesper_files::Command>,
    files: mpsc::Sender<vesper_files::Event>,
}

pub struct Session {
    pub tx: mpsc::Sender<Action>,
    pub events: mpsc::Receiver<Event>,
    pub sound: mpsc::Sender<Vec<u8>>,
    pub audio: Option<mpsc::Receiver<Vec<u8>>>,
    pub video: mpsc::Sender<(Uuid, Arc<Frame>)>,
    pub frames: watch::Receiver<Option<(Uuid, Arc<Frame>)>>,
    pub file: mpsc::Sender<vesper_files::Command>,
    pub files: mpsc::Receiver<vesper_files::Event>,
    job: tokio::task::JoinHandle<()>,
}
impl Drop for Session {
    fn drop(&mut self) {
        self.job.abort()
    }
}
impl Session {
    pub fn start(start: Start, nick: String, key: SecretKey, mode: Mode) -> Self {
        let (tx, actions) = mpsc::channel(96);
        let (events, rx) = mpsc::channel(160);
        let (sound, audio_rx) = mpsc::channel(6);
        let (audio_tx, audio) = mpsc::channel(18);
        let (video, images) = mpsc::channel(1);
        let (frames, watch) = watch::channel(None);
        let (file, commands) = mpsc::channel(32);
        let (files, frx) = mpsc::channel(64);
        let wire = Wire {
            actions,
            events: events.clone(),
            audio_rx,
            audio_tx,
            images,
            frames,
            commands,
            files,
        };
        let job = tokio::spawn(async move {
            let result = run(start, name(&nick), key, mode, wire).await;
            let reason = match result {
                Ok(()) => "Call ended.".into(),
                Err(e) => e.to_string(),
            };
            let _ = events.send(Event::Closed(reason)).await;
        });
        Self {
            tx,
            events: rx,
            sound,
            audio: Some(audio),
            video,
            frames: watch,
            file,
            files: frx,
            job,
        }
    }
    pub fn send(&self, p: Packet) -> bool {
        p.valid() && !matches!(p, Packet::Card(..)) && self.tx.try_send(Action::Send(p)).is_ok()
    }
}
async fn write(tx: &mut SendStream, s: &impl Serialize) -> Result<()> {
    let bytes = serde_json::to_vec(s)?;
    ensure!(bytes.len() <= LIMIT);
    tx.write_u32(bytes.len() as u32).await?;
    tx.write_all(&bytes).await?;
    Ok(())
}
async fn read<T: serde::de::DeserializeOwned>(rx: &mut RecvStream) -> Result<T> {
    let len = rx.read_u32().await? as usize;
    ensure!((1..=LIMIT).contains(&len));
    let mut bytes = vec![0; len];
    rx.read_exact(&mut bytes).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
fn binding(label: &str, from: EndpointId, to: EndpointId, route: u16) -> String {
    format!("vesper/native/4/{label} {from} {to} {route}")
}
type Link = (Connection, Stream, String, Option<String>);
async fn accept(
    ep: &Endpoint,
    w: &mut Wire,
    pass: [u8; 32],
    friends: Option<&[(String, String)]>,
) -> Result<Link> {
    loop {
        let incoming = ep.accept().await.context("Vesper listener stopped.")?;
        let verify = async {
            let c = incoming.await?;
            let (tx, mut rx) = c.accept_bi().await?;
            let hello: Hello = read(&mut rx).await?;
            ensure!(pass == hello.pass);
            let (nick, id) = if let Some(book) = friends {
                let id = hello.identity.context("Unknown caller")?;
                let (_, alias) = book
                    .iter()
                    .find(|(key, _)| *key == id)
                    .context("Unknown caller")?;
                let author: EndpointId = id.parse()?;
                let sig = iroh::Signature::from_bytes(&hello.proof.as_slice().try_into()?);
                author.verify(binding("call", c.remote_id(), ep.id(), 0).as_bytes(), &sig)?;
                (alias.clone(), Some(id))
            } else {
                (name(&hello.name), None)
            };
            Ok::<Link, anyhow::Error>((c, (tx, rx), nick, id))
        };
        let Ok(Ok((c, (mut tx, rx), guest, id))) = timeout(Duration::from_secs(7), verify).await
        else {
            continue;
        };
        w.events.send(Event::Knock(guest.clone())).await?;
        let approve = tokio::select! {
            a=w.actions.recv()=>matches!(a,Some(Action::Approve(true))),
            _=c.closed()=>bail!("Your friend left before the call started."),
            _=tokio::time::sleep(Duration::from_secs(45))=>false,
        };
        if !approve {
            if tx.write_all(b"NO").await.is_ok() {
                let _ = tx.finish();
                let _ = timeout(Duration::from_secs(1), tx.stopped()).await;
            }
            c.close(0u8.into(), b"declined");
            bail!("Call declined.")
        }
        tx.write_all(b"OK").await?;
        return Ok((c, (tx, rx), guest, id));
    }
}
async fn run(start: Start, nick: String, key: SecretKey, mode: Mode, mut w: Wire) -> Result<()> {
    let ticket = Ticket::new();
    let mut builder = Endpoint::builder(presets::Minimal).alpns(vec![ALPN.to_vec()]);
    builder = match mode {
        Mode::Local(_) => builder.clear_ip_transports().bind_addr("127.0.0.1:0")?,
        #[cfg(test)]
        Mode::Relay => builder.clear_ip_transports().relay_mode(RelayMode::Default),
        Mode::Online => builder.relay_mode(RelayMode::Default),
    };
    let host = matches!(start, Start::Host | Start::Listen(_));
    match start {
        Start::Host => builder = builder.secret_key(ticket.key()),
        Start::Listen(_) => builder = builder.secret_key(key.clone()),
        _ => (),
    }
    let ep = builder
        .bind()
        .await
        .context("Couldn’t start the network. Check your connection.")?;
    let _drain = Drain(ep.clone());
    if !mode.local() {
        timeout(Duration::from_secs(18), ep.online())
            .await
            .context("Relay unavailable. Check the connection and try again.")?;
    }
    let route = invite::route(&ep, mode.local())?;
    let (c, (mut tx, rx), remote, saved) = match start {
        Start::Host => {
            w.events
                .send(Event::Code(
                    ticket.code(if mode.local() { 0 } else { route })?,
                    route,
                ))
                .await?;
            timeout(
                Duration::from_secs(600),
                accept(&ep, &mut w, ticket.pass(), None),
            )
            .await
            .context("This code expired. Create another one.")??
        }
        Start::Listen(friends) => {
            w.events.send(Event::Listening(route)).await?;
            accept(&ep, &mut w, [0; 32], Some(&friends)).await?
        }
        tag => {
            let (id, hint, pass, saved) = match tag {
                Start::Dial(id, route) => (id.parse()?, route, [0; 32], Some(id)),
                Start::Join(code) => {
                    let (t, r) = Ticket::parse(&code)?;
                    (
                        t.key().public(),
                        if let Mode::Local(port) = mode {
                            port
                        } else {
                            r
                        },
                        t.pass(),
                        None,
                    )
                }
                _ => unreachable!(),
            };
            let addr = invite::addr(id, hint, mode.local())?;
            let c = timeout(Duration::from_secs(21), ep.connect(addr, ALPN))
                .await
                .context("No answer. Check the code and try again.")?
                .context("Friend unavailable. Ask them to open Vesper or send a fresh code.")?;
            ensure!(c.remote_id() == id);
            let (mut tx, mut rx) = c.open_bi().await?;
            let mut hello = Hello {
                name: nick.clone(),
                pass,
                identity: None,
                proof: vec![],
            };
            if saved.is_some() {
                hello.identity = Some(key.public().to_string());
                hello.proof = key
                    .sign(binding("call", ep.id(), id, 0).as_bytes())
                    .to_bytes()
                    .to_vec();
            }
            write(&mut tx, &hello).await?;
            let mut ack = [0; 2];
            timeout(Duration::from_secs(54), rx.read_exact(&mut ack))
                .await
                .context("Your friend didn’t answer.")?
                .context("Your friend declined or left the call.")?;
            ensure!(ack == *b"OK", "Your friend declined the call.");
            let friend: String = timeout(Duration::from_secs(7), read(&mut rx)).await??;
            (c, (tx, rx), name(&friend), saved)
        }
    };
    if host {
        write(&mut tx, &nick).await?;
    }
    tx.set_priority(6)?;
    let (ftx, frx) = timeout(Duration::from_secs(10), file_stream(&c, host)).await??;
    let peer = c.remote_id();
    let local = ep.id();
    w.events.send(Event::Live(remote, saved)).await?;
    let result: Result<()> = tokio::select! {
        _=c.closed()=>Ok(()),
        x=listen(rx,&w.events,local,peer,mode)=>x,
        x=speak(tx,w.actions,&w.events,&c,local,&key,route)=>x,
        x=voices(&c,w.audio_tx,w.audio_rx)=>x,
        x=pictures::send(&c,w.images)=>x,
        x=pictures::receive(&c,w.frames)=>x,
        x=vesper_files::run(ftx,frx,w.commands,w.files)=>x,
    };
    c.close(0u8.into(), b"done");
    result.context("Call ended. Start a new call to reconnect.")
}
async fn file_stream(c: &Connection, host: bool) -> Result<Stream> {
    if host {
        let (mut tx, rx) = c.open_bi().await?;
        tx.write_all(b"F4").await?;
        Ok((tx, rx))
    } else {
        let (tx, mut rx) = c.accept_bi().await?;
        let mut magic = [0; 2];
        rx.read_exact(&mut magic).await?;
        ensure!(magic == *b"F4");
        Ok((tx, rx))
    }
}

async fn listen(
    mut rx: RecvStream,
    out: &mpsc::Sender<Event>,
    local: EndpointId,
    peer: EndpointId,
    mode: Mode,
) -> Result<()> {
    loop {
        let p: Packet = timeout(Duration::from_secs(21), read(&mut rx)).await??;
        ensure!(p.valid());
        match p {
            Packet::Ping => continue,
            Packet::Card(id, r, sig) => {
                let identity: EndpointId = id.parse()?;
                invite::addr(identity, r, mode.local())?;
                identity.verify(
                    binding("friend", peer, local, r).as_bytes(),
                    &iroh::Signature::from_bytes(&sig.as_slice().try_into()?),
                )?;
                out.send(Event::Card(id, r)).await?;
            }
            other => out.send(Event::Packet(other)).await?,
        }
    }
}
async fn speak(
    mut tx: SendStream,
    mut actions: mpsc::Receiver<Action>,
    out: &mpsc::Sender<Event>,
    c: &Connection,
    local: EndpointId,
    key: &SecretKey,
    r: u16,
) -> Result<()> {
    let mut tick = interval(Duration::from_secs(3));
    loop {
        let p = tokio::select! {
            action=actions.recv()=>match action.context("Call ended.")?{
                Action::Approve(_)=>continue,
                Action::Send(p)=>p,
                Action::Add=>Packet::Card(key.public().to_string(),r,key.sign(binding("friend",local,c.remote_id(),r).as_bytes()).to_bytes().to_vec()),
            },
            _=tick.tick()=>{
                let path=c.paths().iter().find(|p|p.is_selected()).map(|p|(p.is_relay(),p.rtt().as_millis() as u32));
                if let Some((relay,ms))=path {let _=out.try_send(Event::Route(relay,ms));}
                Packet::Ping
            }
        };
        timeout(Duration::from_secs(10), write(&mut tx, &p)).await??;
    }
}
async fn voices(
    c: &Connection,
    out: mpsc::Sender<Vec<u8>>,
    mut input: mpsc::Receiver<Vec<u8>>,
) -> Result<()> {
    loop {
        tokio::select! {
            packet=input.recv()=> {
                let buf=packet.context("Call ended.")?;
                if (1..=1100).contains(&buf.len()){c.send_datagram(buf.into())?;}
            }
            packet=c.read_datagram()=>{
                let data=packet?;
                if (1..=1100).contains(&data.len()) {
                    // Late audio is worse than missing audio. Never block the opposite direction.
                    let _=out.try_send(data.to_vec());
                }
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    async fn event(s: &mut Session) -> Event {
        loop {
            match timeout(Duration::from_secs(35), s.events.recv())
                .await
                .unwrap()
                .unwrap()
            {
                Event::Route(..) => continue,
                Event::Closed(msg) => panic!("{msg}"),
                e => return e,
            }
        }
    }
    fn create(start: Start, key: SecretKey, mode: Mode, name: &str) -> Session {
        Session::start(start, name.into(), key, mode)
    }
    fn key() -> SecretKey {
        SecretKey::from_bytes(&invite::random())
    }
    async fn pair(mode: Mode) {
        let alice = key();
        let bob = key();
        let mut a = create(Start::Host, alice.clone(), mode, "Alice");
        let Event::Code(code, port) = event(&mut a).await else {
            panic!()
        };
        let mut b = create(
            Start::Join(code),
            bob.clone(),
            if mode.local() {
                Mode::Local(port)
            } else {
                mode
            },
            "Bob",
        );
        let Event::Knock(caller) = event(&mut a).await else {
            panic!()
        };
        assert_eq!(caller, "Bob");
        assert!(
            timeout(Duration::from_millis(200), b.events.recv())
                .await
                .is_err()
        );
        a.tx.send(Action::Approve(true)).await.unwrap();
        assert!(matches!(event(&mut a).await, Event::Live(_, None)));
        assert!(matches!(event(&mut b).await, Event::Live(_, None)));
        let uid = Uuid::new_v4();
        assert!(a.send(Packet::Chat(uid, "roundtrip".into())));
        assert!(matches!(event(&mut b).await,Event::Packet(Packet::Chat(id,_)) if id==uid));
        b.send(Packet::Receipt(uid));
        assert!(matches!(event(&mut a).await,Event::Packet(Packet::Receipt(id)) if id==uid));
        let mut decoded = [0, 0];
        let mut peak = [0f32; 2];
        let mut worst = [0f32; 2];
        let mut seen = [false; 2];
        let mut video_received = [false; 2];
        let mut next = interval(Duration::from_millis(20));
        next.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        for seq in 0..230u32 {
            next.tick().await;
            for (i, s) in [&mut a, &mut b].into_iter().enumerate() {
                if seq < 200 {
                    let pcm: Vec<f32> = (0..960u32)
                        .map(|n| {
                            if (45..136).contains(&seq) {
                                0.
                            } else {
                                ((n + 960 * seq) as f32 * (if i == 0 { 0.037 } else { 0.049 }))
                                    .sin()
                                    * 0.2
                            }
                        })
                        .collect();
                    let payload = vesper_audio::encode_test(&pcm, seq + i as u32 * 50000).unwrap();
                    s.sound.try_send(payload).unwrap();
                    if seq % 17 == 0 {
                        let image = Arc::new(Frame {
                            width: 1280,
                            height: 720,
                            rgba: [50, seq as u8, 130, 255].repeat(1280 * 720),
                        });
                        let _ = s.video.try_send((uid, image));
                    }
                }
                if s.frames.borrow().is_some() {
                    video_received[i] = true;
                }
                while let Ok(packet) = s.audio.as_mut().unwrap().try_recv() {
                    let num = u32::from_be_bytes(packet[2..6].try_into().unwrap()) % 50000;
                    let samples = vesper_audio::decode_test(&packet).unwrap();
                    let rms =
                        (samples.iter().map(|x| x * x).sum::<f32>() / samples.len() as f32).sqrt();
                    peak[i] = peak[i].max(rms);
                    if (96..130).contains(&num) {
                        worst[i] = worst[i].max(rms);
                        seen[i] = true;
                    }
                    decoded[i] += 1;
                }
            }
        }
        println!(
            "Two-way Opus and 720p, forced relay = {}. Decoded {decoded:?} of 200 each, peak RMS {peak:?}, max quiet RMS {worst:?}, video {video_received:?}",
            matches!(mode, Mode::Relay)
        );
        assert!(decoded.iter().all(|v| *v >= 160));
        assert!(peak.iter().all(|v| *v > 0.04));
        assert!(worst.iter().all(|v| *v < 0.003));
        assert_eq!(seen, [true, true]);
        assert_eq!(video_received, [true, true]);
        a.tx.send(Action::Add).await.unwrap();
        let Event::Card(id, route) = event(&mut b).await else {
            panic!()
        };
        assert_eq!(id, alice.public().to_string());
        assert_eq!(route, port);
        drop(a);
        let closed = timeout(Duration::from_secs(5), async {
            while let Some(e) = b.events.recv().await {
                if let Event::Closed(_) = e {
                    return true;
                }
            }
            false
        })
        .await
        .unwrap();
        assert!(closed);
    }
    #[tokio::test]
    async fn two_way_local() {
        pair(Mode::Local(0)).await;
    }
    #[tokio::test]
    #[ignore = "Uses the real public relay with synthetic data only"]
    async fn two_way_relay() {
        pair(Mode::Relay).await;
    }
    #[tokio::test]
    #[ignore = "Uses the production discovery route with synthetic data only"]
    async fn two_way_online() {
        pair(Mode::Online).await;
    }
    #[tokio::test]
    async fn decline_never_goes_live() {
        let mut a = create(Start::Host, key(), Mode::Local(0), "Alex");
        let Event::Code(code, port) = event(&mut a).await else {
            panic!()
        };
        let mut b = create(Start::Join(code), key(), Mode::Local(port), "Guest");
        assert!(matches!(event(&mut a).await, Event::Knock(_)));
        a.tx.send(Action::Approve(false)).await.unwrap();
        for s in [&mut a, &mut b] {
            assert!(matches!(
                timeout(Duration::from_secs(4), s.events.recv())
                    .await
                    .unwrap(),
                Some(Event::Closed(_))
            ));
        }
    }
    #[test]
    fn control_limits() {
        let id = Uuid::new_v4();
        assert!(!Packet::Chat(id, "x".repeat(4001)).valid());
        assert!(!Packet::Reaction(id, "surprise".into()).valid());
        assert_eq!(name(" \r \n "), "Guest");
    }
}
#[cfg(test)]
mod contacts_test {
    use super::*;
    #[tokio::test]
    async fn saved_friend_rejects_others_and_uses_local_alias() {
        let a = SecretKey::from_bytes(&invite::random());
        let b = SecretKey::from_bytes(&invite::random());
        let book = vec![(b.public().to_string(), "Trusted contact".into())];
        let mut saved = Session::start(
            Start::Listen(book),
            "Alice".into(),
            a.clone(),
            Mode::Local(0),
        );
        let Event::Listening(port) = saved.events.recv().await.unwrap() else {
            panic!()
        };
        let dial = |key| {
            Session::start(
                Start::Dial(a.public().to_string(), port),
                "Untrusted label".into(),
                key,
                Mode::Local(0),
            )
        };
        let other = dial(SecretKey::from_bytes(&invite::random()));
        assert!(
            timeout(Duration::from_millis(400), saved.events.recv())
                .await
                .is_err()
        );
        drop(other);
        let mut authorized = dial(b.clone());
        let Event::Knock(label) = timeout(Duration::from_secs(5), saved.events.recv())
            .await
            .unwrap()
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(label, "Trusted contact");
        saved.tx.try_send(Action::Approve(true)).unwrap();
        let Event::Live(_, Some(id)) = timeout(Duration::from_secs(5), saved.events.recv())
            .await
            .unwrap()
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(id, b.public().to_string());
        let Event::Live(_, Some(id)) = timeout(Duration::from_secs(5), authorized.events.recv())
            .await
            .unwrap()
            .unwrap()
        else {
            panic!()
        };
        assert_eq!(id, a.public().to_string());
    }
}
