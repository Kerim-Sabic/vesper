//! One independently decodable picture per unidirectional stream. Both queues
//! are bounded, with low transport priority and a limit on outstanding frames.
use anyhow::{Context, Result, ensure};
use image::ImageDecoder;
use iroh::endpoint::Connection;
use std::{sync::Arc, time::Duration};
use tokio::{
    sync::{mpsc, watch},
    task::JoinSet,
    time::timeout,
};
use uuid::Uuid;
use vesper_video::Frame;
type Image = (Uuid, Arc<Frame>);
const LIMIT: usize = 6 * 1024 * 1024;
fn size(w: u32, h: u32) -> bool {
    w > 0 && h > 0 && w <= 4096 && h <= 4096 && w * h <= 4096 * 2160
}
fn encode(image: Image, quality: u8) -> Result<Vec<u8>> {
    let (id, frame) = image;
    ensure!(
        size(frame.width, frame.height)
            && frame.rgba.len() == (frame.width * frame.height * 4) as usize
    );
    let mut buffer = Vec::with_capacity(96_000);
    buffer.extend_from_slice(id.as_bytes());
    let mut encoder = jpeg_encoder::Encoder::new(&mut buffer, quality);
    encoder.set_sampling_factor(jpeg_encoder::SamplingFactor::F_1_1);
    encoder.encode(
        &frame.rgba,
        frame.width as u16,
        frame.height as u16,
        jpeg_encoder::ColorType::Rgba,
    )?;
    ensure!(buffer.len() <= LIMIT);
    Ok(buffer)
}
fn decode(data: Vec<u8>) -> Result<Image> {
    ensure!((17..=LIMIT).contains(&data.len()));
    let id = Uuid::from_slice(&data[..16])?;
    let jpeg = image::codecs::jpeg::JpegDecoder::new(std::io::Cursor::new(&data[16..]))?;
    let (width, height) = jpeg.dimensions();
    ensure!(size(width, height));
    let rgba = image::DynamicImage::from_decoder(jpeg)?
        .into_rgba8()
        .into_raw();
    Ok((
        id,
        Arc::new(Frame {
            width,
            height,
            rgba,
        }),
    ))
}
pub async fn send(c: &Connection, mut images: mpsc::Receiver<Image>) -> Result<()> {
    let mut sent = JoinSet::new();
    let mut quality = 89u8;
    loop {
        if sent.len() >= 3 {
            let finished = sent.join_next().await.context("No stream")??;
            quality = if finished {
                quality.saturating_add(2).min(90)
            } else {
                quality.saturating_sub(8).max(53)
            };
        }
        let frame = images.recv().await.context("Camera closed")?;
        let Ok(jpeg) = tokio::task::spawn_blocking(move || encode(frame, quality)).await? else {
            quality = 56;
            continue;
        };
        let mut tx = c.open_uni().await?;
        tx.set_priority(-3)?;
        // Open in capture order. A slow route cannot accumulate stale pictures.
        let start = std::time::Instant::now();
        tx.write_all(&jpeg).await?;
        tx.finish()?;
        sent.spawn(async move {
            let _ = timeout(Duration::from_secs(3), tx.stopped()).await;
            start.elapsed() < Duration::from_millis(155)
        });
    }
}
pub async fn receive(c: &Connection, frames: watch::Sender<Option<Image>>) -> Result<()> {
    let mut errors = 0;
    loop {
        let mut rx = c.accept_uni().await?;
        let Ok(Ok(data)) = timeout(Duration::from_secs(8), rx.read_to_end(LIMIT)).await else {
            errors += 1;
            ensure!(errors <= 4);
            continue;
        };
        match tokio::task::spawn_blocking(move || decode(data)).await? {
            Ok(frame) => {
                frames.send_replace(Some(frame));
                errors = 0;
            }
            Err(_) => {
                errors += 1;
                ensure!(errors <= 4);
            }
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn full_size() {
        let id = Uuid::new_v4();
        let im = Arc::new(Frame {
            width: 3840,
            height: 2160,
            rgba: [12, 31, 179, 255].repeat(3840 * 2160),
        });
        let (new, decoded) = decode(encode((id, im), 90).unwrap()).unwrap();
        assert_eq!(new, id);
        assert_eq!((decoded.width, decoded.height), (3840, 2160));
        assert!(decoded.rgba[2].abs_diff(179) < 3);
    }
    #[test]
    fn bounds() {
        for msg in [vec![], vec![0; 24], vec![0; LIMIT + 1]] {
            assert!(decode(msg).is_err())
        }
        assert!(!size(4096, 4096));
    }
}
