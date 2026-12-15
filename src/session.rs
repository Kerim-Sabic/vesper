use crate::{files, media};
use anyhow::{Context, Result, bail, ensure};
use axum::extract::ws::{Message, WebSocket};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use bytes::Bytes;
use iroh::{
    Endpoint, EndpointAddr, EndpointId, RelayMode, RelayUrl,
    endpoint::{Connection, RecvStream, SendStream, presets},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::{
    sync::atomic::{AtomicU8, Ordering},
    time::Duration,
};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::UdpSocket,
    sync::mpsc,
    time::{interval, timeout},
};
use uuid::Uuid;

const ALPN: &[u8] = b"vesper/call/3";
const MAX_CONTROL: usize = 64 * 1024;
const INVITE_LIFE: Duration = Duration::from_secs(600);
type Output = mpsc::Sender<Message>;
type Link = (Connection, SendStream, RecvStream);

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Mode {
    Online,
    LocalTest,
    RelayTest,
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Start {
    Host { saved: Option<Saved> },
    Join { code: String, saved: Option<Saved> },
}

#[derive(Deserialize)]
struct Saved {
    peer: String,
    key: String,
}
struct Contact {
    peer: EndpointId,
    key: iroh::SecretKey,
}
impl Saved {
    fn open(self) -> Result<Contact> {
        Ok(Contact {
            peer: self.peer.parse()?,
            key: crate::phone::unseal(&self.key)?,
        })
    }
}
#[derive(Clone, Copy)]
struct Parties {
    local: EndpointId,
    remote: EndpointId,
    mode: Mode,
}

fn card_text(from: EndpointId, to: EndpointId, address: &str) -> String {
    format!("vesper/card/1 {from} {to} {address}")
}
fn check_card(p: Parties, address: &str, proof: &str) -> Result<()> {
    let id = crate::phone::address(address, p.mode)?.id;
    let bytes = URL_SAFE_NO_PAD.decode(proof)?;
    id.verify(
        card_text(p.remote, p.local, address).as_bytes(),
        &iroh::Signature::from_bytes(bytes.as_slice().try_into()?),
    )?;
    Ok(())
}
fn binding(from: EndpointId, to: EndpointId, contact: EndpointId) -> String {
    format!("vesper/answer/1 {from} {to} {contact}")
}

#[derive(Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Event {
    Profile {
        name: String,
        cover: String,
    },
    State {
        call: bool,
        mic: bool,
        camera: bool,
        screen: bool,
        sound: bool,
    },
    Chat {
        text: String,
    },
    Rtc {
        kind: String,
        sdp: String,
    },
    Seen {
        id: String,
    },
    Report {
        width: u32,
        height: u32,
        fps: Option<f64>,
        mbps: Option<f64>,
    },
    Card {
        address: String,
        proof: String,
    },
    Health {
        loss: f64,
        jitter: f64,
    },
    Lens {
        kind: String,
        id: String,
        x: f64,
        y: f64,
    },
    Ping,
}

fn control(data: &[u8]) -> Result<Event> {
    ensure!(data.len() <= MAX_CONTROL);
    let event: Event = serde_json::from_slice(data)?;
    match &event {
        Event::Profile { name, cover } => ensure!(
            !name.trim().is_empty()
                && name.len() <= 128
                && !name.chars().any(char::is_control)
                && matches!(cover.as_str(), "lookout" | "orbit" | "sundown")
        ),
        Event::Chat { text } => ensure!(!text.trim().is_empty() && text.len() <= 16_000),
        Event::Rtc { kind, sdp } => {
            ensure!(matches!(kind.as_str(), "offer" | "answer") && sdp.starts_with("v=0"));
            // The only ICE path is our local, Rust-owned endpoint.
            ensure!(
                !sdp.lines()
                    .any(|line| line.trim().to_ascii_lowercase().starts_with("a=candidate:"))
            );
        }
        Event::Card { address, proof } => {
            ensure!(proof.len() == 86);
            ensure!(address.len() <= 256 && address.is_ascii() && address.contains('@'))
        }
        Event::Health { loss, jitter } => {
            ensure!((0.0..=1.0).contains(loss) && jitter.is_finite() && *jitter >= 0.0)
        }
        Event::Lens { kind, id, x, y } => ensure!(
            [kind, id].iter().all(|s| s.len() <= 64 && s.is_ascii())
                && [x, y].iter().all(|n| **n >= 0.0 && **n <= 1.0)
        ),
        Event::Seen { id } => ensure!(id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())),
        _ => (),
    }
    Ok(event)
}

fn msg(value: serde_json::Value) -> Message {
    Message::Text(value.to_string().into())
}

pub(crate) fn invitation(id: EndpointId, key: &[u8; 16], route: &str) -> String {
    let mut data = Vec::from(*id.as_bytes());
    data.extend_from_slice(key);
    data.extend_from_slice(route.as_bytes());
    format!("V1-{}", URL_SAFE_NO_PAD.encode(data))
}

pub(crate) fn parse(code: &str, mode: Mode) -> Result<(EndpointAddr, [u8; 16])> {
    ensure!(code.len() <= 512);
    let bytes =
        URL_SAFE_NO_PAD.decode(code.trim().strip_prefix("V1-").context("Invite format")?)?;
    ensure!(bytes.len() > 48);
    let id = EndpointId::from_bytes(bytes[..32].try_into()?)?;
    let route = std::str::from_utf8(&bytes[48..])?;
    let address = if mode == Mode::LocalTest {
        let port: u16 = route.parse()?;
        ensure!(port > 0);
        EndpointAddr::new(id).with_ip_addr(([127, 0, 0, 1], port).into())
    } else {
        let relay: RelayUrl = route.parse()?;
        ensure!(
            RelayMode::Default.relay_map().contains(&relay),
            "Unknown relay"
        );
        EndpointAddr::new(id).with_relay_url(relay)
    };
    Ok((address, bytes[32..48].try_into()?))
}

async fn endpoint(mode: Mode, host: bool) -> Result<Endpoint> {
    // The call endpoint is ephemeral, separate from the opt-in ringing listener.
    let mut builder = Endpoint::builder(presets::Minimal);
    builder = match mode {
        Mode::LocalTest => builder.clear_ip_transports().bind_addr("127.0.0.1:0")?,
        Mode::Online => builder.relay_mode(RelayMode::Default),
        Mode::RelayTest => builder.clear_ip_transports().relay_mode(RelayMode::Default),
    };
    if host {
        builder = builder.alpns(vec![ALPN.to_vec()]);
    }
    Ok(builder.bind().await?)
}

async fn host(
    ep: &Endpoint,
    mode: Mode,
    out: &Output,
    key: [u8; 16],
    saved: Option<&Contact>,
) -> Result<Link> {
    let route = if mode == Mode::LocalTest {
        ep.bound_sockets()
            .first()
            .context("No test socket")?
            .port()
            .to_string()
    } else {
        timeout(Duration::from_secs(20), ep.online())
            .await
            .context("Relay unreachable")?;
        ep.addr()
            .relay_urls()
            .next()
            .context("Relay unavailable")?
            .to_string()
    };
    let code = invitation(ep.id(), &key, &route);
    let proof =
        saved.map(|s| crate::phone::sign_ring(ep.secret_key(), s.key.public(), s.peer, &code));
    out.send(msg(
        json!({"type":"invite","code":code,"proof":proof,"seconds":INVITE_LIFE.as_secs()}),
    ))
    .await?;
    timeout(INVITE_LIFE, accept(ep, key, None, saved))
        .await
        .context("Code expired")?
}
async fn accept(
    ep: &Endpoint,
    key: [u8; 16],
    expected: Option<EndpointId>,
    saved: Option<&Contact>,
) -> Result<Link> {
    loop {
        let incoming = ep.accept().await.context("Endpoint closed")?;
        let attempt = async {
            let c = incoming.await?;
            ensure!(expected.is_none_or(|id| id == c.remote_id()));
            let (mut tx, mut rx) = c.accept_bi().await?;
            let mut proof = [0u8; 16];
            rx.read_exact(&mut proof).await?;
            ensure!(proof == key, "Wrong invite");
            if let Some(s) = saved {
                let mut sig = [0u8; 64];
                rx.read_exact(&mut sig).await?;
                s.peer.verify(
                    binding(c.remote_id(), ep.id(), s.key.public()).as_bytes(),
                    &iroh::Signature::from_bytes(&sig),
                )?;
            }
            tx.write_all(b"V1").await?;
            Ok::<Link, anyhow::Error>((c, tx, rx))
        };
        if let Ok(Ok(link)) = timeout(Duration::from_secs(6), attempt).await {
            return Ok(link);
        }
    }
}

async fn join(
    ep: &Endpoint,
    addr: EndpointAddr,
    key: [u8; 16],
    saved: Option<&Contact>,
) -> Result<Link> {
    let expected = addr.id;
    let c = ep.connect(addr, ALPN).await?;
    ensure!(c.remote_id() == expected);
    let (mut tx, mut rx) = c.open_bi().await?;
    tx.write_all(&key).await?;
    if let Some(s) = saved {
        let sig = s
            .key
            .sign(binding(ep.id(), c.remote_id(), s.peer).as_bytes());
        tx.write_all(&sig.to_bytes()).await?;
    }
    let mut ack = [0; 2];
    rx.read_exact(&mut ack).await?;
    ensure!(ack == *b"V1");
    Ok((c, tx, rx))
}

async fn read_events(mut rx: RecvStream, out: &Output, parties: Parties) -> Result<()> {
    loop {
        let len = timeout(Duration::from_secs(25), rx.read_u32()).await?? as usize;
        ensure!((1..=MAX_CONTROL).contains(&len));
        let mut data = vec![0; len];
        timeout(Duration::from_secs(15), rx.read_exact(&mut data)).await??;
        let event = control(&data)?;
        if let Event::Card {
            ref address,
            ref proof,
        } = event
            && check_card(parties, address, proof).is_err()
        {
            continue;
        }
        if !matches!(event, Event::Ping) {
            out.send(msg(json!({"type":"peer","event":event}))).await?;
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
enum Local {
    Save { address: String, key: String },
    Recover,
    Pace { level: u8 },
}

struct Channels {
    crops: mpsc::Sender<Bytes>,
    files: mpsc::Sender<Bytes>,
    chunks: mpsc::Sender<Bytes>,
    gpu: mpsc::Sender<serde_json::Value>,
}
async fn write_events(
    mut tx: SendStream,
    c: &Connection,
    input: &mut mpsc::Receiver<Message>,
    pace: &AtomicU8,
    transfers: Channels,
    parties: Parties,
    out: &Output,
) -> Result<()> {
    let Channels {
        crops,
        files: file_tx,
        chunks,
        gpu,
    } = transfers;
    let mut tick = interval(Duration::from_secs(4));
    loop {
        let input = tokio::select! {
            item = input.recv() => match item{
                Some(value)=>value,
                None=>{
                    // Close the connection before dropping any streams. Otherwise
                    // a stream reset can look like a transient network failure.
                    c.close(0u32.into(),b"done");
                    bail!("Window closed")
                }
            },
            _ = tick.tick() => msg(json!({"type":"ping"}))
        };
        match input {
            Message::Text(text) => {
                if text.len() > MAX_CONTROL {
                    continue;
                }
                if let Ok(cmd) = serde_json::from_str::<serde_json::Value>(&text)
                    && cmd.get("type").and_then(|v| v.as_str()) == Some("gpu")
                {
                    // This capability is local. Peer JSON goes through Event, which
                    // deliberately has no variant for starting native capture.
                    gpu.send(cmd).await?;
                    continue;
                }
                // Only the local window can supply a sealed key. Never forward
                // a local command, even when its fields are malformed.
                let text = match serde_json::from_str::<Local>(&text) {
                    Ok(Local::Recover) => bail!("Media reset"),
                    Ok(Local::Pace { level }) => {
                        pace.store(level.min(3), Ordering::Relaxed);
                        continue;
                    }
                    Ok(Local::Save { key, address }) => {
                        let key = crate::phone::unseal(&key)?;
                        ensure!(crate::phone::address(&address, parties.mode)?.id == key.public());
                        let proof = URL_SAFE_NO_PAD.encode(
                            key.sign(card_text(parties.local, parties.remote, &address).as_bytes())
                                .to_bytes(),
                        );
                        serde_json::to_string(&Event::Card { address, proof })?.into()
                    }
                    Err(_) => {
                        if matches!(control(text.as_bytes())?, Event::Card { .. }) {
                            continue;
                        }
                        text
                    }
                };
                tx.write_u32(text.len() as u32).await?;
                tx.write_all(text.as_bytes()).await?;
            }
            Message::Binary(bytes) => {
                if bytes.starts_with(&CHUNK) {
                    if bytes.len() <= CHUNK_LIMIT {
                        chunks.send(bytes).await?;
                    }
                } else if bytes.starts_with(&[255, 255]) {
                    if valid_crop(&bytes) {
                        let _ = crops.try_send(bytes);
                    }
                } else if file_tx.try_send(bytes).is_err() {
                    out.send(msg(json!({"type":"fileError"}))).await?;
                }
            }
            _ => (),
        }
    }
}

const CROP_LIMIT: usize = 34 + 2 * 1024 * 1024;
fn valid_crop(b: &[u8]) -> bool {
    (42..=CROP_LIMIT).contains(&b.len())
        && b.starts_with(&[255, 255])
        && b[2..34].iter().all(u8::is_ascii_hexdigit)
        && b[34..].starts_with(b"\x89PNG\r\n\x1a\n")
}
// One ordered low-priority stream per direction for all disk transfers.
// Snapshots and native video use separate bounded streams to avoid blocking calls.
const CHUNK: [u8; 2] = [255, 253];
const CHUNK_LIMIT: usize = 512 * 1024;
// A paused transfer can remain idle for hours. Reserve zero as a heartbeat
// on an already-open transfer stream, with three missed beats of slack.
const CHUNK_HEARTBEAT: Duration = Duration::from_secs(20);
const CHUNK_DEADLINE: Duration = Duration::from_secs(80);
const FRAME_LIMIT: usize = crate::gpu::MAX_FRAME;
async fn write_chunks(
    c: &Connection,
    mut input: mpsc::Receiver<Bytes>,
    pace: &AtomicU8,
) -> Result<()> {
    let mut stream: Option<SendStream> = None;
    loop {
        let next = if let Some(tx) = stream.as_mut() {
            match timeout(CHUNK_HEARTBEAT, input.recv()).await {
                Ok(next) => next,
                Err(_) => {
                    timeout(CHUNK_DEADLINE, tx.write_u32(0)).await??;
                    continue;
                }
            }
        } else {
            input.recv().await
        };
        let Some(bytes) = next else { break };
        if stream.is_none() {
            let (mut tx, rx) = c.open_bi().await?;
            drop(rx);
            tx.set_priority(-10)?;
            tx.write_all(&CHUNK).await?;
            stream = Some(tx);
        }
        let tx = stream.as_mut().context("No transfer stream")?;
        tx.write_u32(bytes.len() as u32).await?;
        for chunk in bytes.chunks(16384) {
            tx.write_all(chunk).await?;
            if chunk.len() == 16384 {
                let ms = match pace.load(Ordering::Relaxed) {
                    0 => continue,
                    1 => 12,
                    2 => 48,
                    _ => 150,
                };
                tokio::time::sleep(Duration::from_millis(ms)).await;
            }
        }
    }
    bail!("Transfer closed")
}

async fn read_chunks(
    rx: &mut (impl tokio::io::AsyncRead + Unpin),
    out: Output,
    active: std::sync::Arc<tokio::sync::Semaphore>,
    idle: Duration,
) -> Result<()> {
    let _guard = active.try_acquire()?;
    loop {
        let n = timeout(idle, rx.read_u32()).await?? as usize;
        if n == 0 {
            continue;
        }
        ensure!((3..=CHUNK_LIMIT).contains(&n));
        let mut bytes = vec![0; n];
        timeout(Duration::from_secs(90), rx.read_exact(&mut bytes)).await??;
        ensure!(bytes.starts_with(&CHUNK));
        out.send(Message::Binary(bytes.into())).await?;
    }
}

async fn incoming_stream(
    mut rx: RecvStream,
    out: Output,
    active: std::sync::Arc<tokio::sync::Semaphore>,
) -> Result<()> {
    let prefix = timeout(Duration::from_secs(6), rx.read_u16())
        .await??
        .to_be_bytes();
    if prefix == CHUNK {
        return read_chunks(&mut rx, out, active, CHUNK_DEADLINE).await;
    }
    let limit = match prefix {
        [255, 255] => CROP_LIMIT,
        [255, 254] => FRAME_LIMIT,
        _ => bail!("Unknown stream"),
    };
    let data = timeout(Duration::from_secs(10), rx.read_to_end(limit - 2)).await??;
    let mut b = Vec::with_capacity(2 + data.len());
    b.extend(prefix);
    b.extend(data);
    // The preview bit is for locally generated video only.
    if (prefix == crate::gpu::MAGIC && b.len() >= crate::gpu::HEADER && b[3] & 4 == 0)
        || valid_crop(&b)
    {
        out.send(Message::Binary(b.into())).await?;
    }
    Ok(())
}
async fn read_extras(c: &Connection, out: &Output) -> Result<()> {
    let active = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
    let mut tasks = tokio::task::JoinSet::new();
    loop {
        tokio::select! {
            pair=c.accept_bi(),if tasks.len()<10=>{
                let (tx,rx)=pair?;
                drop(tx);
                tasks.spawn(incoming_stream(rx,out.clone(),active.clone()));
            }
            Some(_)=tasks.join_next(),if !tasks.is_empty()=>{}
        }
    }
}
async fn write_crops(c: &Connection, mut input: mpsc::Receiver<Bytes>) -> Result<()> {
    while let Some(bytes) = input.recv().await {
        let (mut tx, rx) = c.open_bi().await?;
        drop(rx);
        tx.set_priority(-2)?;
        if matches!(
            timeout(Duration::from_secs(8), tx.write_all(&bytes)).await,
            Ok(Ok(_))
        ) {
            let _ = tx.finish();
        }
    }
    bail!("Lens closed")
}

async fn read_files(c: &Connection, out: &Output) -> Result<()> {
    loop {
        out.send(Message::Binary(files::receive(c).await?)).await?;
    }
}

async fn write_files(
    c: &Connection,
    pace: &AtomicU8,
    mut input: mpsc::Receiver<Bytes>,
    out: &Output,
) -> Result<()> {
    while let Some(bytes) = input.recv().await {
        let status = match files::send(c.clone(), bytes, pace).await {
            Ok(file) => json!({"type":"sent","file":file}),
            Err(_) => json!({"type":"fileError"}),
        };
        out.send(msg(status)).await?;
    }
    bail!("File sender closed")
}

async fn routes(c: &Connection, out: &Output) -> Result<()> {
    let mut tick = interval(Duration::from_secs(2));
    loop {
        tick.tick().await;
        let state = c.paths().iter().find(|p| p.is_selected()).map(
            |path| json!({"type":"route","relay":path.is_relay(),"ms":path.rtt().as_millis()}),
        );
        if let Some(state) = state {
            out.send(msg(state)).await?;
        }
    }
}

async fn run(
    mode: Mode,
    start: Start,
    mut input: mpsc::Receiver<Message>,
    out: &Output,
) -> Result<()> {
    let (target, saved) = match start {
        Start::Host { saved } => (None, saved),
        Start::Join { code, saved } => (Some(parse(&code, mode).context("Invalid code")?), saved),
    };
    let initiator = target.is_none();
    let saved = saved.map(Saved::open).transpose()?;
    let ep = endpoint(mode, initiator)
        .await
        .context("Could not start network")?;
    let key = target
        .as_ref()
        .map(|t| t.1)
        .unwrap_or_else(|| *Uuid::new_v4().as_bytes());
    let mut link = match &target {
        Some((addr, _)) => timeout(
            Duration::from_secs(24),
            join(&ep, addr.clone(), key, saved.as_ref()),
        )
        .await
        .context("Connection timed out")?
        .context("Could not join")?,
        None => host(&ep, mode, out, key, saved.as_ref()).await?,
    };
    // Both ephemeral identities stay alive for the duration of this call.
    // Reusing a leaked invite alone cannot enter a reconnecting session.
    let peer = link.0.remote_id();
    let parties = Parties {
        local: ep.id(),
        remote: peer,
        mode,
    };
    let mut attempts = 0;
    let mut last = tokio::time::Instant::now();
    loop {
        let (c, tx, rx) = link;
        let _ = live_call(
            &c,
            (tx, rx),
            &mut input,
            out,
            initiator,
            attempts > 0,
            parties,
        )
        .await;
        if !input.is_closed() && c.close_reason().is_none() {
            // A stream reset can arrive just before a remote close packet.
            let _ = timeout(Duration::from_millis(180), c.closed()).await;
        }
        let left = matches!(c.close_reason(),Some(iroh::endpoint::ConnectionError::ApplicationClosed(ref why)) if why.error_code==0u32.into());
        if input.is_closed() || left {
            c.close(0u32.into(), b"done");
            break;
        }
        c.close(1u32.into(), b"retry");
        if last.elapsed() > Duration::from_secs(90) {
            attempts = 0;
        }
        attempts += 1;
        if attempts > 3 {
            break;
        }
        last = tokio::time::Instant::now();
        out.send(msg(json!({"type":"recovering"}))).await?;
        let retry = async {
            if let Some((addr, _)) = &target {
                loop {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                    if let Ok(Ok(next)) = timeout(
                        Duration::from_secs(7),
                        join(&ep, addr.clone(), key, saved.as_ref()),
                    )
                    .await
                    {
                        return Ok::<_, anyhow::Error>(next);
                    }
                }
            } else {
                accept(&ep, key, Some(peer), saved.as_ref()).await
            }
        };
        let wait = timeout(Duration::from_secs(40), retry);
        tokio::pin!(wait);
        link = loop {
            tokio::select! {
                result=&mut wait=>break result.context("Recovery timed out")??,
                input=input.recv()=>if input.is_none(){return Ok(());}
            }
        };
        // Discard stale media descriptions and pending actions on the old link.
        while input.try_recv().is_ok() {}
    }
    ep.close().await;
    bail!("Call ended")
}
async fn live_call(
    c: &Connection,
    streams: (SendStream, RecvStream),
    input: &mut mpsc::Receiver<Message>,
    out: &Output,
    initiator: bool,
    resumed: bool,
    parties: Parties,
) -> Result<()> {
    let (tx, rx) = streams;
    let udp = UdpSocket::bind("127.0.0.1:0").await?;
    let port = udp.local_addr()?.port();
    let adapter = media::adapter_socket().await;
    let alternate = adapter
        .as_ref()
        .and_then(|s| s.local_addr().ok())
        .map(|addr| json!({"ip":addr.ip().to_string(),"port":addr.port()}));
    let (file_tx, file_rx) = mpsc::channel(1);
    let (crop_tx, crop_rx) = mpsc::channel(1);
    let (chunks, chunk_rx) = mpsc::channel(8);
    let (gpu, gpu_rx) = mpsc::channel(4);
    let transfers = Channels {
        files: file_tx,
        crops: crop_tx,
        chunks,
        gpu,
    };
    let pace = AtomicU8::new(0);
    out.send(msg(
        json!({"type":"paired","resumed":resumed,"initiator":initiator,"port":port,"alternate":alternate}),
    ))
    .await?;
    // Schedule media separately so flushing a large file to the webview
    // cannot stall the real-time packet loop. JoinSet cancels on drop.
    let mut live = tokio::task::JoinSet::new();
    let channel = c.clone();
    live.spawn(async move { media::bridge(&channel, udp, adapter).await });
    let result = tokio::select! {
        res=live.join_next()=>res.context("Media task ended")??,
        res=read_events(rx,out,parties)=>res,
        res=write_events(tx,c,input,&pace,transfers,parties,out)=>res,
        res=read_extras(c,out)=>res,
        res=write_chunks(c,chunk_rx,&pace)=>res,
        res=crate::gpu::run(c,gpu_rx,out,&pace)=>res,
        res=write_crops(c,crop_rx)=>res,
        res=read_files(c,out)=>res,
        res=write_files(c,&pace,file_rx,out)=>res,
        res=routes(c,out)=>res,
        _=c.closed()=>Err(anyhow::anyhow!("Call ended")),
    };
    live.abort_all();
    result.context("Connection closed")
}

pub async fn serve(mut socket: WebSocket, mode: Mode) {
    let Ok(Some(Ok(Message::Text(data)))) = timeout(Duration::from_secs(15), socket.recv()).await
    else {
        return;
    };
    if data.len() > 4096 {
        return;
    }
    let Ok(start) = serde_json::from_str(&data) else {
        return;
    };
    let (input, rx) = mpsc::channel(8);
    let (out, mut output) = mpsc::channel(8);
    let task = run(mode, start, rx, &out);
    tokio::pin!(task);
    loop {
        tokio::select! {
            result=&mut task=>{
                let text=match result {
                    Err(ref e) if e.to_string().contains("Invalid code")=>"Invalid invite. Paste the full code your friend sent.",
                    Err(ref e) if e.to_string().contains("Recovery timed out")=>"Reconnection timed out. Call again when you are both online.",
                    Err(ref e) if e.to_string().contains("expired")=>"The invite expired. Create a new one.",
                    Err(ref e) if e.to_string().contains("Relay")=>"Could not reach the relay. Check your internet connection and try again.",
                    Err(ref e) if e.to_string().starts_with("Connection closed") || e.to_string()=="Call ended"=>"Your friend disconnected.",
                    _=>"Could not connect. Ask your friend for a fresh invite and keep both apps open.",
                };
                let _=socket.send(msg(json!({"type":"ended","reason":text}))).await;
                return;
            }
            // Reserve space before reading. A burst of transfer ACKs must
            // apply backpressure without hanging up an otherwise healthy call.
            item=async {
                let _slot=input.reserve().await.ok()?;
                socket.recv().await
            }=>match item {
                Some(Ok(m @ (Message::Text(_)|Message::Binary(_))))=>{
                    if input.try_send(m).is_err(){break;}
                }
                Some(Ok(Message::Ping(_)|Message::Pong(_)))=>(),
                _=>break,
            },
            Some(item)=output.recv()=>if socket.send(item).await.is_err(){break;},
        }
    }
    // A local window was closed. Dropping the input channel wakes the
    // control writer. Let the session notify the far end before cancellation.
    drop(input);
    let _ = timeout(Duration::from_secs(2), &mut task).await;
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn idle_transfer_expires_and_heartbeat_allows_paused_resume() {
        let active = std::sync::Arc::new(tokio::sync::Semaphore::new(1));
        let (out, mut got) = mpsc::channel(1);
        let (mut stalled, mut rx) = tokio::io::duplex(16);
        stalled.write_all(&[0, 0]).await.unwrap(); // incomplete header
        let err = timeout(
            Duration::from_secs(2),
            read_chunks(
                &mut rx,
                out.clone(),
                active.clone(),
                Duration::from_millis(50),
            ),
        )
        .await
        .unwrap()
        .unwrap_err();
        assert!(err.is::<tokio::time::error::Elapsed>());
        assert_eq!(active.available_permits(), 1);
        let (mut tx, mut rx) = tokio::io::duplex(16);
        let source = async {
            for _ in 0..5 {
                tx.write_u32(0).await.unwrap();
                tokio::time::sleep(Duration::from_millis(30)).await;
            }
            tx.write_all(&[0, 0, 0, 3, 255, 253, 1]).await.unwrap();
            tx.shutdown().await.unwrap();
        };
        let (_, result) = tokio::join!(
            source,
            read_chunks(&mut rx, out, active.clone(), Duration::from_millis(125))
        );
        assert!(result.unwrap_err().is::<std::io::Error>());
        assert_eq!(active.available_permits(), 1);
        assert!(matches!(got.recv().await, Some(Message::Binary(b)) if b.as_ref()==[255,253,1]));
        assert!(got.try_recv().is_err());
    }
    #[tokio::test]
    async fn code_scopes_the_target_to_the_test_mode() {
        let ep = endpoint(Mode::LocalTest, true).await.unwrap();
        let code = invitation(ep.id(), &[1; 16], "4555");
        let (addr, key) = parse(&code, Mode::LocalTest).unwrap();
        assert_eq!(key, [1; 16]);
        assert_eq!(addr.id, ep.id());
        assert!(parse(&code, Mode::Online).is_err());
        assert!(
            parse(
                &invitation(ep.id(), &key, "https://invalid.example"),
                Mode::Online
            )
            .is_err()
        );
        assert!(parse("V1-Q", Mode::Online).is_err());
        ep.close().await;
    }
    #[test]
    fn contact_signature_cannot_move_to_a_different_call() {
        let signer = iroh::SecretKey::generate();
        let receiver = iroh::SecretKey::generate().public();
        let sender = iroh::SecretKey::generate().public();
        let parties = Parties {
            local: receiver,
            remote: sender,
            mode: Mode::LocalTest,
        };
        let addr = format!("{}@39731", signer.public());
        let sig = URL_SAFE_NO_PAD.encode(
            signer
                .sign(card_text(sender, receiver, &addr).as_bytes())
                .to_bytes(),
        );
        assert!(check_card(parties, &addr, &sig).is_ok());
        assert!(
            check_card(
                Parties {
                    local: sender,
                    ..parties
                },
                &addr,
                &sig
            )
            .is_err()
        );
        assert!(check_card(parties, &format!("{}@39732", signer.public()), &sig).is_err());
    }
    #[tokio::test]
    async fn saved_call_rejects_unexpected_responder_then_accepts_the_friend() {
        let host = endpoint(Mode::LocalTest, true).await.unwrap();
        let addr = EndpointAddr::new(host.id())
            .with_ip_addr(([127, 0, 0, 1], host.bound_sockets()[0].port()).into());
        let caller = iroh::SecretKey::generate();
        let callee = iroh::SecretKey::generate();
        let waiting = Contact {
            peer: callee.public(),
            key: caller.clone(),
        };
        let wrong = Contact {
            peer: caller.public(),
            key: iroh::SecretKey::generate(),
        };
        let right = Contact {
            peer: caller.public(),
            key: callee,
        };
        let stranger = endpoint(Mode::LocalTest, false).await.unwrap();
        let friend = endpoint(Mode::LocalTest, false).await.unwrap();
        let key = [8; 16];
        let good = async {
            assert!(
                join(&stranger, addr.clone(), key, Some(&wrong))
                    .await
                    .is_err()
            );
            join(&friend, addr, key, Some(&right)).await.unwrap()
        };
        let trial = async { tokio::join!(accept(&host, key, None, Some(&waiting)), good) };
        let (answer, _peer) = timeout(Duration::from_secs(10), trial).await.unwrap();
        assert_eq!(answer.unwrap().0.remote_id(), friend.id());
    }
    #[test]
    fn invalid_quality_and_privileged_commands_are_rejected() {
        for input in [
            r#"{"type":"recover"}"#,
            r#"{"type":"pace","level":3}"#,
            r#"{"type":"health","loss":1.1,"jitter":0.1}"#,
            r#"{"type":"lens","kind":"ask","id":"1","x":-1,"y":0}"#,
            r#"{"type":"ring","code":"1"}"#,
        ] {
            assert!(control(input.as_bytes()).is_err());
        }
        let mut bytes = vec![255, 255];
        bytes.extend_from_slice(b"0123456789abcdef0123456789abcdef");
        assert!(!valid_crop(&bytes));
        bytes.extend_from_slice(b"\x89PNG\r\n\x1a\n");
        assert!(valid_crop(&bytes));
        bytes[3] = b'G';
        assert!(!valid_crop(&bytes));
    }
    #[test]
    fn system_events_are_local_only() {
        assert!(control(br#"{"type":"invite","code":"abc"}"#).is_err());
        assert!(control(br#"{"type":"chat","text":"hey"}"#).is_ok());
        assert!(control(br#"{"type":"chat","text":" "}"#).is_err());
        assert!(control(br#"{"type":"rtc","kind":"offer","sdp":"v=0\r\na=candidate:1"}"#).is_err());
    }
}
