use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use std::{fs, path::PathBuf};

#[derive(Serialize, Deserialize, Clone)]
pub struct Contact {
    pub id: String,
    pub name: String,
    pub route: u16,
    #[serde(default)]
    pub history: Vec<Line>,
}

#[derive(Serialize, Deserialize, Clone)]
pub struct Line {
    pub text: String,
    pub mine: bool,
    pub id: uuid::Uuid,
    pub pending: bool,
    pub reaction: String,
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub name: String,
    pub night: bool,
    pub room: usize,
    pub layout: usize,
    pub resolution: u32,
    pub input: Option<String>,
    pub output: Option<String>,
    pub volume: f32,
    pub ringtone: Option<PathBuf>,
    pub silent_calls: bool,
    pub secret: [u8; 32],
    pub people: Vec<Contact>,
    #[serde(skip)]
    pub isolated: bool,
    #[serde(skip)]
    pub load_failed: bool,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            name: "Guest".into(),
            night: true,
            room: 0,
            layout: 0,
            resolution: 1080,
            input: None,
            output: None,
            volume: 1.,
            ringtone: None,
            silent_calls: false,
            secret: crate::invite::random(),
            people: vec![],
            isolated: false,
            load_failed: false,
        }
    }
}
fn path() -> Result<PathBuf> {
    Ok(
        PathBuf::from(std::env::var_os("LOCALAPPDATA").context("No local application directory")?)
            .join("Vesper")
            .join("native-4.dat"),
    )
}
impl Settings {
    pub fn read(isolated: bool) -> Self {
        if isolated {
            return Self {
                isolated: true,
                ..Self::default()
            };
        }
        let read = || -> Result<Self> {
            let p = path()?;
            if !p.try_exists()? {
                return Ok(Self::default());
            }
            Ok(serde_json::from_slice(&protect(&fs::read(p)?, false)?)?)
        };
        read().unwrap_or_else(|_| Self {
            load_failed: true,
            ..Self::default()
        })
    }
    pub fn save(&self) -> Result<()> {
        if self.isolated {
            return Ok(());
        }
        ensure!(
            !self.load_failed,
            "Can't read your saved profile. Keeping the original."
        );
        let file = path()?;
        fs::create_dir_all(file.parent().unwrap())?;
        let scratch = file.with_extension(format!("{}.new", uuid::Uuid::new_v4()));
        let data = serde_json::to_vec(self)?;
        fs::write(&scratch, protect(&data, true)?)?;
        fs::rename(scratch, file)?;
        Ok(())
    }
    pub fn key(&self) -> iroh::SecretKey {
        iroh::SecretKey::from_bytes(&self.secret)
    }
    pub fn contact_mut(&mut self, peer: &str) -> Option<&mut Contact> {
        self.people.iter_mut().find(|f| f.id == peer)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn private_local_roundtrip() {
        let mut s = Settings::default();
        s.name = "example user".into();
        let data = serde_json::to_vec(&s).unwrap();
        let ciphertext = protect(&data, true).unwrap();
        assert!(!ciphertext.windows(12).any(|w| w == b"example user"));
        assert_eq!(protect(&ciphertext, false).unwrap(), data);
    }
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
    let entropy = blob(b"Vesper Windows native profile 4");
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
