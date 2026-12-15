use anyhow::{Context, Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use iroh::endpoint::Connection;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::atomic::{AtomicU8, Ordering};
use tokio::io::AsyncReadExt;
use uuid::Uuid;

pub const LIMIT: usize = 64 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct File {
    id: String,
    name: String,
    size: usize,
    digest: String,
}

fn valid_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.len() <= 512
        && name != "."
        && name != ".."
        && !name.contains(['/', '\\', ':'])
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
        })
}

fn hash(data: &[u8]) -> String {
    format!("{:x}", Sha256::digest(data))
}

fn from_browser(raw: Bytes) -> Result<(File, Bytes)> {
    let (head, bytes) = raw.split_at_checked(2).context("No file header")?;
    let len = u16::from_be_bytes(head.try_into()?) as usize;
    let (name, data) = bytes.split_at_checked(len).context("Incomplete filename")?;
    let name = std::str::from_utf8(name)?;
    ensure!(valid_name(name) && data.len() <= LIMIT, "Invalid file");
    let header = File {
        id: Uuid::new_v4().simple().to_string(),
        name: name.into(),
        size: data.len(),
        digest: hash(data),
    };
    Ok((header, raw.slice(2 + len..)))
}

// Each file uses a separate stream. The control channel never queues behind
// file bytes. A low stream priority gives chat precedence over bulk transfer.
pub async fn send(conn: Connection, bytes: Bytes, pace: &AtomicU8) -> Result<serde_json::Value> {
    let (file, data) = tokio::task::spawn_blocking(move || from_browser(bytes)).await??;
    let header = serde_json::to_vec(&file)?;
    let mut stream = conn.open_uni().await?;
    stream.set_priority(-10)?;
    stream
        .write_all(&(header.len() as u16).to_be_bytes())
        .await?;
    stream.write_all(&header).await?;
    for chunk in data.chunks(16384) {
        stream.write_all(chunk).await?;
        let ms = match pace.load(Ordering::Relaxed) {
            0 => continue,
            1 => 12,
            2 => 48,
            _ => 150,
        };
        tokio::time::sleep(std::time::Duration::from_millis(ms)).await;
    }
    stream.finish()?;
    Ok(serde_json::to_value(file)?)
}

pub async fn receive(conn: &Connection) -> Result<Bytes> {
    let mut stream = conn.accept_uni().await?;
    let len = stream.read_u16().await? as usize;
    ensure!((1..=4096).contains(&len), "Invalid file header");
    let mut header = vec![0; len];
    stream.read_exact(&mut header).await?;
    let file: File = serde_json::from_slice(&header)?;
    ensure!(
        file.size <= LIMIT
            && valid_name(&file.name)
            && file.id.len() == 32
            && file.id.bytes().all(|b| b.is_ascii_hexdigit())
            && file.digest.len() == 64,
        "Invalid file"
    );
    let mut output = BytesMut::with_capacity(2 + len + file.size);
    output.put_u16(len as u16);
    output.extend_from_slice(&header);
    output.resize(2 + len + file.size, 0);
    stream.read_exact(&mut output[2 + len..]).await?;
    ensure!(stream.read_to_end(0).await?.is_empty(), "Extra bytes");
    tokio::task::spawn_blocking(move || {
        ensure!(
            hash(&output[2 + len..]) == file.digest,
            "File verification failed"
        );
        Ok(output.freeze())
    })
    .await?
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn attachment_is_hashed_and_preserves_unicode() {
        let (file, data) = from_browser(Bytes::from_static(b"\x00\x06\xc3\xa9.txtabc")).unwrap();
        assert_eq!(file.name, "é.txt");
        assert_eq!(file.size, 3);
        assert_eq!(data, b"abc"[..]);
        assert_eq!(
            file.digest,
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }
    #[test]
    fn rejects_paths_and_truncation() {
        for name in [
            "",
            "a/b",
            "../file",
            "a\\b",
            ".",
            "C:foo",
            "a\0a",
            "ok\u{202e}bad",
        ] {
            assert!(!valid_name(name));
        }
        assert!(from_browser(Bytes::from_static(b"\xff\xfftest")).is_err());
    }
}
