//! Synthetic end-to-end checks over real Iroh 1.7 endpoints on loopback
//! (no relay, no address lookup, no outside network). Files are generated
//! test data in a fresh temporary folder (TEMP).
use iroh::endpoint::{Connection, presets};
use iroh::{Endpoint, EndpointAddr, TransportAddr};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use vesper_files::{Command, Event, run};

const ALPN: &[u8] = b"vesper-files-test";
const MIB: usize = 1024 * 1024;

struct Peer {
    cmd: mpsc::Sender<Command>,
    ev: mpsc::Receiver<Event>,
    task: tokio::task::JoinHandle<anyhow::Result<()>>,
    log: Vec<Event>,
}
impl Peer {
    async fn send(&self, c: Command) {
        self.cmd.send(c).await.unwrap();
    }
    /// Waits for an event matching `f`, keeping everything seen in `log`.
    async fn wait<T>(&mut self, what: &str, f: impl Fn(&Event) -> Option<T>) -> T {
        let deadline = Instant::now() + Duration::from_secs(25);
        loop {
            let left = deadline.saturating_duration_since(Instant::now());
            let e = tokio::time::timeout(left, self.ev.recv())
                .await
                .unwrap_or_else(|_| {
                    panic!(
                        "timed out waiting for {what}; seen {:?}",
                        self.log.iter().rev().take(5).collect::<Vec<_>>()
                    )
                })
                .unwrap_or_else(|| panic!("channel closed waiting for {what}"));
            let hit = f(&e);
            self.log.push(e);
            if let Some(v) = hit {
                return v;
            }
        }
    }
    /// Collects events for `ms` milliseconds.
    async fn idle(&mut self, ms: u64) -> Vec<String> {
        let mut seen = vec![];
        let end = Instant::now() + Duration::from_millis(ms);
        while let Ok(Some(e)) = tokio::time::timeout(
            end.saturating_duration_since(Instant::now()),
            self.ev.recv(),
        )
        .await
        {
            seen.push(format!("{e:?}"));
            self.log.push(e);
        }
        seen
    }
}

struct Link {
    a: Peer,
    b: Peer,
    conns: (Connection, Connection),
    _eps: (Endpoint, Endpoint),
}

async fn link() -> Link {
    let ea = Endpoint::builder(presets::Minimal)
        .alpns(vec![ALPN.to_vec()])
        .bind()
        .await
        .unwrap();
    let eb = Endpoint::builder(presets::Minimal).bind().await.unwrap();
    let port = ea
        .bound_sockets()
        .iter()
        .find(|s| s.is_ipv4())
        .unwrap()
        .port();
    let addr =
        EndpointAddr::from_parts(ea.id(), [TransportAddr::Ip(([127, 0, 0, 1], port).into())]);
    let accept = async {
        let conn = ea.accept().await.unwrap().await.unwrap();
        let (tx, mut rx) = conn.accept_bi().await.unwrap();
        let mut head = [0u8; 1];
        rx.read_exact(&mut head).await.unwrap(); // the lead's stream header
        (conn, tx, rx)
    };
    let connect = async {
        let conn = eb.connect(addr, ALPN).await.unwrap();
        let (mut tx, rx) = conn.open_bi().await.unwrap();
        tx.write_all(&[7]).await.unwrap();
        (conn, tx, rx)
    };
    let ((ca, ta, ra), (cb, tb, rb)) = tokio::join!(accept, connect);
    let peer = |tx, rx| {
        let (cmd, commands) = mpsc::channel(16);
        let (out, ev) = mpsc::channel(64);
        Peer {
            cmd,
            ev,
            task: tokio::spawn(run(tx, rx, commands, out)),
            log: vec![],
        }
    };
    Link {
        a: peer(ta, ra),
        b: peer(tb, rb),
        conns: (ca, cb),
        _eps: (ea, eb),
    }
}

// GUI progress is intentionally throttled. A quick loopback can deliver
// the entire file before the next update, so inject faults on actual I/O.
async fn partial(dest: &Path, lower_bound: u64) {
    tokio::time::timeout(Duration::from_secs(15), async {
        let staging = part(dest);
        loop {
            if std::fs::metadata(&staging).is_ok_and(|m| m.len() >= lower_bound) {
                break;
            }
            assert!(!dest.exists(), "transfer finished before fault injection");
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await
    .expect("no partial data");
}

fn dir(name: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("vesper-files-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
/// Deterministic pseudo-random test data (xorshift), so no file is sparse or compressible.
fn make(path: &Path, size: usize, seed: u64) -> String {
    let mut x = seed | 1;
    let mut data = vec![0u8; size];
    for c in data.chunks_mut(8) {
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        let b = x.to_le_bytes();
        c.copy_from_slice(&b[..c.len()]);
    }
    std::fs::write(path, &data).unwrap();
    hex(&Sha256::digest(&data))
}
fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}
fn sha_file(path: &Path) -> String {
    hex(&Sha256::digest(std::fs::read(path).unwrap()))
}
fn part(dest: &Path) -> PathBuf {
    PathBuf::from(format!("{}.vesper-part", dest.display()))
}
fn offer(mine: bool) -> impl Fn(&Event) -> Option<(String, String, u64)> {
    move |e| match e {
        Event::Offer {
            id,
            name,
            size,
            mine: m,
        } if *m == mine => Some((id.clone(), name.clone(), *size)),
        _ => None,
    }
}
fn progress_at_least(id: &str, n: u64) -> impl Fn(&Event) -> Option<u64> + '_ {
    move |e| match e {
        Event::Progress { id: i, bytes } if i == id && *bytes >= n => Some(*bytes),
        _ => None,
    }
}
fn done(id: &str) -> impl Fn(&Event) -> Option<String> + '_ {
    move |e| match e {
        Event::Done { id: i, sha256 } if i == id => Some(sha256.clone()),
        Event::Failed { id: i, reason } if i == id => panic!("failed: {reason}"),
        _ => None,
    }
}
fn failed(id: &str) -> impl Fn(&Event) -> Option<String> + '_ {
    move |e| match e {
        Event::Failed { id: i, reason } if i == id => Some(reason.clone()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn consent_no_overwrite_pause_resume_and_verify() {
    let d = dir("main");
    let src = d.join("Holiday film.mkv");
    let size = 48 * MIB + 12345;
    let want = make(&src, size, 1);
    let mut l = link().await;
    l.a.send(Command::Send(src.clone())).await;
    let (id, _, _) = l.a.wait("own offer", offer(true)).await;
    let (rid, name, rsize) = l.b.wait("offer", offer(false)).await;
    assert_eq!(
        (rid.as_str(), name.as_str(), rsize),
        (id.as_str(), "Holiday film.mkv", size as u64)
    );

    // Consent: nothing moves and nothing is written before Accept.
    let quiet = l.a.idle(500).await;
    assert!(quiet.is_empty(), "sender events before accept: {quiet:?}");
    assert_eq!(std::fs::read_dir(&d).unwrap().count(), 1);
    println!("consent: offer only; 0 events and 0 files written in 500 ms before Accept");

    // No overwrite: an existing destination is refused and left untouched.
    let taken = d.join("taken.mkv");
    std::fs::write(&taken, b"keep me").unwrap();
    l.b.send(Command::Accept(id.clone(), taken.clone())).await;
    let why = l.b.wait("refusal", failed("")).await;
    assert!(why.contains("already exists"), "{why}");
    assert_eq!(std::fs::read(&taken).unwrap(), b"keep me");
    println!("no overwrite: \"{why}\"; existing file unchanged");

    let dest = d.join("received.mkv");
    let t0 = Instant::now();
    l.b.send(Command::Accept(id.clone(), dest.clone())).await;
    partial(&dest, size as u64 * 3 / 10).await;
    assert!(
        !dest.exists() && part(&dest).exists(),
        "writes go to .vesper-part"
    );

    // Receiver pauses.
    l.b.send(Command::Pause(id.clone())).await;
    l.a.wait("sender sees pause", |e| {
        matches!(e, Event::Paused { paused: true, .. }).then_some(())
    })
    .await;
    l.b.idle(300).await;
    let len1 = std::fs::metadata(part(&dest)).unwrap().len();
    l.b.idle(500).await;
    let len2 = std::fs::metadata(part(&dest)).unwrap().len();
    assert_eq!(len1, len2, "no bytes while paused");
    l.b.send(Command::Resume(id.clone())).await;
    partial(&dest, size as u64 * 6 / 10).await;

    // Sender pauses while bytes are still being written.
    l.a.send(Command::Pause(id.clone())).await;
    l.b.wait("receiver sees pause", |e| {
        matches!(e, Event::Paused { paused: true, .. }).then_some(())
    })
    .await;
    l.b.idle(300).await;
    let len3 = std::fs::metadata(part(&dest)).unwrap().len();
    l.b.idle(500).await;
    assert_eq!(len3, std::fs::metadata(part(&dest)).unwrap().len());
    println!(
        "pause from receiver at {len1} B and from sender at {len3} B: part file did not grow for 500 ms"
    );
    l.a.idle(20).await;
    l.a.send(Command::Resume(id.clone())).await;

    let got_b = l.b.wait("receiver done", done(&id)).await;
    let got_a = l.a.wait("sender done", done(&id)).await;
    let secs = t0.elapsed().as_secs_f64();
    assert_eq!(got_b, want);
    assert_eq!(got_a, want);
    assert_eq!(sha_file(&dest), want);
    assert!(!part(&dest).exists());
    assert!(!PathBuf::from(format!("{}.vesper-part.json", dest.display())).exists());
    println!(
        "verified: destination SHA-256 {want} = source = both Done events; part files removed ({secs:.1} s incl. 1.6 s of pauses)"
    );
    drop(l.a.cmd);
    drop(l.b.cmd);
    l.a.task.await.unwrap().unwrap();
    l.b.task.await.unwrap().unwrap();
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn cancel_and_decline_leave_nothing() {
    let d = dir("cancel");
    let src = d.join("a.iso");
    make(&src, 20 * MIB, 2);
    let mut l = link().await;
    // Decline before accepting.
    l.a.send(Command::Send(src.clone())).await;
    let (id, ..) = l.b.wait("offer", offer(false)).await;
    l.b.send(Command::Cancel(id.clone())).await;
    let why = l.a.wait("declined", failed(&id)).await;
    println!("decline -> sender: \"{why}\"");
    // Cancel midway from the sender.
    l.a.send(Command::Send(src.clone())).await;
    let (id, ..) = l.b.wait("offer 2", offer(false)).await;
    let dest = d.join("out.iso");
    l.b.send(Command::Accept(id.clone(), dest.clone())).await;
    partial(&dest, 2 * MIB as u64).await;
    l.a.send(Command::Cancel(id.clone())).await;
    let why = l.b.wait("cancelled", failed(&id)).await;
    tokio::time::sleep(Duration::from_millis(200)).await;
    assert!(!dest.exists() && !part(&dest).exists());
    println!("sender cancel midway -> receiver: \"{why}\"; no destination and no part file left");
    let _ = std::fs::remove_dir_all(&d);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn resume_after_reconnect_and_reject_a_different_prefix() {
    let d = dir("resume");
    let src = d.join("dataset.bin");
    let size = 40 * MIB;
    let want = make(&src, size, 3);
    let dest = d.join("dataset-copy.bin");

    for round in ["clean", "corrupted"] {
        let _ = std::fs::remove_file(&dest);
        let mut l = link().await;
        l.a.send(Command::Send(src.clone())).await;
        let (id, ..) = l.b.wait("offer", offer(false)).await;
        l.b.send(Command::Accept(id.clone(), dest.clone())).await;
        partial(&dest, size as u64 * 4 / 10).await;
        // Connection drops.
        l.conns.0.close(0u8.into(), b"test drop");
        l.conns.1.close(0u8.into(), b"test drop");
        let why = l.b.wait("lost", failed(&id)).await;
        assert!(why.contains("partial file was kept"), "{why}");
        for mut p in [l.a, l.b] {
            // The GUI keeps draining events; run() ends once the stream is gone.
            while p.ev.recv().await.is_some() {}
            tokio::time::timeout(Duration::from_secs(10), p.task)
                .await
                .expect("run ended")
                .unwrap()
                .unwrap();
        }
        let kept = std::fs::metadata(part(&dest)).unwrap().len();
        assert!(kept > 0);
        if round == "corrupted" {
            let mut p = std::fs::read(part(&dest)).unwrap();
            p[100] ^= 0xff;
            std::fs::write(part(&dest), p).unwrap();
        }

        // New connection: nothing happens until the users act again.
        let mut l = link().await;
        assert!(l.a.idle(300).await.is_empty() && l.b.idle(1).await.is_empty());
        l.a.send(Command::Send(src.clone())).await;
        let (id, ..) = l.b.wait("offer again", offer(false)).await;
        l.b.send(Command::Accept(id.clone(), dest.clone())).await;
        let first = l.b.wait("first progress", progress_at_least(&id, 0)).await;
        let sha = l.b.wait("done", done(&id)).await;
        l.a.wait("sender done", done(&id)).await;
        assert_eq!(sha, want);
        assert_eq!(sha_file(&dest), want);
        if round == "clean" {
            assert_eq!(first, kept, "resumed from the partial file");
            println!(
                "reconnect: {kept} B kept on disk; after Send + Accept of the same destination streaming continued at {first} B; verified {want}"
            );
        } else {
            assert_eq!(first, 0, "different prefix -> start over");
            println!(
                "reconnect with a corrupted partial file: sender's keyed prefix check failed, restarted at 0, verified {want}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&d);
}
