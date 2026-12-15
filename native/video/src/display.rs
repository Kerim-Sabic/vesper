//! Displays: DXGI Desktop Duplication on the adapter that drives the output,
//! GPU copy to a CPU-readable staging texture, then BGRA -> RGBA.
use crate::{Capture, Frame, Shared, Source, convert};
use anyhow::{Context, Result, bail};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Foundation::HMODULE,
        Graphics::{
            Direct3D::{D3D_DRIVER_TYPE_UNKNOWN, D3D_DRIVER_TYPE_WARP},
            Direct3D11::{
                D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
                D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
                D3D11_USAGE_STAGING, D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext,
                ID3D11Texture2D,
            },
            Dxgi::{
                Common::{
                    DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8X8_UNORM, DXGI_SAMPLE_DESC,
                },
                CreateDXGIFactory1, DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT,
                DXGI_OUTDUPL_FRAME_INFO, IDXGIAdapter1, IDXGIFactory1, IDXGIOutput, IDXGIOutput1,
                IDXGIOutputDuplication, IDXGIResource,
            },
        },
    },
    core::Interface,
};

fn outputs() -> Vec<(u32, u32, IDXGIAdapter1, IDXGIOutput)> {
    let mut list = Vec::new();
    let Ok(factory) = (unsafe { CreateDXGIFactory1::<IDXGIFactory1>() }) else {
        return list;
    };
    for a in 0..16 {
        let Ok(adapter) = (unsafe { factory.EnumAdapters1(a) }) else {
            break;
        };
        for o in 0..16 {
            let Ok(output) = (unsafe { adapter.EnumOutputs(o) }) else {
                break;
            };
            list.push((a, o, adapter.clone(), output));
        }
    }
    list
}

pub fn sources() -> Vec<Source> {
    outputs()
        .into_iter()
        .enumerate()
        .filter_map(|(i, (a, o, _, output))| {
            let d = unsafe { output.GetDesc() }.ok()?;
            if !d.AttachedToDesktop.as_bool() {
                return None;
            }
            let r = d.DesktopCoordinates;
            let primary = r.left == 0 && r.top == 0;
            Some(Source {
                id: format!("display:{a}:{o}"),
                name: format!(
                    "Display {} · {} × {}{}",
                    i + 1,
                    r.right - r.left,
                    r.bottom - r.top,
                    if primary { " · Main" } else { "" }
                ),
                camera: false,
            })
        })
        .collect()
}

pub fn start(adapter: u32, output: u32, max_height: u32, fps: u32) -> Result<Capture> {
    let (_, _, a, o) = outputs()
        .into_iter()
        .find(|(x, y, _, _)| (*x, *y) == (adapter, output))
        .context("That display is not connected.")?;
    let o1: IDXGIOutput1 = o
        .cast()
        .context("This Windows version cannot duplicate displays.")?;
    let (device, context) = device(Some(&a))?;
    // Open once here so the caller gets an immediate error (e.g. another app
    // holds exclusive fullscreen, or too many duplications are open).
    let dup = unsafe { o1.DuplicateOutput(&device) }.context("Could not start display capture.")?;
    // COM objects are free-threaded here (D3D11 device and DXGI are agile).
    let state = Send3(o1, device, context, dup);
    Capture::spawn("vesper-display", move |s| {
        let Send3(o1, device, context, dup) = state;
        if let Err(e) = run(&s, o1, device, context, dup, max_height, fps) {
            s.fail(e);
        }
    })
}

struct Send3(
    IDXGIOutput1,
    ID3D11Device,
    ID3D11DeviceContext,
    IDXGIOutputDuplication,
);
// SAFETY: D3D11 devices and DXGI objects are free-threaded; the immediate
// context is only ever used by the capture thread after this hand-over.
unsafe impl Send for Send3 {}

pub(crate) fn device(
    adapter: Option<&IDXGIAdapter1>,
) -> Result<(ID3D11Device, ID3D11DeviceContext)> {
    let mut device = None;
    let mut context = None;
    unsafe {
        match adapter {
            Some(a) => D3D11CreateDevice(
                a,
                D3D_DRIVER_TYPE_UNKNOWN,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            ),
            None => D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_WARP,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                None,
                D3D11_SDK_VERSION,
                Some(&mut device),
                None,
                Some(&mut context),
            ),
        }
        .context("Direct3D 11 is unavailable.")?;
    }
    Ok((device.context("no device")?, context.context("no context")?))
}

fn run(
    s: &Shared,
    o1: IDXGIOutput1,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    mut dup: IDXGIOutputDuplication,
    max_height: u32,
    fps: u32,
) -> Result<()> {
    let interval = Duration::from_secs_f64(1.0 / fps as f64);
    let mut staging: Option<(ID3D11Texture2D, u32, u32)> = None;
    let mut next = Instant::now();
    let mut lost = 0;
    while !s.stopped() {
        // Pace before acquisition so a final update in the current frame
        // interval is delivered even when no further changes follow.
        if let Some(left) = next.checked_duration_since(Instant::now()) {
            std::thread::sleep(left);
            if s.stopped() {
                break;
            }
        }
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match unsafe { dup.AcquireNextFrame(100, &mut info, &mut resource) } {
            Ok(()) => {}
            Err(e) if e.code() == DXGI_ERROR_WAIT_TIMEOUT => continue, // nothing changed
            Err(e) if e.code() == DXGI_ERROR_ACCESS_LOST => {
                // Mode change, secure desktop (UAC), or fullscreen switch on the
                // SAME output: duplicate that output again, never another one.
                lost += 1;
                if lost > 50 {
                    bail!("Display capture was lost.");
                }
                std::thread::sleep(Duration::from_millis(100));
                if let Ok(d) = unsafe { o1.DuplicateOutput(&device) } {
                    dup = d;
                    staging = None;
                }
                continue;
            }
            Err(e) => bail!("Display capture stopped: {e}"),
        }
        lost = 0;
        let now = Instant::now();
        // Only pictures that changed, and no faster than asked.
        let result = if info.LastPresentTime != 0 || staging.is_none() {
            next = now + interval;
            resource
                .as_ref()
                .context("no frame")
                .and_then(|r| Ok(r.cast::<ID3D11Texture2D>()?))
                .and_then(|t| read(&device, &context, &t, &mut staging, max_height))
                .map(|f| s.publish(f))
        } else {
            Ok(())
        };
        unsafe {
            let _ = dup.ReleaseFrame();
        }
        result?;
    }
    Ok(())
}

/// Copy a GPU texture to a reused staging texture, map it and convert.
pub(crate) fn read(
    device: &ID3D11Device,
    context: &ID3D11DeviceContext,
    texture: &ID3D11Texture2D,
    staging: &mut Option<(ID3D11Texture2D, u32, u32)>,
    max_height: u32,
) -> Result<Frame> {
    let mut desc = D3D11_TEXTURE2D_DESC::default();
    unsafe { texture.GetDesc(&mut desc) };
    if desc.Format != DXGI_FORMAT_B8G8R8A8_UNORM && desc.Format != DXGI_FORMAT_B8G8R8X8_UNORM {
        bail!(
            "Unsupported display format {:?} (HDR displays are not supported yet).",
            desc.Format
        );
    }
    if !matches!(staging, Some((_, w, h)) if (*w, *h) == (desc.Width, desc.Height)) {
        let sd = D3D11_TEXTURE2D_DESC {
            Width: desc.Width,
            Height: desc.Height,
            MipLevels: 1,
            ArraySize: 1,
            Format: desc.Format,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_STAGING,
            BindFlags: 0,
            CPUAccessFlags: D3D11_CPU_ACCESS_READ.0 as u32,
            MiscFlags: 0,
        };
        let mut t = None;
        unsafe { device.CreateTexture2D(&sd, None, Some(&mut t)) }?;
        *staging = Some((t.context("no staging texture")?, desc.Width, desc.Height));
    }
    let (st, w, h) = staging.as_ref().unwrap();
    unsafe { context.CopyResource(st, texture) };
    let mut map = D3D11_MAPPED_SUBRESOURCE::default();
    unsafe { context.Map(st, 0, D3D11_MAP_READ, 0, Some(&mut map)) }?;
    let pitch = map.RowPitch as usize;
    // SAFETY: the mapped staging texture holds `h` rows of `pitch` bytes until Unmap.
    let data = unsafe { std::slice::from_raw_parts(map.pData as *const u8, pitch * *h as usize) };
    let frame = convert::bgra_pitched(data, *w, *h, pitch as i32, max_height);
    unsafe { context.Unmap(st, 0) };
    frame.context("Bad display frame.")
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Graphics::Direct3D11::{D3D11_SUBRESOURCE_DATA, D3D11_USAGE_DEFAULT};

    /// The same GPU readback the capture uses, fed from a synthetic texture
    /// instead of the desktop (WARP device: no GPU or display needed).
    #[test]
    fn gpu_texture_readback_and_conversion() {
        let (device, context) = device(None).expect("WARP device");
        let (w, h) = (1920u32, 1080u32);
        let mut px = vec![0u8; (w * h * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let p = ((y * w + x) * 4) as usize;
                px[p..p + 4].copy_from_slice(&[
                    (x & 255) as u8,
                    (y & 255) as u8,
                    ((x + y) & 255) as u8,
                    0,
                ]);
            }
        }
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: D3D11_USAGE_DEFAULT,
            BindFlags: 0,
            CPUAccessFlags: 0,
            MiscFlags: 0,
        };
        let init = D3D11_SUBRESOURCE_DATA {
            pSysMem: px.as_ptr() as _,
            SysMemPitch: w * 4,
            SysMemSlicePitch: 0,
        };
        let mut tex = None;
        unsafe { device.CreateTexture2D(&desc, Some(&init), Some(&mut tex)) }.unwrap();
        let tex = tex.unwrap();
        let mut staging = None;
        let full = read(&device, &context, &tex, &mut staging, 0).unwrap();
        assert_eq!((full.width, full.height), (w, h));
        for (x, y) in [(0u32, 0u32), (1919, 1079), (300, 700)] {
            let p = ((y * w + x) * 4) as usize;
            assert_eq!(
                &full.rgba[p..p + 4],
                &[((x + y) & 255) as u8, (y & 255) as u8, (x & 255) as u8, 255],
                "pixel {x},{y}"
            );
        }
        let half = read(&device, &context, &tex, &mut staging, 540).unwrap();
        assert_eq!(
            (half.width, half.height, half.rgba.len()),
            (960, 540, 960 * 540 * 4)
        );
        assert!(staging.is_some(), "staging texture is reused");
    }

    #[test]
    fn listing_displays_opens_nothing() {
        // Enumeration only: no duplication is created.
        for s in sources() {
            assert!(s.id.starts_with("display:") && !s.camera && s.name.starts_with("Display "));
        }
    }
}
