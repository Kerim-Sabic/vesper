//! A contact address can ring a window. Accepting still starts an independent,
//! one-use call. Mail uses a separate ALPN and a durable receipt.
use crate::session::{Mode, parse};
use anyhow::{Context, Result, ensure};
use axum::extract::ws::{Message, WebSocket};
use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD as B64};
use iroh::{Endpoint, EndpointAddr, EndpointId, RelayMode, SecretKey, endpoint::presets};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use tokio::{
    sync::{mpsc, oneshot},
    task::JoinSet,
    time::{Duration, timeout},
};
use uuid::Uuid;
const RING: &[u8] = b"vesper/ring/2";

const MAIL: &[u8] = b"vesper/mail/1";
const MAIL_LIMIT: usize = 28 * 1024;

#[derive(Deserialize, Serialize, Debug)]
#[serde(deny_unknown_fields)]
struct Letter {
    id: Uuid,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    reply: Option<Uuid>,
    text: String,
}
impl Letter {
    fn valid(&self) -> bool {
        if self.reply.is_some() {
            matches!(self.text.as_str(), "👍" | "❤️" | "😂" | "🎉" | "")
        } else {
            !self.text.trim().is_empty() && self.text.len() <= 16000
        }
    }
}

async fn deliver(ep: Endpoint, dest: EndpointAddr, letter: Letter) -> Result<()> {
    let data = serde_json::to_vec(&letter)?;
    ensure!(data.len() <= MAIL_LIMIT && letter.valid());
    let c = ep.connect(dest, MAIL).await?;
    let (mut tx, mut rx) = c.open_bi().await?;
    tx.write_all(&data).await?;
    tx.finish()?;
    ensure!(
        rx.read_to_end(16).await? == letter.id.as_bytes(),
        "No receipt"
    );
    Ok(())
}

#[cfg(windows)]
fn protect(data: &[u8], seal: bool) -> Result<Vec<u8>> {
    use std::ptr::{null, null_mut};
    use windows_sys::Win32::{Foundation::LocalFree, Security::Cryptography::*};
    fn blob(d: &[u8]) -> CRYPT_INTEGER_BLOB {
        CRYPT_INTEGER_BLOB {
            cbData: d.len() as u32,
            pbData: d.as_ptr().cast_mut(),
        }
    }
    let mut out = CRYPT_INTEGER_BLOB {
        cbData: 0,
        pbData: null_mut(),
    };
    let entropy = blob(b"Vesper Windows contact key 1");
    // Both calls use read-only input blobs, request no UI, and allocate
    // the result with LocalAlloc. Copy the returned bytes before freeing.
    unsafe {
        let ok = if seal {
            CryptProtectData(
                &blob(data),
                null(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        } else {
            CryptUnprotectData(
                &blob(data),
                null_mut(),
                &entropy,
                null(),
                null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        ensure!(ok != 0 && !out.pbData.is_null(), "Cannot open contact key");
        let bytes = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        LocalFree(out.pbData.cast());
        Ok(bytes)
    }
}
#[cfg(not(windows))]
fn protect(_: &[u8], _: bool) -> Result<Vec<u8>> {
    anyhow::bail!("Saved calling requires Windows")
}

pub fn unseal(key: &str) -> Result<SecretKey> {
    let bytes = protect(&B64.decode(key)?, false)?;
    Ok(SecretKey::from_bytes(bytes.as_slice().try_into()?))
}
// The invitation uses an ephemeral endpoint, distinct from the ringing
// identity. Its private key must authorize this exact pair of contacts.
fn ring_text(caller: EndpointId, callee: EndpointId, code: &str) -> String {
    format!("vesper/ring/2 {caller} {callee} {code}")
}
pub fn sign_ring(room: &SecretKey, caller: EndpointId, callee: EndpointId, code: &str) -> String {
    B64.encode(
        room.sign(ring_text(caller, callee, code).as_bytes())
            .to_bytes(),
    )
}
fn verify_ring(
    mode: Mode,
    caller: EndpointId,
    callee: EndpointId,
    code: &str,
    proof: &str,
) -> Result<()> {
    let room = parse(code, mode)?.0.id;
    let bytes = B64.decode(proof)?;
    room.verify(
        ring_text(caller, callee, code).as_bytes(),
        &iroh::Signature::from_bytes(bytes.as_slice().try_into()?),
    )?;
    Ok(())
}

#[derive(Deserialize)]
#[serde(tag = "type", rename_all = "lowercase")]
enum Command {
    Init {
        key: String,
    },
    Allow {
        ids: Vec<String>,
    },
    Dial {
        address: String,
        code: String,
        proof: String,
        token: String,
    },
    Post {
        address: String,
        letter: Letter,
    },
    Stored {
        token: Uuid,
    },
    Cancel,
    Answer {
        token: String,
        accept: bool,
    },
}
pub fn address(value: &str, mode: Mode) -> Result<EndpointAddr> {
    let (raw, route) = value.split_once('@').context("address")?;
    let id: EndpointId = raw.parse()?;
    ensure!(id.to_string() == raw && value.len() <= 256);
    let mut addr = EndpointAddr::new(id);
    if mode == Mode::LocalTest {
        let port = route.parse::<u16>()?;
        ensure!(port > 0);
        addr = addr.with_ip_addr(([127, 0, 0, 1], port).into());
    } else {
        let map = RelayMode::Default.relay_map();
        let preferred = route.parse()?;
        ensure!(map.contains(&preferred));
        addr = addr.with_relay_url(preferred);
        // The home relay can change between restarts.
        for url in map.urls::<Vec<_>>() {
            addr = addr.with_relay_url(url);
        }
    }
    Ok(addr)
}
async fn dial(ep: Endpoint, addr: EndpointAddr, code: String) -> Result<bool> {
    let c = timeout(Duration::from_secs(14), ep.connect(addr, RING)).await??;
    let (mut tx, mut rx) = c.open_bi().await?;
    tx.write_all(code.as_bytes()).await?;
    tx.finish()?;
    let mut reply = [0];
    rx.read_exact(&mut reply).await?;
    Ok(reply == [1])
}
fn message(value: serde_json::Value) -> Message {
    Message::Text(value.to_string().into())
}
struct Ring {
    token: String,
    caller: String,
    code: String,
    answer: oneshot::Sender<bool>,
}
enum Notice {
    Incoming(String, Letter, Uuid, oneshot::Sender<()>),
    Delivered(String, Uuid, bool),
    Ring(Ring),
    End(String),
    Reply(String, &'static str),
}
async fn run(ws: &mut WebSocket, mode: Mode, port: u16) -> Result<()> {
    let Some(Ok(Message::Text(data))) = timeout(Duration::from_secs(8), ws.recv()).await? else {
        return Ok(());
    };
    let Command::Init { key } = serde_json::from_str(&data)? else {
        return Ok(());
    };
    let secret = if key.is_empty() {
        SecretKey::generate()
    } else {
        match unseal(&key) {
            Ok(value) => value,
            Err(_) => {
                ws.send(message(json!({"type":"locked"}))).await?;
                return Ok(());
            }
        }
    };
    let sealed = if key.is_empty() {
        B64.encode(protect(&secret.to_bytes(), true)?)
    } else {
        key
    };
    let builder = Endpoint::builder(presets::Minimal)
        .secret_key(secret)
        .alpns(vec![RING.to_vec(), MAIL.to_vec()]);
    let builder = match mode {
        Mode::Online => builder.relay_mode(RelayMode::Default),
        Mode::RelayTest => builder.clear_ip_transports().relay_mode(RelayMode::Default),
        Mode::LocalTest => builder
            .clear_ip_transports()
            .bind_addr(("127.0.0.1".parse::<std::net::IpAddr>()?, port))?,
    };
    let ep = builder.bind().await?;
    let route = if mode == Mode::LocalTest {
        port.to_string()
    } else {
        timeout(Duration::from_secs(20), ep.online()).await?;
        ep.addr()
            .relay_urls()
            .next()
            .context("No relay")?
            .to_string()
    };
    ws.send(message(
        json!({"type":"ready","address":format!("{}@{route}",ep.id()),"key":sealed}),
    ))
    .await?;
    let me = ep.id();
    let mut allowed = HashSet::new();
    let (post, mut events) = mpsc::channel(12);
    let mut tasks = JoinSet::new();
    let mut outgoing: Option<tokio::task::AbortHandle> = None;
    let mut current: Option<Ring> = None;
    let mut receipts: HashMap<Uuid, oneshot::Sender<()>> = HashMap::new();
    let mut posting = HashSet::new();
    loop {
        tokio::select! {
            data=ws.recv()=>{
                let Some(Ok(Message::Text(data)))=data else{break};
                match serde_json::from_str(&data)?{
                    Command::Allow{ids}=>{
                        ensure!(ids.len()<=128);
                        allowed=ids.into_iter().collect();
                        if current.as_ref().is_some_and(|r|!allowed.contains(&r.caller)) && let Some(r)=current.take(){
                            let _=r.answer.send(false);
                            ws.send(message(json!({"type":"cancelled","token":r.token}))).await?;
                        }
                    },
                    Command::Post{address:peer,letter}=>{
                        let Ok(addr) = address(&peer,mode) else {continue};
                        let dest=addr.id.to_string();
                        if !allowed.contains(&dest) || !letter.valid() || posting.len()>=4 || !posting.insert(dest.clone()) {continue}
                        let sender=post.clone();
                        let endpoint=ep.clone();
                        tasks.spawn(async move{
                            let id=letter.id;
                            let ok=matches!(timeout(Duration::from_secs(18),deliver(endpoint,addr,letter)).await,Ok(Ok(())));
                            let _=sender.send(Notice::Delivered(dest,id,ok)).await;
                        });
                    }
                    Command::Stored{token}=>{
                        if let Some(ack)=receipts.remove(&token){let _=ack.send(());}
                    }
                    Command::Dial{address:peer,code,proof,token}=>{
                        let addr=address(&peer,mode).and_then(|a|{
                            ensure!(token.len()<=64 && allowed.contains(&a.id.to_string()));
                            verify_ring(mode,me,a.id,&code,&proof)?;
                            Ok(a)
                        });
                        let Ok(addr)=addr else{
                            ws.send(message(json!({"type":"reply","token":token,"status":"unavailable"}))).await?;
                            continue;
                        };
                        let code=format!("{proof}.{code}");
                        if let Some(h)=outgoing.take(){h.abort();}
                        let sender=post.clone();
                        let endpoint=ep.clone();
                        outgoing=Some(tasks.spawn(async move{
                            let status=match timeout(Duration::from_secs(50),dial(endpoint,addr,code)).await{
                                Ok(Ok(true))=>"accepted",Ok(Ok(false))=>"declined",_=>"unavailable"
                            };
                            let _=sender.send(Notice::Reply(token,status)).await;
                        }));
                    },
                    Command::Cancel=>if let Some(h)=outgoing.take(){h.abort();},
                    Command::Answer{token,accept}=>{
                        let mut confirmed=None;
                        if current.as_ref().is_some_and(|r|r.token==token)
                            && let Some(r)=current.take() && r.answer.send(accept).is_ok() && accept{
                                confirmed=Some(r.code);
                            }
                        if accept{
                            let reply=match confirmed{
                                Some(code)=>json!({"type":"answered","token":token,"code":code}),
                                None=>json!({"type":"cancelled","token":token}),
                            };
                            ws.send(message(reply)).await?;
                        }
                    },
                    Command::Init{..}=>break,
                }
            }
            Some(incoming)=ep.accept()=>{
                if tasks.len()>=12 {incoming.refuse(); continue;}
                let allowed=allowed.clone();
                let sender=post.clone();
                tasks.spawn(async move{
                    let setup=async{
                        let c=incoming.await?;
                        let caller=c.remote_id().to_string();
                        ensure!(allowed.contains(&caller));
                        let (mut tx,mut rx)=c.accept_bi().await?;
                        if c.alpn()==MAIL {
                            let letter: Letter=serde_json::from_slice(&rx.read_to_end(MAIL_LIMIT).await?)?;
                            ensure!(letter.valid());
                            let id=letter.id;
                            let (ack,stored)=oneshot::channel();
                            sender.send(Notice::Incoming(caller,letter,Uuid::new_v4(),ack)).await.map_err(|_|anyhow::anyhow!("closed"))?;
                            stored.await?;
                            tx.write_all(id.as_bytes()).await?;
                            tx.finish()?;
                            let _=tx.stopped().await;
                            return Ok(None)
                        }
                        ensure!(c.alpn()==RING);
                        let signed=String::from_utf8(rx.read_to_end(640).await?)?;
                        let (proof,invite)=signed.split_once('.').context("Invalid proof")?;
                        verify_ring(mode,c.remote_id(),me,invite,proof)?;
                        let code=invite.to_owned();
                        Ok::<_,anyhow::Error>(Some((c,caller,code,tx)))
                    };
                    let Ok(Ok(Some((c,caller,code,mut tx))))=timeout(Duration::from_secs(8),setup).await else{return};
                    let (answer,reply)=oneshot::channel();
                    let token=Uuid::new_v4().to_string();
                    if sender.send(Notice::Ring(Ring{token:token.clone(),caller,code,answer})).await.is_err(){return}
                    let accept=tokio::select!{
                        x=timeout(Duration::from_secs(30),reply)=>matches!(x,Ok(Ok(true))),
                        _=c.closed()=>false,
                    };
                    let _=sender.send(Notice::End(token)).await;
                    let _=tx.write_all(&[u8::from(accept)]).await;
                    let _=tx.finish();
                    let _=timeout(Duration::from_secs(2),tx.stopped()).await;
                });
            }
            Some(event)=events.recv()=>match event{
                Notice::Incoming(peer,letter,token,ack)=>{
                    receipts.retain(|_,a| !a.is_closed());
                    if !allowed.contains(&peer) || ack.is_closed() {continue;}
                    receipts.insert(token,ack);
                    ws.send(message(json!({"type":"mail","peer":peer,"letter":letter,"token":token}))).await?;
                }
                Notice::Delivered(peer,id,ok)=>{
                    posting.remove(&peer);
                    ws.send(message(json!({"type":"receipt","peer":peer,"id":id,"ok":ok}))).await?;
                }
                Notice::Ring(r)=>{
                    if current.is_some()||!allowed.contains(&r.caller){let _=r.answer.send(false);continue;}
                    ws.send(message(json!({"type":"ring","id":r.caller,"token":r.token}))).await?;
                    current=Some(r);
                }
                Notice::End(token)=>{
                    if current.as_ref().is_some_and(|r|r.token==token){
                        current.take();
                        ws.send(message(json!({"type":"cancelled","token":token}))).await?;
                    }
                }
                Notice::Reply(token,status)=>ws.send(message(json!({"type":"reply","token":token,"status":status}))).await?,
            },
            Some(_)=tasks.join_next(),if !tasks.is_empty()=>()
        }
    }
    Ok(())
}
pub async fn serve(mut ws: WebSocket, mode: Mode, port: u16) {
    if run(&mut ws, mode, port).await.is_err() {
        let _ = ws.send(message(json!({"type":"unavailable"}))).await;
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    #[test]
    fn validate_letters() {
        let mut letter = Letter {
            id: Uuid::new_v4(),
            text: "hello".into(),
            reply: None,
        };
        assert!(letter.valid());
        letter.text = " ".into();
        assert!(!letter.valid());
        letter.text = "x".repeat(16001);
        assert!(!letter.valid());
        letter.reply = Some(Uuid::new_v4());
        assert!(!letter.valid());
        letter.text = "👍".into();
        assert!(letter.valid());
        letter.text.clear();
        assert!(letter.valid());
    }
    #[test]
    fn saved_ring_requires_correct_room_caller_and_recipient() {
        let host = SecretKey::generate();
        let caller = SecretKey::generate().public();
        let guest = SecretKey::generate().public();
        let other = SecretKey::generate();
        let code = crate::session::invitation(host.public(), &[4; 16], "39102");
        let third_party = crate::session::invitation(other.public(), &[5; 16], "39103");
        let sig = sign_ring(&host, caller, guest, &code);
        let check = |a, b, c| verify_ring(Mode::LocalTest, a, b, c, &sig);
        assert!(check(caller, guest, &code).is_ok());
        assert!(check(guest, caller, &code).is_err());
        assert!(check(caller, other.public(), &code).is_err());
        assert!(check(caller, guest, &third_party).is_err());
        assert!(
            verify_ring(
                Mode::LocalTest,
                caller,
                guest,
                &third_party,
                &sign_ring(&host, caller, guest, &third_party)
            )
            .is_err()
        );
    }
    #[test]
    fn sealed_key_roundtrip() {
        let key = SecretKey::generate().to_bytes();
        let sealed = protect(&key, true).unwrap();
        assert_ne!(sealed, key);
        assert_eq!(protect(&sealed, false).unwrap(), key);
        assert!(protect(&sealed[..20], false).is_err());
    }
}
