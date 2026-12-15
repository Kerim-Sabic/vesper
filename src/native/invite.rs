//! Compact bearer invitation. Only the disposable room key is derived from
//! the shared secret. A saved contact always uses an unrelated signing key.
use anyhow::{Context, Result, bail, ensure};
use iroh::{Endpoint, EndpointAddr, RelayMode, RelayUrl, SecretKey};
use sha2::{Digest, Sha256};

const DIGITS: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";
#[derive(Clone)]
pub struct Ticket([u8; 22]);

pub fn random() -> [u8; 32] {
    let mut bytes = [0; 32];
    getrandom::fill(&mut bytes).expect("Windows random generator unavailable");
    bytes
}

fn relays() -> Vec<RelayUrl> {
    let mut list = RelayMode::Default.relay_map().urls::<Vec<_>>();
    list.sort_by_key(|a| a.to_string());
    list
}

pub fn route(ep: &Endpoint, local: bool) -> Result<u16> {
    if local {
        return Ok(ep
            .bound_sockets()
            .first()
            .context("No local socket")?
            .port());
    }
    let addr = ep.addr();
    let url = addr
        .relay_urls()
        .next()
        .context("No relay. Check your internet connection.")?;
    Ok(relays()
        .iter()
        .position(|r| r == url)
        .context("No supported relay")? as u16)
}
pub fn addr(id: iroh::EndpointId, index: u16, local: bool) -> Result<EndpointAddr> {
    let addr = EndpointAddr::new(id);
    if local {
        return Ok(addr.with_ip_addr(([127, 0, 0, 1], index).into()));
    }
    Ok(addr.with_relay_url(
        relays()
            .get(index as usize)
            .context("Unsupported relay. Update Vesper on both computers.")?
            .clone(),
    ))
}

impl Ticket {
    pub fn new() -> Self {
        let mut raw = [0; 22];
        for (out, r) in raw.iter_mut().zip(random()) {
            *out = r & 31;
        }
        Self(raw)
    }
    pub fn key(&self) -> SecretKey {
        let hash = Sha256::new()
            .chain_update(b"vesper/4/room")
            .chain_update(self.0)
            .finalize();
        SecretKey::from_bytes(&hash.into())
    }
    pub fn pass(&self) -> [u8; 32] {
        Sha256::new()
            .chain_update(b"vesper/4/request")
            .chain_update(self.0)
            .finalize()
            .into()
    }
    pub fn code(&self, relay: u16) -> Result<String> {
        ensure!(relay < 32, "Relay unavailable");
        let mut digits = [0u8; 25];
        digits[..22].copy_from_slice(&self.0);
        digits[22] = relay as u8;
        let h = Sha256::digest(&digits[..23]);
        digits[23] = h[0] & 31;
        digits[24] = h[1] & 31;
        Ok(digits
            .chunks(5)
            .map(|cs| {
                cs.iter()
                    .map(|c| DIGITS[*c as usize] as char)
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("-"))
    }
    pub fn parse(raw: &str) -> Result<(Self, u16)> {
        let upper = raw.trim().to_ascii_uppercase();
        let raw = upper.strip_prefix("VESPER://JOIN/").unwrap_or(&upper);
        if raw.len() > 75 || raw.starts_with("VESPER1") {
            bail!("Use the native app on both PCs and create a new code.")
        }
        let mut chars = Vec::new();
        for ch in raw
            .chars()
            .filter(|c| !c.is_whitespace() && !matches!(c, '-' | '–' | '—'))
        {
            let c = match ch {
                'I' | 'L' => '1',
                'O' => '0',
                c => c,
            };
            let v = DIGITS
                .iter()
                .position(|d| char::from(*d) == c)
                .context("That code contains an invalid character.")?;
            chars.push(v as u8);
        }
        ensure!(chars.len() == 25, "Paste all five groups of the code.");
        let h = Sha256::digest(&chars[..23]);
        ensure!(
            chars[23] == h[0] & 31 && chars[24] == h[1] & 31,
            "There’s a typo in the code. Copy it again."
        );
        Ok((Self(chars[..22].try_into()?), chars[22] as u16))
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn paste_friendly() {
        let t = Ticket::new();
        let code = t.code(3).unwrap();
        assert_eq!(code.len(), 29);
        let (k, r) = Ticket::parse(&format!(
            " vesper://join/{} ",
            code.to_lowercase().replace('-', " ")
        ))
        .unwrap();
        assert_eq!(r, 3);
        assert_eq!(k.key().public(), t.key().public());
        assert_eq!(k.pass(), t.pass());
        assert_ne!(t.pass(), t.key().to_bytes());
        assert_ne!(t.pass(), Ticket::new().pass());
    }
    #[test]
    fn wrong_checksum_and_legacy() {
        let code = Ticket::new().code(1).unwrap();
        let mut changed = code[..28].to_string();
        changed.push(if code.ends_with('A') { 'B' } else { 'A' });
        assert!(Ticket::parse(&changed).is_err());
        for s in ["", "VV-11", "VESPER1abcdefghijklmnopqrstuvwxyz", "🐢"] {
            assert!(Ticket::parse(s).is_err());
        }
    }
}
