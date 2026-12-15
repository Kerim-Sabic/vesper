use anyhow::{Result, ensure};
use bytes::{BufMut, Bytes, BytesMut};
use iroh::endpoint::Connection;
use std::{
    collections::HashMap,
    time::{Duration, Instant},
};
use tokio::net::UdpSocket;

// Datagram mode preserves WebRTC's own loss detection and retransmission policy.
// QUIC's initial datagram MTU can be smaller than a DTLS or SRTP packet.
const PART: usize = 1080;
const HEADER: usize = 5;
const MAX_PACKET: usize = PART * 2;
const MAX_PENDING: usize = 128;

fn pieces(sequence: u32, packet: &[u8]) -> impl Iterator<Item = Bytes> + '_ {
    let split = packet.len() > PART;
    packet.chunks(PART).enumerate().map(move |(i, chunk)| {
        let mut b = BytesMut::with_capacity(HEADER + chunk.len());
        b.put_u32(sequence);
        b.put_u8(if split { i as u8 + 1 } else { 0 });
        b.extend_from_slice(chunk);
        b.freeze()
    })
}

#[derive(Default)]
struct Joiner {
    halves: HashMap<u32, (u8, Instant, Bytes)>,
}

impl Joiner {
    fn accept(&mut self, buf: Bytes) -> Option<Bytes> {
        if buf.len() <= HEADER || buf.len() > HEADER + PART {
            return None;
        }
        let n = u32::from_be_bytes(buf[..4].try_into().ok()?);
        let side = buf[4];
        let data = buf.slice(HEADER..);
        match side {
            0 => return Some(data),
            1 if data.len() == PART => (),
            2 => (),
            _ => return None,
        }
        if let Some((prev, start, first)) = self.halves.remove(&n) {
            if prev == side || start.elapsed() > Duration::from_secs(1) {
                return None;
            }
            let (a, b) = if prev == 1 {
                (first, data)
            } else {
                (data, first)
            };
            let mut result = BytesMut::with_capacity(a.len() + b.len());
            result.extend_from_slice(&a);
            result.extend_from_slice(&b);
            return Some(result.freeze());
        }
        if self.halves.len() == MAX_PENDING {
            self.halves
                .retain(|_, (_, t, _)| t.elapsed() < Duration::from_millis(500));
            if self.halves.len() >= MAX_PENDING {
                self.halves.clear();
            }
        }
        self.halves.insert(n, (side, Instant::now(), data));
        None
    }
}

fn ice_request(packet: &[u8]) -> bool {
    packet.len() >= 20
        && packet[..2] == [0, 1]
        && packet[4..8] == [0x21, 0x12, 0xa4, 0x42]
        && u16::from_be_bytes([packet[2], packet[3]]) as usize + 20 == packet.len()
}

// With microphone access some WebRTC implementations bind to physical
// adapters and never form a pair with a 127.0.0.1 candidate. Offer a
// same-machine alternative. Never accept a packet from a different IP.
pub async fn adapter_socket() -> Option<UdpSocket> {
    let ips = tokio::task::spawn_blocking(|| {
        let mut devices = netdev::get_interfaces();
        devices.sort_by_key(|dev| (!dev.default, !dev.is_physical()));
        devices
            .into_iter()
            .filter(|dev| dev.is_up() && !dev.is_loopback())
            .flat_map(|dev| dev.ipv4_addrs())
            .filter(|ip| ip.is_private())
            .collect::<Vec<_>>()
    })
    .await
    .ok()?;
    for ip in ips {
        if let Ok(udp) = UdpSocket::bind((ip, 0)).await {
            return Some(udp);
        }
    }
    None
}

async fn local_browser(socket: Option<UdpSocket>) -> Result<(UdpSocket, Bytes)> {
    let Some(udp) = socket else {
        return std::future::pending().await;
    };
    let local = udp.local_addr()?.ip();
    let mut buf = [0u8; MAX_PACKET + 1];
    loop {
        let (len, source) = udp.recv_from(&mut buf).await?;
        if source.ip() == local && len <= MAX_PACKET && ice_request(&buf[..len]) {
            udp.connect(source).await?;
            return Ok((udp, Bytes::copy_from_slice(&buf[..len])));
        }
    }
}

pub async fn bridge(conn: &Connection, udp: UdpSocket, adapter: Option<UdpSocket>) -> Result<()> {
    let mut buf = [0; MAX_PACKET + 1];
    let mut sequence = 0u32;
    let mut fragments = Joiner::default();
    ensure!(
        conn.max_datagram_size().unwrap_or(0) >= PART + HEADER,
        "Media transport unavailable"
    );
    // The first local ICE check wins. Closing the unused socket and connecting
    // the winner pins both its address and its port for the whole call.
    let (udp, first) = tokio::select! {
        result=local_browser(Some(udp))=>result?,
        result=local_browser(adapter)=>result?,
    };
    for d in pieces(sequence, &first) {
        conn.send_datagram(d)?;
    }
    loop {
        tokio::select! {
            read = udp.recv(&mut buf) => {
                let len=read?;
                if len > MAX_PACKET {continue}
                sequence = sequence.wrapping_add(1);
                for d in pieces(sequence,&buf[..len]) {
                    conn.send_datagram(d)?;
                }
            }
            datagram = conn.read_datagram() => {
                if let Some(data) = fragments.accept(datagram?) {
                    udp.send(&data).await?;
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn fragmented_video_can_arrive_out_of_order() {
        for size in [1, 120, PART, PART + 1, 1200, 1480, MAX_PACKET] {
            let msg: Vec<_> = (0..size).map(|x| x as u8).collect();
            let mut pkts: Vec<_> = pieces(20, &msg).collect();
            pkts.reverse();
            let mut join = Joiner::default();
            let data: Vec<_> = pkts.into_iter().filter_map(|p| join.accept(p)).collect();
            assert_eq!(data, [Bytes::from(msg)]);
        }
    }
    #[test]
    fn loss_and_bad_packets_are_bounded() {
        let mut join = Joiner::default();
        for n in 0..800 {
            assert!(join.accept(pieces(n, &[0; 1200]).next().unwrap()).is_none());
        }
        assert!(join.halves.len() <= MAX_PENDING);
        for data in [vec![1; 4], vec![5; 7], vec![1; 2000]] {
            assert!(join.accept(data.into()).is_none());
        }
        assert!(!ice_request(&[0; 128]));
    }
}
