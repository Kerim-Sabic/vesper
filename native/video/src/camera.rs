//! Cameras: Media Foundation. Listing uses `MFEnumDeviceSources`, which only
//! returns activation objects; nothing is activated until `start`.
use crate::{Capture, Frame, Shared, Source, convert};
use anyhow::{Context, Result, bail};
use std::time::{Duration, Instant};
use windows::{
    Win32::{
        Media::MediaFoundation::{
            IMF2DBuffer, IMFActivate, IMFAttributes, IMFMediaBuffer, IMFMediaSource, IMFMediaType, IMFSample,
            IMFSourceReader, MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE,
            MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID, MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK,
            MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_MAJOR_TYPE, MF_MT_SUBTYPE,
            MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_FIRST_VIDEO_STREAM, MF_SOURCE_READERF_ENDOFSTREAM,
            MF_SOURCE_READERF_ERROR, MF_VERSION, MFCreateAttributes, MFCreateDeviceSource, MFCreateMediaType,
            MFCreateSourceReaderFromMediaSource, MFEnumDeviceSources, MFMediaType_Video, MFSTARTUP_NOSOCKET, MFShutdown,
            MFStartup, MFVideoFormat_RGB32,
        },
        System::Com::{COINIT_MULTITHREADED, CoInitializeEx, CoTaskMemFree, CoUninitialize},
    },
    core::{GUID, HSTRING, Interface, PWSTR},
};

/// COM (multithreaded) and Media Foundation for the current thread.
pub(crate) struct Mf {
    com: bool,
}
impl Mf {
    pub(crate) fn new() -> Result<Self> {
        let com = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) }.is_ok();
        unsafe { MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET) }.context("Media Foundation is unavailable.")?;
        Ok(Self { com })
    }
}
impl Drop for Mf {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            if self.com {
                CoUninitialize();
            }
        }
    }
}

fn string(a: &IMFActivate, key: &GUID) -> Option<String> {
    let mut p = PWSTR::null();
    let mut n = 0u32;
    unsafe { a.GetAllocatedString(key, &mut p, &mut n) }.ok()?;
    let s = unsafe { p.to_string() }.ok();
    unsafe { CoTaskMemFree(Some(p.0 as _)) };
    s
}

fn video_attributes() -> Result<IMFAttributes> {
    let mut attrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut attrs, 2) }?;
    let attrs = attrs.context("no attributes")?;
    unsafe { attrs.SetGUID(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_GUID) }?;
    Ok(attrs)
}

/// (friendly name, symbolic link) of every camera. Activates none.
fn list() -> Result<Vec<(String, String)>> {
    let _mf = Mf::new()?;
    let attrs = video_attributes()?;
    let mut array: *mut Option<IMFActivate> = std::ptr::null_mut();
    let mut count = 0u32;
    unsafe { MFEnumDeviceSources(&attrs, &mut array, &mut count) }?;
    let mut out = Vec::new();
    if !array.is_null() {
        for i in 0..count as usize {
            // Take ownership so every activation object is released.
            let a = unsafe { std::ptr::read(array.add(i)) };
            if let Some(a) = a
                && let (Some(name), Some(link)) = (
                    string(&a, &MF_DEVSOURCE_ATTRIBUTE_FRIENDLY_NAME),
                    string(&a, &MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK),
                )
            {
                out.push((name, link));
            }
        }
        unsafe { CoTaskMemFree(Some(array as _)) };
    }
    Ok(out)
}

pub fn sources() -> Vec<Source> {
    // A thread of our own, so the caller's COM apartment is never touched.
    std::thread::spawn(|| list().unwrap_or_default())
        .join()
        .unwrap_or_default()
        .into_iter()
        .map(|(name, link)| Source { id: format!("camera:{link}"), name, camera: true })
        .collect()
}

pub fn start(link: String, max_height: u32, fps: u32) -> Result<Capture> {
    // Open on the capture thread and report the outcome back, so a camera that
    // is busy or missing fails `start` instead of failing later.
    let (tx, rx) = std::sync::mpsc::channel::<Result<()>>();
    let capture = Capture::spawn("vesper-camera", move |s| {
        let mf = match Mf::new() {
            Ok(m) => m,
            Err(e) => return void(tx.send(Err(e))),
        };
        match open(&link, max_height, fps) {
            Ok((source, reader, w, h, stride)) => {
                let _ = tx.send(Ok(()));
                if let Err(e) = read_loop(&s, &reader, w, h, stride, max_height, fps) {
                    s.fail(e);
                }
                drop(reader);
                unsafe {
                    let _ = source.Shutdown(); // camera light off
                }
            }
            Err(e) => void(tx.send(Err(e))),
        }
        drop(mf);
    })?;
    match rx.recv_timeout(Duration::from_secs(10)) {
        Ok(Ok(())) => Ok(capture),
        Ok(Err(e)) => Err(e),
        Err(_) => bail!("The camera did not respond."),
    }
}

fn void<T>(_: T) {}

fn size_of(t: &IMFMediaType) -> Option<(u32, u32)> {
    let v = unsafe { t.GetUINT64(&MF_MT_FRAME_SIZE) }.ok()?;
    Some(((v >> 32) as u32, v as u32))
}
fn rate_of(t: &IMFMediaType) -> f64 {
    match unsafe { t.GetUINT64(&MF_MT_FRAME_RATE) } {
        Ok(v) if v as u32 != 0 => (v >> 32) as f64 / (v as u32) as f64,
        _ => 0.0,
    }
}

/// Pick a camera mode: the tallest at or under `max_height` that reaches the
/// frame rate (or the fastest such), else the smallest available.
pub(crate) fn choose(modes: &[(u32, u32, f64)], max_height: u32, fps: u32) -> Option<usize> {
    let fits = |h: u32| max_height == 0 || h <= max_height;
    let score = |&(w, h, r): &(u32, u32, f64)| {
        let meets = r + 0.5 >= fps as f64;
        (fits(h), meets, if fits(h) { h } else { u32::MAX - h }, w, (r * 100.0) as u64)
    };
    (0..modes.len()).max_by_key(|&i| score(&modes[i]))
}

type Opened = (IMFMediaSource, IMFSourceReader, u32, u32, i32);

fn open(link: &str, max_height: u32, fps: u32) -> Result<Opened> {
    let attrs = video_attributes()?;
    unsafe { attrs.SetString(&MF_DEVSOURCE_ATTRIBUTE_SOURCE_TYPE_VIDCAP_SYMBOLIC_LINK, &HSTRING::from(link)) }?;
    let source = unsafe { MFCreateDeviceSource(&attrs) }.context("The camera is not available (in use or unplugged).")?;
    let mut rattrs: Option<IMFAttributes> = None;
    unsafe { MFCreateAttributes(&mut rattrs, 1) }?;
    let rattrs = rattrs.context("no attributes")?;
    // Lets the reader convert the camera's YUV/MJPEG to RGB32.
    unsafe { rattrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1) }?;
    let reader = unsafe { MFCreateSourceReaderFromMediaSource(&source, &rattrs) }?;
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let mut types = Vec::new();
    let mut modes = Vec::new();
    for i in 0..512 {
        let Ok(t) = (unsafe { reader.GetNativeMediaType(stream, i) }) else { break };
        if let Some((w, h)) = size_of(&t) {
            modes.push((w, h, rate_of(&t)));
            types.push(t);
        }
    }
    let pick = choose(&modes, max_height, fps).context("The camera offers no video mode.")?;
    unsafe { reader.SetCurrentMediaType(stream, None, &types[pick]) }?;
    let out: IMFMediaType = unsafe { MFCreateMediaType() }?;
    unsafe {
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video)?;
        out.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32)?;
        reader.SetCurrentMediaType(stream, None, &out)?;
    }
    let cur = unsafe { reader.GetCurrentMediaType(stream) }?;
    let (w, h) = size_of(&cur).context("unknown camera size")?;
    let stride = unsafe { cur.GetUINT32(&MF_MT_DEFAULT_STRIDE) }.map(|v| v as i32).unwrap_or(w as i32 * 4);
    Ok((source, reader, w, h, stride))
}

fn read_loop(s: &Shared, reader: &IMFSourceReader, w: u32, h: u32, stride: i32, max_height: u32, fps: u32) -> Result<()> {
    let stream = MF_SOURCE_READER_FIRST_VIDEO_STREAM.0 as u32;
    let interval = Duration::from_secs_f64(1.0 / fps as f64);
    let mut next = Instant::now();
    while !s.stopped() {
        let mut flags = 0u32;
        let mut sample: Option<IMFSample> = None;
        unsafe { reader.ReadSample(stream, 0, None, Some(&mut flags), None, Some(&mut sample)) }
            .context("The camera stopped.")?;
        if flags & (MF_SOURCE_READERF_ERROR.0 as u32) != 0 {
            bail!("The camera reported an error.");
        }
        if flags & (MF_SOURCE_READERF_ENDOFSTREAM.0 as u32) != 0 {
            bail!("The camera was disconnected.");
        }
        let Some(sample) = sample else { continue };
        let now = Instant::now();
        if now < next {
            continue; // faster than asked
        }
        next = (next + interval).max(now);
        if let Some(f) = sample_frame(&sample, w, h, stride, max_height)? {
            s.publish(f);
        }
    }
    Ok(())
}

/// RGB32 sample -> RGBA frame, honouring pitch and bottom-up layouts.
pub(crate) fn sample_frame(sample: &IMFSample, w: u32, h: u32, stride: i32, max_height: u32) -> Result<Option<Frame>> {
    let buffer: IMFMediaBuffer = unsafe { sample.ConvertToContiguousBuffer() }?;
    if let Ok(b2) = buffer.cast::<IMF2DBuffer>() {
        let mut first: *mut u8 = std::ptr::null_mut();
        let mut pitch = 0i32;
        if unsafe { b2.Lock2D(&mut first, &mut pitch) }.is_ok() {
            // Lock2D gives the top row and a signed pitch; walk rows from there.
            let frame = unsafe { rows_from(first, w, h, pitch, max_height) };
            unsafe {
                let _ = b2.Unlock2D();
            }
            return Ok(frame);
        }
    }
    let mut p: *mut u8 = std::ptr::null_mut();
    let mut len = 0u32;
    unsafe { buffer.Lock(&mut p, None, Some(&mut len)) }?;
    let data = unsafe { std::slice::from_raw_parts(p, len as usize) };
    let frame = convert::bgra_pitched(data, w, h, stride, max_height);
    unsafe {
        let _ = buffer.Unlock();
    }
    Ok(frame)
}

/// SAFETY: `first` points at the top row of `h` rows `pitch` bytes apart.
unsafe fn rows_from(first: *const u8, w: u32, h: u32, pitch: i32, max_height: u32) -> Option<Frame> {
    if first.is_null() || (pitch.unsigned_abs() as usize) < w as usize * 4 || w == 0 || h == 0 {
        return None;
    }
    Some(convert::bgra_rows(w, h, max_height, |y| unsafe {
        std::slice::from_raw_parts(first.offset(y as isize * pitch as isize), w as usize * 4)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use windows::Win32::Media::MediaFoundation::{MFCreateMemoryBuffer, MFCreateSample};

    #[test]
    fn mode_choice() {
        let modes = [(640, 480, 30.0), (1280, 720, 30.0), (1920, 1080, 30.0), (1920, 1080, 5.0), (3840, 2160, 30.0), (1280, 720, 60.0)];
        assert_eq!(modes[choose(&modes, 1080, 30).unwrap()], (1920, 1080, 30.0));
        assert_eq!(modes[choose(&modes, 720, 60).unwrap()], (1280, 720, 60.0));
        assert_eq!(modes[choose(&modes, 0, 30).unwrap()], (3840, 2160, 30.0));
        assert_eq!(modes[choose(&modes, 240, 30).unwrap()], (640, 480, 30.0), "nothing fits: smallest");
        assert!(choose(&[], 720, 30).is_none());
    }

    /// The same sample conversion the capture uses, on a synthetic
    /// Media Foundation buffer (bottom-up RGB32, as many webcams deliver).
    #[test]
    fn media_foundation_sample_conversion() {
        let _mf = Mf::new().unwrap();
        let (w, h) = (64u32, 48u32);
        let stride = w as usize * 4;
        let buffer = unsafe { MFCreateMemoryBuffer((stride * h as usize) as u32) }.unwrap();
        unsafe {
            let mut p = std::ptr::null_mut();
            buffer.Lock(&mut p, None, None).unwrap();
            let data = std::slice::from_raw_parts_mut(p, stride * h as usize);
            for row in 0..h as usize {
                // memory row 0 is the BOTTOM of the picture
                let y = h as usize - 1 - row;
                for x in 0..w as usize {
                    data[row * stride + x * 4..row * stride + x * 4 + 4].copy_from_slice(&[x as u8, y as u8, 200, 0]);
                }
            }
            buffer.Unlock().unwrap();
            buffer.SetCurrentLength((stride * h as usize) as u32).unwrap();
        }
        let sample = unsafe { MFCreateSample() }.unwrap();
        unsafe { sample.AddBuffer(&buffer) }.unwrap();
        let f = sample_frame(&sample, w, h, -(stride as i32), 0).unwrap().unwrap();
        assert_eq!((f.width, f.height), (64, 48));
        for (x, y) in [(0usize, 0usize), (63, 47), (10, 30)] {
            let p = (y * 64 + x) * 4;
            assert_eq!(&f.rgba[p..p + 4], &[200, y as u8, x as u8, 255], "pixel {x},{y}");
        }
        let small = sample_frame(&sample, w, h, -(stride as i32), 24).unwrap().unwrap();
        assert_eq!((small.width, small.height), (32, 24));
    }

    #[test]
    fn listing_cameras_activates_none() {
        // Enumeration only (no IMFActivate::ActivateObject, no device source).
        for s in sources() {
            assert!(s.camera && s.id.starts_with("camera:") && !s.name.is_empty());
        }
    }
}
