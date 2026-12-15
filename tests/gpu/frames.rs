// Synthetic end-to-end source for tests/gpu.cjs. Runs the real src/gpu.rs
// encoder path (FFmpeg testsrc2 -> D3D11 surfaces -> hardware H.264 ->
// access-unit split -> wire frames) and writes the frames, each prefixed with
// a u32 BE length, to a file. Never captures a real desktop.
//
//   vesper-gpu-check <engine> <WxH> <fps> <seconds> <out.bin>
#[path = "../../src/gpu.rs"]
#[allow(dead_code)]
mod gpu;

use serde_json::json;
use std::{io::Write, time::Instant};

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let a: Vec<String> = std::env::args().collect();
    if a.len() != 6 {
        anyhow::bail!("usage: vesper-gpu-check <engine> <WxH> <fps> <seconds> <out.bin>");
    }
    let engine = gpu::Engine::parse(&a[1]).ok_or_else(|| anyhow::anyhow!("engine"))?;
    let (w, h) = a[2]
        .split_once('x')
        .ok_or_else(|| anyhow::anyhow!("size"))?;
    let (w, h, fps, secs): (u32, u32, u32, u32) =
        (w.parse()?, h.parse()?, a[3].parse()?, a[4].parse()?);
    let ffmpeg = gpu::ffmpeg_path().ok_or_else(|| anyhow::anyhow!("ffmpeg not found"))?;
    let probe = gpu::probe().await;
    println!("{probe}");
    let cpu_copy = probe["copy"][a[1].as_str()].as_bool().unwrap_or(false);
    let p = gpu::Plan {
        engine,
        monitor: 0,
        width: w,
        height: h,
        scale: false,
        cpu_copy,
        fps,
        bitrate: 40_000_000,
        test: true,
    };
    let mut enc = gpu::Encoder::spawn(&ffmpeg, &p, p.bitrate)?;
    let mut file = std::io::BufWriter::new(std::fs::File::create(&a[5])?);
    let t = Instant::now();
    let (mut n, mut keys, mut bytes) = (0u32, 0u32, 0usize);
    while n < fps * secs {
        let Some(u) = enc.units.recv().await else {
            anyhow::bail!(enc.error())
        };
        let f = gpu::frame(
            if u.key { 1 } else { 0 },
            n,
            enc.started.elapsed().as_micros() as u64,
            &p,
            0,
            7,
            &u.data,
        );
        file.write_all(&(f.len() as u32).to_be_bytes())?;
        file.write_all(&f)?;
        n += 1;
        keys += u.key as u32;
        bytes += u.data.len();
    }
    file.flush()?;
    println!(
        "{}",
        json!({"frames":n,"keyframes":keys,"seconds":t.elapsed().as_secs_f64(),"mbps":bytes as f64*8.0/1e6/secs as f64,"width":w,"height":h,"fps":fps})
    );
    Ok(())
}
