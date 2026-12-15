//! One short notification, never a looping sound and never a voice packet.
use anyhow::{Result, ensure};
use std::io::Read;
use std::path::Path;
use std::sync::Arc;
use windows_sys::Win32::Media::Audio::{PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT};

const MAX: usize = 6 * 48_000 * 4 + 44;
const DUSK: &[u8] = include_bytes!("../../assets/audio/vesper-dusk.wav");

pub fn selected(prefs: &crate::profile::Settings) -> Option<Arc<[u8]>> {
    if prefs.silent_calls || prefs.load_failed {
        return None;
    }
    match &prefs.ringtone {
        Some(path) if !prefs.isolated => load(path).ok(),
        Some(_) => None,
        None => Some(Arc::from(DUSK)),
    }
}
fn validate(data: &[u8]) -> Result<()> {
    ensure!(
        (45..=MAX).contains(&data.len()),
        "Choose a short PCM WAV, up to six seconds."
    );
    let u16at = |n: usize| u16::from_le_bytes(data[n..n + 2].try_into().unwrap()) as usize;
    let u32at = |n: usize| u32::from_le_bytes(data[n..n + 4].try_into().unwrap()) as usize;
    ensure!(
        &data[0..4] == b"RIFF"
            && u32at(4) == data.len() - 8
            && &data[8..16] == b"WAVEfmt "
            && u32at(16) == 16
            && u16at(20) == 1
            && &data[36..40] == b"data",
        "Choose a standard PCM WAV without extra tags."
    );
    let channels = u16at(22);
    let rate = u32at(24);
    ensure!(
        matches!(channels, 1 | 2) && (8000..=48000).contains(&rate) && u16at(34) == 16,
        "Use a mono or stereo 16-bit PCM WAV."
    );
    let bytes = rate * channels * 2;
    ensure!(
        u16at(32) == channels * 2
            && u32at(28) == bytes
            && u32at(40) == data.len() - 44
            && (data.len() - 44) % (channels * 2) == 0
            && data.len() - 44 <= bytes * 6,
        "Use a valid WAV no longer than six seconds."
    );
    Ok(())
}
pub fn load(path: &Path) -> Result<Arc<[u8]>> {
    let mut data = vec![];
    std::fs::File::open(path)?
        .take((MAX + 1) as u64)
        .read_to_end(&mut data)?;
    validate(&data)?;
    // Cap the peak and apply short fades so a custom sound cannot start or
    // finish with a sharp discontinuity. The user's file is never modified.
    let peak = data[44..]
        .chunks_exact(2)
        .map(|v| i16::from_le_bytes([v[0], v[1]]).unsigned_abs())
        .max()
        .unwrap_or_default();
    let gain = (9500. / peak.max(1) as f32).min(1.);
    let count = (data.len() - 44) / 2;
    let fade = u32::from_le_bytes(data[24..28].try_into()?) as usize * data[22] as usize / 80;
    for (i, sample) in data[44..].chunks_exact_mut(2).enumerate() {
        let vol = gain * (i.min(count - 1 - i) as f32 / fade as f32).min(1.);
        sample.copy_from_slice(
            &((i16::from_le_bytes([sample[0], sample[1]]) as f32 * vol) as i16).to_le_bytes(),
        );
    }
    Ok(data.into())
}
#[derive(Default)]
pub struct Bell {
    active: Option<Arc<[u8]>>,
    isolated: bool,
}
impl Bell {
    pub fn new(isolated: bool) -> Self {
        Self {
            active: None,
            isolated,
        }
    }
    pub fn armed(&self) -> bool {
        self.active.is_some()
    }
    pub fn play(&mut self, data: Option<&Arc<[u8]>>) {
        self.stop();
        let Some(wav) = data else { return };
        // The heap allocation lives until PlaySoundW is stopped, even when
        // the settings panel replaces the selected file in the meantime.
        self.active = Some(wav.clone());
        if self.isolated {
            return;
        }
        unsafe {
            PlaySoundW(
                wav.as_ptr().cast(),
                std::ptr::null_mut(),
                SND_ASYNC | SND_MEMORY | SND_NODEFAULT,
            );
        }
    }
    pub fn stop(&mut self) {
        if self.active.is_some() && !self.isolated {
            unsafe {
                PlaySoundW(std::ptr::null(), std::ptr::null_mut(), 0);
            }
        }
        self.active = None;
    }
}
impl Drop for Bell {
    fn drop(&mut self) {
        self.stop();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn built_in_chime_has_headroom_and_silent_edges() {
        validate(DUSK).unwrap();
        assert_eq!(DUSK.len(), 44 + 44100 * 4 * 2);
        let samples: Vec<i16> = DUSK[44..]
            .chunks_exact(2)
            .map(|s| i16::from_le_bytes([s[0], s[1]]))
            .collect();
        assert_eq!(samples[..2], [0, 0]);
        assert_eq!(samples[samples.len() - 2..], [0, 0]);
        let peak = samples.iter().map(|s| s.unsigned_abs()).max().unwrap();
        assert!((8000..=9500).contains(&peak));
    }
    #[test]
    fn default_and_silent_choice_survive_restart() {
        let mut p: crate::profile::Settings = serde_json::from_str(r#"{"ringtone":null}"#).unwrap();
        assert_eq!(selected(&p).as_deref(), Some(DUSK));
        p.silent_calls = true;
        let p = serde_json::from_slice(&serde_json::to_vec(&p).unwrap()).unwrap();
        assert!(selected(&p).is_none());
    }
    #[test]
    fn validate_short_wave() {
        let mut data=b"RIFF\x26\x00\x00\x00WAVEfmt \x10\x00\x00\x00\x01\x00\x01\x00\x40\x1f\x00\x00\x80\x3e\x00\x00\x02\x00\x10\x00data\x02\x00\x00\x00\x00\x00".to_vec();
        validate(&data).unwrap();
        for i in 0..data.len() {
            assert!(validate(&data[..i]).is_err());
        }
        data[22] = 0;
        assert!(validate(&data).is_err());
        assert!(validate(&vec![0; MAX + 1]).is_err());
    }
}
