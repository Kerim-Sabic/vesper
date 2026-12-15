//! Vesper native file transfer over one dedicated, ordered, reliable Iroh
//! bidirectional stream.
//!
//! * Consent: the sender's offer carries only a name and a size. No file byte
//!   moves until the receiver issues `Command::Accept` with a destination the
//!   user chose. Remote names are never used as paths.
//! * Streaming: 256 KiB chunks, at most 4 unacknowledged per transfer. The
//!   receiver acknowledges a chunk only once it is written to disk, so memory
//!   stays bounded whatever the file size and however slow the disk is.
//! * Integrity: both sides hash incrementally with SHA-256. The receiver writes
//!   `<destination>.vesper-part` and moves it into place only when its own
//!   digest equals the sender's. An existing destination is never overwritten.
//! * Pause / resume / cancel from either side. After a reconnect the user sends
//!   the same file again and accepts the same destination: the receiver offers
//!   the length of its partial file, the sender proves it has the same prefix
//!   (keyed with a fresh nonce, so the prefix digest itself is never revealed)
//!   and streaming continues from there. Nothing resumes automatically.
//! * The stream gets a low priority so speech and video go first.

use anyhow::{Context, Result, bail};
use iroh::endpoint::{RecvStream, SendStream};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
use tokio::sync::mpsc;

// MoveFileW fails atomically if another application creates the target
// during the transfer. This holds even on volumes without hard links.
#[cfg(windows)]
fn publish_verified(part: &Path, dest: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileW(source: *const u16, destination: *const u16) -> i32;
    }
    let path = |p: &Path| p.as_os_str().encode_wide().chain([0]).collect::<Vec<_>>();
    let from = path(part);
    let to = path(dest);
    // Both paths are user-selected or derived locally. Keep the two
    // NUL-terminated buffers alive until the synchronous call returns.
    if unsafe { MoveFileW(from.as_ptr(), to.as_ptr()) } == 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(())
}
#[cfg(not(windows))]
fn publish_verified(part: &Path, dest: &Path) -> std::io::Result<()> {
    std::fs::hard_link(part, dest)?;
    std::fs::remove_file(part)
}

pub enum Command {
    Send(PathBuf),
    Accept(String, PathBuf),
    Pause(String),
    Resume(String),
    Cancel(String),
}

#[derive(Debug)]
pub enum Event {
    Verifying {
        id: String,
    },
    Offer {
        id: String,
        name: String,
        size: u64,
        mine: bool,
    },
    Progress {
        id: String,
        bytes: u64,
    },
    Paused {
        id: String,
        paused: bool,
    },
    Done {
        id: String,
        sha256: String,
    },
    Failed {
        id: String,
        reason: String,
    },
}

pub const CHUNK: usize = 256 * 1024;
pub const WINDOW: u64 = 4;
pub const MAX_FRAME: usize = 512 * 1024;
const PRIORITY: i32 = -10;
const MAX_OFFERS: usize = 16;
const MAX_SENDING: usize = 8;
const CONTROL: u8 = 1;
const DATA: u8 = 2;
const PART: &str = ".vesper-part";
const PROGRESS_EVERY: Duration = Duration::from_millis(100);

#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(tag = "t", rename_all = "lowercase", deny_unknown_fields)]
enum Msg {
    Offer {
        id: String,
        name: String,
        size: u64,
        nonce: String,
    },
    Want {
        id: String,
        offset: u64,
        proof: String,
    },
    Go {
        id: String,
        offset: u64,
    },
    Ack {
        id: String,
        offset: u64,
    },
    End {
        id: String,
        sha: String,
    },
    Done {
        id: String,
        ok: bool,
        sha: String,
    },
    Pause {
        id: String,
    },
    Resume {
        id: String,
    },
    Cancel {
        id: String,
        reason: String,
    },
}
impl Msg {
    fn id(&self) -> &str {
        match self {
            Msg::Offer { id, .. }
            | Msg::Want { id, .. }
            | Msg::Go { id, .. }
            | Msg::Ack { id, .. }
            | Msg::End { id, .. }
            | Msg::Done { id, .. }
            | Msg::Pause { id }
            | Msg::Resume { id }
            | Msg::Cancel { id, .. } => id,
        }
    }
}

enum Frame {
    Control(Msg),
    Data {
        id: String,
        offset: u64,
        bytes: Vec<u8>,
    },
}

pub fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 512
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}
fn valid_id(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}
fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}
fn proof(nonce: &str, prefix: &Sha256) -> String {
    let digest = prefix.clone().finalize();
    hex(&Sha256::new()
        .chain_update(b"vesper-files resume\0")
        .chain_update(nonce.as_bytes())
        .chain_update(digest)
        .finalize())
}
fn part_path(dest: &Path) -> PathBuf {
    let mut s = dest.as_os_str().to_owned();
    s.push(PART);
    PathBuf::from(s)
}
fn meta_path(dest: &Path) -> PathBuf {
    let mut s = part_path(dest).into_os_string();
    s.push(".json");
    PathBuf::from(s)
}
#[derive(Serialize, Deserialize, PartialEq)]
struct PartMeta {
    name: String,
    size: u64,
}

fn encode_control(m: &Msg) -> Vec<u8> {
    let body = serde_json::to_vec(m).expect("serializable");
    let mut out = Vec::with_capacity(5 + body.len());
    out.extend_from_slice(&((body.len() + 1) as u32).to_be_bytes());
    out.push(CONTROL);
    out.extend_from_slice(&body);
    out
}
fn encode_data(id: &str, offset: u64, bytes: &[u8]) -> Vec<u8> {
    let id = (0..16)
        .map(|i| u8::from_str_radix(&id[2 * i..2 * i + 2], 16).unwrap_or(0))
        .collect::<Vec<_>>();
    let mut out = Vec::with_capacity(5 + 24 + bytes.len());
    out.extend_from_slice(&((1 + 24 + bytes.len()) as u32).to_be_bytes());
    out.push(DATA);
    out.extend_from_slice(&id);
    out.extend_from_slice(&offset.to_be_bytes());
    out.extend_from_slice(bytes);
    out
}
fn decode(body: Vec<u8>) -> Result<Frame> {
    match body.first() {
        Some(&CONTROL) => {
            let m: Msg = serde_json::from_slice(&body[1..])?;
            if !valid_id(m.id()) {
                bail!("bad id");
            }
            Ok(Frame::Control(m))
        }
        Some(&DATA) if body.len() > 25 => {
            let id = hex(&body[1..17]);
            let offset = u64::from_be_bytes(body[17..25].try_into()?);
            let mut bytes = body;
            bytes.drain(..25);
            Ok(Frame::Data { id, offset, bytes })
        }
        _ => bail!("bad frame"),
    }
}

async fn reader(mut rx: RecvStream, frames: mpsc::Sender<Frame>) -> Result<()> {
    loop {
        let mut len = [0u8; 4];
        match rx.read_exact(&mut len).await {
            Ok(()) => {}
            Err(iroh::endpoint::ReadExactError::FinishedEarly(0)) => return Ok(()),
            Err(e) => return Err(e.into()),
        }
        let len = u32::from_be_bytes(len) as usize;
        if !(2..=MAX_FRAME).contains(&len) {
            bail!("Frame too large");
        }
        let mut body = vec![0; len];
        rx.read_exact(&mut body).await?;
        let frame = decode(body)?;
        if frames.send(frame).await.is_err() {
            return Ok(());
        }
    }
}

async fn writer(mut tx: SendStream, mut out: mpsc::UnboundedReceiver<Vec<u8>>) -> Result<()> {
    let _ = tx.set_priority(PRIORITY);
    while let Some(frame) = out.recv().await {
        tx.write_all(&frame).await?;
    }
    let _ = tx.finish();
    // Let the peer read what we queued before the stream is dropped.
    let _ = tokio::time::timeout(Duration::from_secs(2), tx.stopped()).await;
    Ok(())
}

struct Outgoing {
    name: String,
    size: u64,
    nonce: String,
    path: PathBuf,
    file: Option<tokio::fs::File>,
    hash: Sha256,
    snaps: BTreeMap<u64, Sha256>,
    sent: u64,
    acked: u64,
    running: bool,
    ended: bool,
    local_pause: bool,
    remote_pause: bool,
    checking: bool,
    shown: Instant,
}

struct Incoming {
    name: String,
    size: u64,
    nonce: String,
    dest: Option<PathBuf>,
    file: Option<tokio::fs::File>,
    hash: Sha256,
    written: u64,
    expect: u64,
    authorized: bool,
    claimed: Option<String>,
    local_pause: bool,
    remote_pause: bool,
    preparing: bool,
    shown: Instant,
}

enum Internal {
    /// Sender finished hashing the requested prefix.
    Prefix {
        id: String,
        offset: u64,
        proof: String,
        hash: Sha256,
    },
    /// Receiver finished hashing its partial file.
    Partial {
        id: String,
        dest: PathBuf,
        offset: u64,
        hash: Sha256,
    },
    ReceiverError {
        id: String,
        reason: String,
    },
}

fn hash_prefix(path: &Path, len: u64) -> Result<Sha256> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?.take(len);
    let mut hash = Sha256::new();
    let mut buf = vec![0; 1 << 20];
    let mut total = 0;
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
        total += n as u64;
    }
    if total != len {
        bail!("File shorter than expected");
    }
    Ok(hash)
}

struct Session {
    net: mpsc::UnboundedSender<Vec<u8>>,
    out: mpsc::Sender<Event>,
    inner: mpsc::UnboundedSender<Internal>,
    sending: HashMap<String, Outgoing>,
    receiving: HashMap<String, Incoming>,
    turn: usize,
}

impl Session {
    fn control(&self, m: Msg) -> Result<()> {
        self.net
            .send(encode_control(&m))
            .context("Connection closed")
    }
    async fn emit(&self, e: Event) {
        let _ = self.out.send(e).await;
    }
    async fn fail(&mut self, id: &str, reason: &str) {
        self.emit(Event::Failed {
            id: id.into(),
            reason: reason.into(),
        })
        .await;
    }
    fn progress(&self, id: &str, bytes: u64) {
        // Progress may be dropped when the GUI is behind; final states never are.
        let _ = self.out.try_send(Event::Progress {
            id: id.into(),
            bytes,
        });
    }
    async fn general(&self, reason: impl Into<String>) {
        self.emit(Event::Failed {
            id: String::new(),
            reason: reason.into(),
        })
        .await;
    }

    // ---------- local commands ----------
    async fn command(&mut self, c: Command) -> Result<()> {
        // End and Cancel share an ordered stream. Once End is queued there
        // is no way to retract it. Keep the digest until Done arrives.
        if let Command::Cancel(id) | Command::Pause(id) | Command::Resume(id) = &c
            && self.sending.get(id).is_some_and(|t| t.ended)
        {
            return Ok(());
        }
        match c {
            Command::Send(path) => self.start(path).await,
            Command::Accept(id, dest) => self.accept(id, dest).await,
            Command::Pause(id) => self.pause(&id).await,
            Command::Resume(id) => self.resume(&id).await,
            Command::Cancel(id) => {
                if !self.sending.contains_key(&id) && !self.receiving.contains_key(&id) {
                    self.general("Unknown transfer").await;
                    return Ok(());
                }
                self.control(Msg::Cancel {
                    id: id.clone(),
                    reason: "cancel".into(),
                })?;
                self.drop_transfer(&id, true).await;
                self.fail(&id, "Cancelled").await;
                Ok(())
            }
        }
    }

    async fn start(&mut self, path: PathBuf) -> Result<()> {
        if self.sending.len() >= MAX_SENDING {
            self.general("Too many files are being sent. Wait for one to finish.")
                .await;
            return Ok(());
        }
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("")
            .to_string();
        if !valid_name(&name) {
            self.general("Rename this file before sending.").await;
            return Ok(());
        }
        let file = match tokio::fs::File::open(&path).await {
            Ok(f) => f,
            Err(e) => {
                self.general(format!("Cannot open {name}: {e}")).await;
                return Ok(());
            }
        };
        let meta = file.metadata().await?;
        if !meta.is_file() {
            self.general("Only regular files can be sent.").await;
            return Ok(());
        }
        let id = uuid::Uuid::new_v4().simple().to_string();
        let nonce = uuid::Uuid::new_v4().simple().to_string();
        let size = meta.len();
        self.control(Msg::Offer {
            id: id.clone(),
            name: name.clone(),
            size,
            nonce: nonce.clone(),
        })?;
        self.sending.insert(
            id.clone(),
            Outgoing {
                name: name.clone(),
                size,
                nonce,
                path,
                file: Some(file),
                hash: Sha256::new(),
                snaps: BTreeMap::new(),
                sent: 0,
                acked: 0,
                running: false,
                ended: false,
                local_pause: false,
                remote_pause: false,
                checking: false,
                shown: Instant::now(),
            },
        );
        self.emit(Event::Offer {
            id,
            name,
            size,
            mine: true,
        })
        .await;
        Ok(())
    }

    async fn accept(&mut self, id: String, dest: PathBuf) -> Result<()> {
        let Some(t) = self.receiving.get_mut(&id) else {
            self.general("Unknown transfer").await;
            return Ok(());
        };
        if t.dest.is_some() || t.preparing {
            self.general("This file was already accepted.").await;
            return Ok(());
        }
        // No overwrite, no implicit directories.
        if dest.file_name().is_none()
            || !dest
                .parent()
                .is_some_and(|p| p.as_os_str().is_empty() || p.is_dir())
        {
            self.general("Choose a destination inside an existing folder.")
                .await;
            return Ok(());
        }
        if tokio::fs::symlink_metadata(&dest).await.is_ok() {
            self.general(format!(
                "{} already exists. Choose another name.",
                dest.display()
            ))
            .await;
            return Ok(());
        }
        let part = part_path(&dest);
        let meta = PartMeta {
            name: t.name.clone(),
            size: t.size,
        };
        let desc = meta_path(&dest);
        if [&desc, &part]
            .iter()
            .any(|p| std::fs::symlink_metadata(p).is_ok_and(|m| !m.file_type().is_file()))
            || std::fs::metadata(&desc).is_ok_and(|m| m.len() > 4096 || !part.exists())
        {
            self.general("This location already contains other data. Choose another name.")
                .await;
            return Ok(());
        }
        let existing = std::fs::read(meta_path(&dest))
            .ok()
            .and_then(|b| serde_json::from_slice::<PartMeta>(&b).ok());
        let part_len = std::fs::metadata(&part).ok().map(|m| m.len());
        match (part_len, existing) {
            (Some(len), Some(m)) if m == meta && len <= t.size => {
                // A partial file from an earlier attempt: hash it off the event loop.
                t.preparing = true;
                let inner = self.inner.clone();
                tokio::task::spawn_blocking(move || {
                    let _ = inner.send(match hash_prefix(&part, len) {
                        Ok(hash) => Internal::Partial {
                            id,
                            dest,
                            offset: len,
                            hash,
                        },
                        Err(e) => Internal::ReceiverError {
                            id,
                            reason: format!("Cannot read the partial file: {e}"),
                        },
                    });
                });
            }
            (Some(_), _) => {
                self.general(format!(
                    "{} already exists. Remove it or choose another name.",
                    part.display()
                ))
                .await;
            }
            (None, _) => {
                let opened = async {
                    let file = tokio::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(&part)
                        .await?;
                    let mut info = tokio::fs::OpenOptions::new()
                        .write(true)
                        .create_new(true)
                        .open(meta_path(&dest))
                        .await?;
                    info.write_all(&serde_json::to_vec(&meta)?).await?;
                    info.flush().await?;
                    anyhow::Ok(file)
                }
                .await;
                match opened {
                    Ok(file) => {
                        t.file = Some(file);
                        t.dest = Some(dest);
                        t.hash = Sha256::new();
                        t.written = 0;
                        self.want(&id)?;
                    }
                    Err(e) => self.general(format!("Cannot write there: {e}")).await,
                }
            }
        }
        Ok(())
    }

    fn want(&mut self, id: &str) -> Result<()> {
        let Some(t) = self.receiving.get_mut(id) else {
            return Ok(());
        };
        if t.dest.is_none() || t.local_pause || t.remote_pause {
            return Ok(());
        }
        t.authorized = false;
        let m = Msg::Want {
            id: id.into(),
            offset: t.written,
            proof: proof(&t.nonce, &t.hash),
        };
        self.control(m)
    }

    async fn pause(&mut self, id: &str) -> Result<()> {
        if let Some(t) = self.sending.get_mut(id) {
            t.local_pause = true;
            t.running = false;
        } else if let Some(t) = self.receiving.get_mut(id) {
            t.local_pause = true;
        } else {
            self.general("Unknown transfer").await;
            return Ok(());
        }
        self.control(Msg::Pause { id: id.into() })?;
        self.emit(Event::Paused {
            id: id.into(),
            paused: true,
        })
        .await;
        Ok(())
    }

    async fn resume(&mut self, id: &str) -> Result<()> {
        let still = if let Some(t) = self.sending.get_mut(id) {
            t.local_pause = false;
            t.remote_pause
        } else if let Some(t) = self.receiving.get_mut(id) {
            t.local_pause = false;
            t.remote_pause
        } else {
            self.general("Unknown transfer").await;
            return Ok(());
        };
        self.control(Msg::Resume { id: id.into() })?;
        self.emit(Event::Paused {
            id: id.into(),
            paused: still,
        })
        .await;
        if !still {
            self.want(id)?;
        }
        Ok(())
    }

    async fn drop_transfer(&mut self, id: &str, delete_part: bool) {
        self.sending.remove(id);
        if let Some(t) = self.receiving.remove(id) {
            drop(t.file);
            if let (true, Some(dest)) = (delete_part, t.dest) {
                let _ = tokio::fs::remove_file(part_path(&dest)).await;
                let _ = tokio::fs::remove_file(meta_path(&dest)).await;
            }
        }
    }

    // ---------- messages from the peer ----------
    async fn remote(&mut self, m: Msg) -> Result<()> {
        let id = m.id().to_string();
        match m {
            Msg::Offer {
                id,
                name,
                size,
                nonce,
            } => {
                if self.receiving.contains_key(&id) || self.sending.contains_key(&id) {
                    return Ok(());
                }
                if !valid_name(&name) || nonce.len() > 64 || self.receiving.len() >= MAX_OFFERS {
                    return self.control(Msg::Cancel {
                        id,
                        reason: "refused".into(),
                    });
                }
                self.receiving.insert(
                    id.clone(),
                    Incoming {
                        name: name.clone(),
                        size,
                        nonce,
                        dest: None,
                        file: None,
                        hash: Sha256::new(),
                        written: 0,
                        expect: 0,
                        authorized: false,
                        claimed: None,
                        local_pause: false,
                        remote_pause: false,
                        preparing: false,
                        shown: Instant::now(),
                    },
                );
                self.emit(Event::Offer {
                    id,
                    name,
                    size,
                    mine: false,
                })
                .await;
            }
            Msg::Cancel { reason, .. } => {
                if self.sending.contains_key(&id) || self.receiving.contains_key(&id) {
                    self.drop_transfer(&id, true).await;
                    let why = match reason.as_str() {
                        "cancel" => "Cancelled by your friend",
                        "refused" => "Your friend's app refused this file",
                        "mismatch" => "The files did not match",
                        _ => "Stopped by your friend",
                    };
                    self.fail(&id, why).await;
                }
            }
            Msg::Pause { .. } => {
                if let Some(t) = self.sending.get_mut(&id) {
                    t.remote_pause = true;
                    t.running = false;
                } else if let Some(t) = self.receiving.get_mut(&id) {
                    t.remote_pause = true;
                } else {
                    return Ok(());
                }
                self.emit(Event::Paused { id, paused: true }).await;
            }
            Msg::Resume { .. } => {
                let mine = if let Some(t) = self.sending.get_mut(&id) {
                    t.remote_pause = false;
                    t.local_pause
                } else if let Some(t) = self.receiving.get_mut(&id) {
                    t.remote_pause = false;
                    t.local_pause
                } else {
                    return Ok(());
                };
                self.emit(Event::Paused {
                    id: id.clone(),
                    paused: mine,
                })
                .await;
                if !mine {
                    self.want(&id)?;
                }
            }
            Msg::Want {
                offset,
                proof: their,
                ..
            } => {
                let Some(t) = self.sending.get_mut(&id) else {
                    return self.control(Msg::Cancel {
                        id,
                        reason: "unknown".into(),
                    });
                };
                t.remote_pause = false;
                t.running = false;
                if t.local_pause {
                    return self.control(Msg::Pause { id });
                }
                if offset > t.size {
                    return self.start_from(&id, 0, Sha256::new());
                }
                if let Some(h) = t
                    .snaps
                    .get(&offset)
                    .cloned()
                    .or_else(|| (offset == 0).then(Sha256::new))
                {
                    let ok = proof(&t.nonce, &h) == their;
                    return self.start_from(
                        &id,
                        if ok { offset } else { 0 },
                        if ok { h } else { Sha256::new() },
                    );
                }
                if t.checking {
                    return Ok(());
                }
                // Hash our prefix off the event loop (e.g. after a reconnect).
                t.checking = true;
                let (path, inner, id2) = (t.path.clone(), self.inner.clone(), id.clone());
                tokio::task::spawn_blocking(move || {
                    let hash = hash_prefix(&path, offset).unwrap_or_default();
                    let _ = inner.send(Internal::Prefix {
                        id: id2,
                        offset,
                        proof: their,
                        hash,
                    });
                });
            }
            Msg::Go { offset, .. } => {
                let Some(t) = self.receiving.get_mut(&id) else {
                    return Ok(());
                };
                let Some(file) = t.file.as_mut() else {
                    return Ok(());
                };
                if offset != t.written {
                    if offset != 0 {
                        return self.control(Msg::Cancel {
                            id,
                            reason: "mismatch".into(),
                        });
                    }
                    // Sender's file differs from our partial: start over.
                    file.set_len(0).await?;
                    t.written = 0;
                    t.hash = Sha256::new();
                }
                file.seek(std::io::SeekFrom::Start(offset)).await?;
                t.expect = offset;
                t.authorized = true;
                t.claimed = None;
                let bytes = t.written;
                self.progress(&id, bytes);
                self.maybe_finish(&id).await?;
            }
            Msg::Ack { offset, .. } => {
                if let Some(t) = self.sending.get_mut(&id)
                    && offset > t.acked
                    && offset <= t.sent
                {
                    t.acked = offset;
                    t.snaps.retain(|k, _| *k >= offset);
                    if t.shown.elapsed() >= PROGRESS_EVERY || offset == t.size {
                        t.shown = Instant::now();
                        self.progress(&id, offset);
                    }
                }
            }
            Msg::End { sha, .. } => {
                if let Some(t) = self.receiving.get_mut(&id)
                    && t.authorized
                {
                    t.claimed = Some(sha);
                    self.maybe_finish(&id).await?;
                }
            }
            Msg::Done { ok, sha, .. } => {
                if let Some(t) = self.sending.remove(&id) {
                    let mine = hex(&t.hash.finalize());
                    if ok && sha == mine {
                        self.emit(Event::Done { id, sha256: mine }).await;
                    } else {
                        self.fail(&id, "Verification failed on your friend's side")
                            .await;
                    }
                }
            }
        }
        Ok(())
    }

    fn start_from(&mut self, id: &str, offset: u64, hash: Sha256) -> Result<()> {
        self.control(Msg::Go {
            id: id.into(),
            offset,
        })?;
        self.go(id, offset, hash);
        Ok(())
    }
    fn go(&mut self, id: &str, offset: u64, hash: Sha256) {
        if let Some(t) = self.sending.get_mut(id) {
            t.sent = offset;
            t.acked = offset;
            t.snaps = BTreeMap::from([(offset, hash.clone())]);
            t.hash = hash;
            t.ended = false;
            t.running = true;
            t.checking = false;
        }
    }

    async fn data(&mut self, id: String, offset: u64, bytes: Vec<u8>) -> Result<()> {
        let Some(t) = self.receiving.get_mut(&id) else {
            return Ok(());
        };
        // Chunks in flight when a resume handshake started are stale: ignore.
        if !t.authorized {
            return Ok(());
        }
        if offset != t.expect || offset + bytes.len() as u64 > t.size {
            self.control(Msg::Cancel {
                id: id.clone(),
                reason: "order".into(),
            })?;
            self.drop_transfer(&id, true).await;
            self.fail(&id, "Transfer out of order").await;
            return Ok(());
        }
        let file = t.file.as_mut().context("no file")?;
        if let Err(e) = file.write_all(&bytes).await {
            let reason = format!("Could not write to disk: {e}");
            self.control(Msg::Cancel {
                id: id.clone(),
                reason: "disk".into(),
            })?;
            self.drop_transfer(&id, true).await;
            self.fail(&id, &reason).await;
            return Ok(());
        }
        t.hash.update(&bytes);
        t.written += bytes.len() as u64;
        t.expect = t.written;
        let written = t.written;
        let show = t.shown.elapsed() >= PROGRESS_EVERY || written == t.size;
        if show {
            t.shown = Instant::now();
        }
        self.control(Msg::Ack {
            id: id.clone(),
            offset: written,
        })?;
        if show {
            self.progress(&id, written);
        }
        self.maybe_finish(&id).await
    }

    async fn maybe_finish(&mut self, id: &str) -> Result<()> {
        let Some(t) = self.receiving.get(id) else {
            return Ok(());
        };
        if !t.authorized || t.written != t.size {
            return Ok(());
        }
        let Some(claimed) = t.claimed.clone() else {
            return Ok(());
        };
        let mut t = self.receiving.remove(id).expect("present");
        let digest = hex(&t.hash.clone().finalize());
        let dest = t.dest.clone().expect("accepted");
        let part = part_path(&dest);
        if digest != claimed {
            drop(t.file.take());
            let _ = tokio::fs::remove_file(&part).await;
            let _ = tokio::fs::remove_file(meta_path(&dest)).await;
            self.control(Msg::Done {
                id: id.into(),
                ok: false,
                sha: digest,
            })?;
            self.fail(
                id,
                "Verification failed: SHA-256 did not match. Nothing was saved.",
            )
            .await;
            return Ok(());
        }
        let mut file = t.file.take().expect("open");
        file.flush().await?;
        file.sync_all().await?;
        drop(file);
        // Move into place without ever replacing an existing file.
        let from = part.clone();
        let to = dest.clone();
        let placed = tokio::task::spawn_blocking(move || publish_verified(&from, &to)).await?;
        match placed {
            Ok(()) => {
                let _ = tokio::fs::remove_file(meta_path(&dest)).await;
                self.control(Msg::Done {
                    id: id.into(),
                    ok: true,
                    sha: digest.clone(),
                })?;
                self.emit(Event::Done {
                    id: id.into(),
                    sha256: digest,
                })
                .await;
            }
            Err(_) => {
                // Verified, but something now occupies the destination: keep the part.
                self.control(Msg::Done {
                    id: id.into(),
                    ok: true,
                    sha: digest,
                })?;
                self.fail(
                    id,
                    &format!(
                        "Verified, but could not save at {}. The file was kept as {}.",
                        dest.display(),
                        part.display()
                    ),
                )
                .await;
            }
        }
        Ok(())
    }

    async fn internal(&mut self, i: Internal) -> Result<()> {
        match i {
            Internal::Prefix {
                id,
                offset,
                proof: their,
                hash,
            } => {
                let Some(t) = self.sending.get_mut(&id) else {
                    return Ok(());
                };
                if !t.checking || t.local_pause {
                    t.checking = false;
                    return Ok(());
                }
                let ok = proof(&t.nonce, &hash) == their;
                let (offset, hash) = if ok {
                    (offset, hash)
                } else {
                    (0, Sha256::new())
                };
                self.start_from(&id, offset, hash)?;
            }
            Internal::Partial {
                id,
                dest,
                offset,
                hash,
            } => {
                let Some(t) = self.receiving.get_mut(&id) else {
                    return Ok(());
                };
                t.preparing = false;
                if tokio::fs::symlink_metadata(&dest).await.is_ok() {
                    self.general(format!(
                        "{} already exists. Choose another name.",
                        dest.display()
                    ))
                    .await;
                    return Ok(());
                }
                match tokio::fs::OpenOptions::new()
                    .write(true)
                    .open(part_path(&dest))
                    .await
                {
                    Ok(file) => {
                        t.file = Some(file);
                        t.dest = Some(dest);
                        t.hash = hash;
                        t.written = offset;
                        self.want(&id)?;
                    }
                    Err(e) => {
                        self.general(format!("Cannot reopen the partial file: {e}"))
                            .await
                    }
                }
            }
            Internal::ReceiverError { id, reason } => {
                if let Some(t) = self.receiving.get_mut(&id) {
                    t.preparing = false;
                }
                self.general(reason).await;
            }
        }
        Ok(())
    }

    // ---------- sending side pump ----------
    fn has_work(&self) -> bool {
        self.sending.values().any(|t| {
            t.running
                && !t.local_pause
                && !t.remote_pause
                && ((t.sent < t.size && t.sent - t.acked < WINDOW * CHUNK as u64)
                    || (t.sent == t.size && !t.ended))
        })
    }
    async fn pump(&mut self) -> Result<()> {
        let mut ids: Vec<String> = self.sending.keys().cloned().collect();
        ids.sort();
        if ids.is_empty() {
            return Ok(());
        }
        self.turn = self.turn.wrapping_add(1);
        for k in 0..ids.len() {
            let id = &ids[(self.turn + k) % ids.len()];
            let t = self.sending.get_mut(id).expect("listed");
            if !t.running || t.local_pause || t.remote_pause {
                continue;
            }
            if t.sent == t.size {
                if !t.ended {
                    t.ended = true;
                    let sha = hex(&t.hash.clone().finalize());
                    self.control(Msg::End {
                        id: id.clone(),
                        sha,
                    })?;
                    self.emit(Event::Verifying { id: id.clone() }).await;
                    return Ok(());
                }
                continue;
            }
            if t.sent - t.acked >= WINDOW * CHUNK as u64 {
                continue;
            }
            let n = (t.size - t.sent).min(CHUNK as u64) as usize;
            let mut buf = vec![0; n];
            let read = async {
                let file = t.file.as_mut().context("closed")?;
                file.seek(std::io::SeekFrom::Start(t.sent)).await?;
                file.read_exact(&mut buf).await?;
                anyhow::Ok(())
            }
            .await;
            if let Err(e) = read {
                let reason = format!("Could not read {}: {e}", t.name);
                self.control(Msg::Cancel {
                    id: id.clone(),
                    reason: "read".into(),
                })?;
                self.sending.remove(id);
                self.fail(id, &reason).await;
                return Ok(());
            }
            let at = t.sent;
            t.hash.update(&buf);
            t.sent += n as u64;
            t.snaps.insert(t.sent, t.hash.clone());
            self.net
                .send(encode_data(id, at, &buf))
                .context("Connection closed")?;
            return Ok(());
        }
        Ok(())
    }
}

/// Runs the file protocol on a dedicated bidirectional stream until the peer
/// closes it or `commands` is dropped. Partial downloads are kept on disk so
/// the same file can be resumed on a later stream.
pub async fn run(
    tx: SendStream,
    rx: RecvStream,
    mut commands: mpsc::Receiver<Command>,
    out: mpsc::Sender<Event>,
) -> Result<()> {
    let (net, net_rx) = mpsc::unbounded_channel();
    let (frames_tx, mut frames) = mpsc::channel(8);
    let (inner, mut inner_rx) = mpsc::unbounded_channel();
    let writing = tokio::spawn(writer(tx, net_rx));
    let reading = tokio::spawn(reader(rx, frames_tx));
    let mut s = Session {
        net,
        out,
        inner,
        sending: HashMap::new(),
        receiving: HashMap::new(),
        turn: 0,
    };
    let result: Result<()> = async {
        loop {
            let work = s.has_work();
            tokio::select! {
                biased;
                c = commands.recv() => match c {
                    Some(c) => s.command(c).await?,
                    None => return Ok(()),
                },
                f = frames.recv() => match f {
                    Some(Frame::Control(m)) => s.remote(m).await?,
                    Some(Frame::Data { id, offset, bytes }) => s.data(id, offset, bytes).await?,
                    None => bail!("Connection closed"),
                },
                Some(i) = inner_rx.recv() => s.internal(i).await?,
                _ = std::future::ready(()), if work => s.pump().await?,
            }
        }
    }
    .await;
    // Anything still open is reported once; partial downloads stay on disk.
    let open: Vec<String> = s
        .sending
        .keys()
        .chain(s.receiving.keys())
        .cloned()
        .collect();
    for id in open {
        let receiving = s.receiving.get(&id).is_some_and(|t| t.dest.is_some());
        let reason = if receiving {
            "Connection lost. The partial file was kept: accept the same destination when your friend sends it again to resume."
        } else {
            "Connection lost before the transfer finished."
        };
        s.fail(&id, reason).await;
    }
    s.sending.clear();
    s.receiving.clear();
    let Session { net, .. } = s;
    drop(net);
    reading.abort();
    let _ = writing.await;
    match result {
        Err(e) if e.to_string() == "Connection closed" => Ok(()),
        other => other,
    }
}

#[cfg(test)]
mod unit {
    use super::*;
    #[tokio::test]
    async fn late_cancel_preserves_verification_result() {
        for accepted in [true, false] {
            let (net, mut frames) = mpsc::unbounded_channel();
            let (out, mut events) = mpsc::channel(8);
            let mut session = Session {
                net,
                out,
                inner: mpsc::unbounded_channel().0,
                sending: HashMap::new(),
                receiving: HashMap::new(),
                turn: 0,
            };
            session
                .start(Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml"))
                .await
                .unwrap();
            let Event::Offer { id, .. } = events.recv().await.unwrap() else {
                panic!()
            };
            frames.try_recv().unwrap();
            let t = session.sending.get_mut(&id).unwrap();
            t.running = true;
            t.hash.update(b"test");
            t.size = 4;
            t.acked = 4;
            t.sent = 4;
            let sha = hex(&t.hash.clone().finalize());
            session.pump().await.unwrap();
            frames.try_recv().unwrap();
            assert!(session.sending[&id].ended);
            assert!(matches!(events.try_recv(),Ok(Event::Verifying{id:i}) if i==id));
            session.command(Command::Cancel(id.clone())).await.unwrap();
            assert!(
                frames.try_recv().is_err(),
                "cancel sent after the final digest"
            );
            assert!(session.sending.contains_key(&id));
            session
                .remote(Msg::Done {
                    id: id.clone(),
                    ok: accepted,
                    sha: sha.clone(),
                })
                .await
                .unwrap();
            let mut terminal = vec![];
            while let Ok(e) = events.try_recv() {
                match e {
                    Event::Done { id: i, sha256 } if i == id && sha256 == sha => {
                        terminal.push(true)
                    }
                    Event::Failed { id: i, reason } if i == id => {
                        assert_ne!(reason, "Cancelled");
                        terminal.push(false);
                    }
                    _ => (),
                }
            }
            assert_eq!(terminal, vec![accepted]);
        }
    }
    #[test]
    fn names_and_frames() {
        for bad in ["", "a/b", "..", "C:x", "a\\b", "x\u{202e}y", "a\0"] {
            assert!(!valid_name(bad));
        }
        assert!(valid_name("Résumé 2026.pdf"));
        let f = encode_data("00112233445566778899aabbccddeeff", 1 << 40, b"abc");
        match decode(f[4..].to_vec()).unwrap() {
            Frame::Data { id, offset, bytes } => {
                assert_eq!(id, "00112233445566778899aabbccddeeff");
                assert_eq!(offset, 1 << 40);
                assert_eq!(bytes, b"abc");
            }
            _ => panic!(),
        }
        let c = encode_control(&Msg::Pause {
            id: "ab".repeat(16),
        });
        assert!(matches!(
            decode(c[4..].to_vec()).unwrap(),
            Frame::Control(Msg::Pause { .. })
        ));
        assert!(decode(encode_control(&Msg::Pause { id: "../x".into() })[4..].to_vec()).is_err());
        assert!(CHUNK + 30 <= MAX_FRAME);
    }
    #[test]
    fn proof_hides_prefix_and_binds_nonce() {
        let mut h = Sha256::new();
        h.update(b"hello");
        let p = proof("n1", &h);
        assert_ne!(p, hex(&h.clone().finalize()));
        assert_ne!(p, proof("n2", &h));
        assert_eq!(p, proof("n1", &h));
    }
}
#[test]
fn concurrent_destination_is_preserved() {
    let d = std::env::temp_dir().join(format!("vesper-file-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir(&d).unwrap();
    let part = d.join("pending");
    let dest = d.join("chosen");
    std::fs::write(&part, b"incoming bytes").unwrap();
    std::fs::write(&dest, b"keep me").unwrap();
    assert!(publish_verified(&part, &dest).is_err());
    assert_eq!(std::fs::read(&dest).unwrap(), b"keep me");
    assert_eq!(std::fs::read(&part).unwrap(), b"incoming bytes");
    std::fs::remove_file(part).unwrap();
    std::fs::remove_file(dest).unwrap();
    std::fs::remove_dir(d).unwrap();
}
