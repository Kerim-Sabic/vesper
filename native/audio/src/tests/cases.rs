use super::*;

fn decode_all(packets: &[Vec<u8>]) -> Vec<f32> {
    let mut decoder = Decoder::new().unwrap();
    let mut out = Vec::new();
    let mut frame = [0f32; FRAME];
    for p in packets {
        let (_, payload) = codec::parse(p).unwrap();
        decoder.decode(payload, &mut frame).unwrap();
        out.extend_from_slice(&frame);
    }
    out
}

/// What a simulated call produced.
struct Run {
    out: Vec<f32>,
    /// Sequence number played in each 20 ms tick, if a packet was played.
    played: Vec<Option<u32>>,
    max_depth: u32,
    max_target: u32,
    playout: Playout,
}

/// Plays `packets` through a jitter buffer. Packet i is sent at i * 20 ms and
/// arrives `delay(i)` ms later (`None` = lost). One frame is pulled every
/// 20 ms for `ticks` ticks.
fn simulate(packets: &[Vec<u8>], ticks: usize, delay: impl Fn(usize) -> Option<f32>) -> Run {
    let mut arrivals: Vec<(f32, usize)> = (0..packets.len())
        .filter_map(|i| delay(i).map(|d| (i as f32 * 20.0 + d, i)))
        .collect();
    arrivals.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut playout = Playout::new().unwrap();
    let mut run = Run { out: Vec::new(), played: Vec::new(), max_depth: 0, max_target: 0, playout: Playout::new().unwrap() };
    let mut next = 0;
    let mut frame = [0f32; FRAME];
    for tick in 0..ticks {
        while next < arrivals.len() && arrivals[next].0 <= tick as f32 * 20.0 {
            playout.push(&packets[arrivals[next].1]);
            next += 1;
        }
        run.max_depth = run.max_depth.max(playout.depth());
        run.max_target = run.max_target.max(playout.target());
        playout.pull(&mut frame);
        run.played.push(playout.last);
        run.out.extend_from_slice(&frame);
    }
    run.playout = playout;
    run
}

#[test]
fn codec_keeps_speech_and_fits_the_packet() {
    let (voice, mask) = speech(RATE, 9.0, 0.1);
    let packets = encode_all(&voice, 7);
    let out = decode_all(&packets);
    let delay = delay_of(&voice, &out, 2000);
    let start = RATE as usize;
    let n = out.len() - delay - start;
    let (a, b) = (&voice[start..start + n], &out[start + delay..start + delay + n]);
    let quality = snr(a, b);
    let distance = spectral_distance(a, b);
    let change = db(rms(b)) - db(rms(a));
    let sizes: Vec<usize> = packets.iter().map(Vec::len).collect();
    let largest = *sizes.iter().max().unwrap();
    let talking: Vec<usize> = sizes
        .iter()
        .enumerate()
        .filter(|(i, _)| mask[i * FRAME] && mask[i * FRAME + FRAME - 1])
        .map(|(_, s)| *s)
        .collect();
    // Bitrate on the wire, including the 6 byte Vesper header (2.4 kbit/s).
    let kbps = |list: &[usize]| list.iter().sum::<usize>() as f32 * 8.0 / (list.len() as f32 * 0.02) / 1000.0;
    println!(
        "codec: delay {delay} samples ({:.1} ms), SNR {quality:.1} dB, spectral distance {distance:.2} dB, \
         level change {change:+.2} dB, {:.1} kbit/s while talking, {:.1} kbit/s over phrases and pauses, \
         largest packet {largest} bytes",
        delay as f32 / 48.0,
        kbps(&talking),
        kbps(&sizes)
    );
    assert!(largest <= 1100 && largest <= codec::MAX_PACKET);
    assert!(delay <= 480, "codec delay is at most 10 ms");
    assert!(change.abs() < 0.5);
    assert!(quality > 25.0, "decoded speech follows the original waveform closely");
    assert!(distance < 1.5);
    assert!((80.0..=96.0).contains(&kbps(&talking)), "speech is sent at 80 to 96 kbit/s");
    for (i, p) in packets.iter().enumerate() {
        let (seq, payload) = codec::parse(p).unwrap();
        assert_eq!(seq, 7 + i as u32);
        // Opus table of contents: full-band CELT, 20 ms, mono, one frame.
        assert_eq!(payload[0], 31 << 3, "packet {i} is full-band 20 ms mono");
    }
}

#[test]
fn silence_in_is_silence_out_and_nothing_is_ever_synthesised() {
    // Digital silence through the codec.
    let packets = encode_all(&vec![0f32; FRAME * 100], 0);
    let out = decode_all(&packets);
    println!(
        "silence: decoded peak {:.1e}, packet {} bytes ({:.1} kbit/s)",
        peak(&out),
        packets[50].len(),
        packets[50].len() as f32 * 8.0 / 20.0
    );
    assert!(peak(&out) < 1e-4, "silence decodes below -80 dBFS");
    assert!(packets.iter().all(|p| p.len() < 40), "silence costs almost nothing");

    // A room at -70 dBFS does not come out louder or tonal.
    let hush = pink(5, FRAME * 150, 0.0003);
    let out = decode_all(&encode_all(&hush, 0));
    assert!(db(rms(&out[FRAME * 10..])) < -64.0, "quiet noise stays quiet: {:.1}", db(rms(&out)));

    // No packets at all: the speaker gets exact zeros, for as long as it asks.
    let mut playout = Playout::new().unwrap();
    let mut frame = [1f32; FRAME];
    for _ in 0..500 {
        playout.pull(&mut frame);
        assert!(frame.iter().all(|v| *v == 0.0));
    }
    // The whole speaker path too, at a 44.1 kHz device and full volume.
    let shared = Shared::new().unwrap();
    shared.set_volume(1.5);
    let mut down = Downlink::new(shared.clone(), 44_100);
    let mut block = [1f32; 441];
    for _ in 0..300 {
        down.render(&mut block);
        assert!(block.iter().all(|v| *v == 0.0));
    }
    assert_eq!(shared.output_level.get(), 0.0);

    // After a talker stops, the tail is concealed briefly, then exact silence.
    let (voice, _) = speech(RATE, 1.0, 0.1);
    let run = simulate(&encode_all(&voice, 0), 80, |_| Some(0.0));
    let tail = &run.out[65 * FRAME..];
    assert!(tail.iter().all(|v| *v == 0.0), "exact silence 300 ms after the last packet");
    assert!(run.playout.stats.concealed <= 5);
    assert_eq!(run.playout.stats.played, 50);
}

#[test]
fn lost_packets_are_concealed_without_gaps_or_bursts() {
    let (voice, _) = speech(RATE, 12.0, 0.1);
    let packets = encode_all(&voice, 0);
    let reference = decode_all(&packets);
    for loss in [2u32, 5, 10] {
        let lost: Vec<bool> = {
            let mut rng = Rng(77 + loss);
            (0..packets.len()).map(|i| i > 10 && rng.next() * 100.0 < loss as f32).collect()
        };
        let run = simulate(&packets, packets.len() + 20, |i| if lost[i] { None } else { Some(0.0) });
        // Line each output frame up with the packet it carries.
        let (mut heard, mut wanted) = (Vec::new(), Vec::new());
        let (mut gaps, mut checked) = (0, 0);
        let offset = run.played.iter().position(|p| p.is_some()).unwrap();
        for seq in 0..packets.len() {
            let tick = seq + offset;
            let (a, b) = (&reference[seq * FRAME..][..FRAME], &run.out[tick * FRAME..][..FRAME]);
            heard.extend_from_slice(b);
            wanted.extend_from_slice(a);
            if lost[seq] && !lost[seq - 1] && rms(a) > 0.03 {
                // A single lost frame inside a phrase must still carry sound.
                checked += 1;
                if db(rms(b)) < db(rms(a)) - 15.0 {
                    gaps += 1;
                }
            }
        }
        let distance = spectral_distance(&wanted, &heard);
        let missing = lost.iter().filter(|l| **l).count();
        println!(
            "loss {loss:2}%: {missing} of {} packets lost, {} concealed, spectral distance {distance:.2} dB, \
             {gaps} of {checked} lost speech frames dropped out, peak {:.2}",
            packets.len(),
            run.playout.stats.concealed,
            peak(&run.out)
        );
        // Every loss is concealed, plus up to 100 ms after the last packet.
        let concealed = run.playout.stats.concealed as usize;
        assert!((missing..=missing + 5).contains(&concealed));
        assert_eq!(run.playout.stats.played as usize, packets.len() - missing);
        assert_eq!(gaps, 0, "no dropouts");
        assert!(peak(&run.out) <= 1.0);
        assert!(peak(&heard) < peak(&wanted) * 1.5, "no loud bursts");
        assert!(distance < [0.0, 0.0, 1.2, 0.0, 0.0, 1.8, 0.0, 0.0, 0.0, 0.0, 2.6][loss as usize]);
    }
}

#[test]
fn jitter_buffer_reorders_bounds_delay_and_recovers() {
    let (voice, _) = speech(RATE, 20.0, 0.1);
    let packets = encode_all(&voice, 0);
    let reference = decode_all(&packets);
    let steady = simulate(&packets, packets.len() + 30, |_| Some(0.0));
    let first = steady.played.iter().position(|p| p.is_some()).unwrap();
    println!("steady network: playout starts {} ms after the first packet", first * 20);
    assert!((3..=4).contains(&first), "60 to 80 ms of initial buffering");
    // The first 10 s, before the buffer is allowed to shorten its delay.
    let n = 500 * FRAME;
    assert!(steady.out[first * FRAME..][..n] == reference[..n], "bit-exact with the plain decoder");
    assert_eq!(steady.playout.stats.concealed, 5);
    println!("steady network after 20 s: {:?}, delay target {} ms", steady.playout.stats, steady.playout.target() * 20);
    assert!(steady.playout.stats.skipped <= 1 && steady.playout.stats.late == 0);

    // Out of order and doubled packets inside the buffer window change nothing.
    let mut shuffled = Playout::new().unwrap();
    let mut out = Vec::new();
    let mut frame = [0f32; FRAME];
    for chunk in packets.chunks(3) {
        for p in chunk.iter().rev() {
            shuffled.push(p);
            shuffled.push(p);
        }
        for _ in 0..chunk.len() {
            shuffled.pull(&mut frame);
            out.extend_from_slice(&frame);
        }
    }
    let first = out.chunks(FRAME).position(|f| f.iter().any(|v| *v != 0.0)).unwrap();
    let n = reference.len() - 10 * FRAME;
    let n = n.min(500 * FRAME);
    assert!(out[first * FRAME..][..n] == reference[..n], "reordered packets play in order");
    assert_eq!(shuffled.stats.concealed, 0);

    // Random delay of 0 to 70 ms and 3 % loss.
    let jittery = {
        let mut rng = Rng(4242);
        let plan: Vec<Option<f32>> =
            (0..packets.len()).map(|_| if rng.next() < 0.03 { None } else { Some(rng.next() * 70.0) }).collect();
        simulate(&packets, packets.len() + 30, move |i| plan[i])
    };
    let s = jittery.playout.stats;
    let (mut heard, mut wanted) = (Vec::new(), Vec::new());
    for (tick, seq) in jittery.played.iter().enumerate() {
        if let Some(seq) = seq {
            heard.extend_from_slice(&jittery.out[tick * FRAME..][..FRAME]);
            wanted.extend_from_slice(&reference[*seq as usize * FRAME..][..FRAME]);
        }
    }
    let distance = spectral_distance(&wanted, &heard);
    println!(
        "jitter 0-70 ms, 3% loss: played {}, concealed {}, late {}, skipped {}, deepest queue {} frames, \
         delay target up to {} ms, spectral distance of played frames {distance:.2} dB",
        s.played, s.concealed, s.late, s.skipped, jittery.max_depth, jittery.max_target * 20
    );
    assert!(s.played as f32 > packets.len() as f32 * 0.93, "nearly everything that arrived was played");
    assert!((s.concealed as f32) < packets.len() as f32 * 0.07);
    assert!(jittery.max_depth <= MAX_TARGET + SLACK + 2);
    assert!(distance < 1.5);
    assert!(peak(&jittery.out) <= 1.0);

    // A burst of 3 s of packets at once (a stalled link catching up) cannot
    // build up delay: the queue is cut down to the bound.
    let mut burst = Playout::new().unwrap();
    for p in &packets[..150] {
        burst.push(p);
    }
    assert!(burst.depth() <= MAX_TARGET + SLACK + 2, "queue holds at most {} ms", (MAX_TARGET + SLACK + 2) * 20);
    burst.pull(&mut frame);
    assert!(burst.depth() <= burst.target() + SLACK, "playback skips ahead to the newest sound");
    assert_eq!(burst.last.map(|s| s >= 130), Some(true));

    // The path delay jumps by 400 ms: a short concealment, then it resyncs.
    let jump = simulate(&packets[..400], 440, |i| Some(if i < 150 { 5.0 } else { 405.0 }));
    let after: Vec<u32> = jump.played[175..].iter().flatten().copied().collect();
    assert!(after.len() > 240, "playback resumes after the jump");
    assert!(after.windows(2).all(|w| w[1] > w[0]), "and stays in order");
    assert!(jump.max_depth <= MAX_TARGET + SLACK + 2);
    println!(
        "400 ms delay jump: concealed {}, late {}, resumed with {} of {} later packets",
        jump.playout.stats.concealed,
        jump.playout.stats.late,
        after.len(),
        250
    );

    // A new stream (the talker restarted) and a wrapping sequence number.
    let wrapped = encode_all(&voice[..FRAME * 100], u32::MAX - 49);
    let run = simulate(&wrapped, 130, |_| Some(0.0));
    assert_eq!(run.playout.stats.played, 100, "plays across the u32 wrap");
    assert_eq!(run.playout.stats.concealed, 5);
    let mut restart = Playout::new().unwrap();
    for (i, p) in encode_all(&voice[..FRAME * 20], 50_000).iter().chain(&encode_all(&voice[..FRAME * 20], 3)).enumerate() {
        restart.push(p);
        if i >= 3 {
            restart.pull(&mut frame);
        }
    }
    assert!(restart.stats.played >= 30, "a restarted stream is picked up: {:?}", restart.stats);
}

#[test]
fn hostile_or_damaged_packets_are_ignored() {
    let (voice, _) = speech(RATE, 1.0, 0.1);
    let good = encode_all(&voice, 0);
    let mut playout = Playout::new().unwrap();
    let mut rng = Rng(1);
    let mut frame = [0f32; FRAME];
    let mut bad: Vec<Vec<u8>> = vec![
        vec![],
        vec![0x56],
        vec![0x56, 1, 0, 0, 0, 0],
        vec![0x57, 1, 0, 0, 0, 0, 0xF8, 1, 2, 3],
        vec![0x56, 2, 0, 0, 0, 0, 0xF8, 1, 2, 3],
        vec![0x56, 1, 0, 0, 0, 0, 0xFC, 1, 2, 3], // stereo
        vec![0x56, 1, 0, 0, 0, 0, 0xF9, 1, 2, 3], // two frames, 40 ms
        vec![0x56, 1, 0, 0, 0, 0, 0xE8, 1, 2, 3], // 10 ms
        vec![0x56; 1101],
        vec![0u8; 70_000],
    ];
    for _ in 0..2000 {
        let n = (rng.next() * 300.0) as usize;
        bad.push((0..n).map(|_| (rng.next() * 256.0) as u8).collect());
    }
    for p in &bad {
        assert!(codec::parse(p).is_err());
        assert!(crate::decode_test(p).is_err());
        playout.push(p);
        playout.pull(&mut frame);
        assert!(frame.iter().all(|v| *v == 0.0));
    }
    assert_eq!(playout.stats.refused as usize, bad.len());
    // A valid header with random Opus bytes may decode to noise, but never
    // beyond full scale, never NaN, and never a panic.
    for i in 0..3000u32 {
        let mut p = good[(i % 50) as usize].clone();
        for b in p[7..].iter_mut() {
            if rng.next() < 0.2 {
                *b = (rng.next() * 256.0) as u8;
            }
        }
        p[2..6].copy_from_slice(&i.to_be_bytes());
        playout.push(&p);
        playout.pull(&mut frame);
        assert!(frame.iter().all(|v| v.is_finite() && v.abs() <= 1.0));
    }
    assert!(playout.depth() <= MAX_TARGET + SLACK + 2);
}

/// Best fit of a sine at `freq` to `x`: returns (amplitude, residual rms).
fn fit_sine(x: &[f32], freq: f32, rate: f32) -> (f32, f32) {
    let w = std::f64::consts::TAU * freq as f64 / rate as f64;
    let (mut ss, mut cc, mut sc, mut xs, mut xc) = (0f64, 0f64, 0f64, 0f64, 0f64);
    for (i, v) in x.iter().enumerate() {
        let (s, c) = (w * i as f64).sin_cos();
        ss += s * s;
        cc += c * c;
        sc += s * c;
        xs += *v as f64 * s;
        xc += *v as f64 * c;
    }
    let det = ss * cc - sc * sc;
    let (a, b) = ((xs * cc - xc * sc) / det, (xc * ss - xs * sc) / det);
    let residual: f64 = x
        .iter()
        .enumerate()
        .map(|(i, v)| {
            let (s, c) = (w * i as f64).sin_cos();
            (*v as f64 - a * s - b * c).powi(2)
        })
        .sum();
    ((a * a + b * b).sqrt() as f32, (residual / x.len() as f64).sqrt() as f32)
}

fn resample(signal: &[f32], from: u32, to: u32, block: usize) -> Vec<f32> {
    let mut r = Resampler::new(from, to);
    let mut out = VecDeque::new();
    for chunk in signal.chunks(block) {
        r.push(chunk, &mut out);
    }
    out.into()
}

#[test]
fn resampler_is_clean_between_44100_and_48000() {
    let tone = |rate: u32, freq: f32, n: usize| -> Vec<f32> {
        (0..n).map(|i| (0.5 * (std::f64::consts::TAU * freq as f64 * i as f64 / rate as f64).sin()) as f32).collect()
    };
    for (from, to) in [(44_100u32, 48_000u32), (48_000, 44_100), (16_000, 48_000), (48_000, 96_000), (96_000, 48_000)] {
        let mut worst = f32::MAX;
        let top = from.min(to) as f32 * 0.5;
        for freq in [100.0f32, 1000.0, 5000.0, top * 0.75, top * 0.82] {
            let out = resample(&tone(from, freq, from as usize), from, to, 441);
            assert!((out.len() as i64 - to as i64).abs() < 400, "one second in, one second out");
            let (amp, residual) = fit_sine(&out[2000..out.len() - 100], freq, to as f32);
            let quality = db(amp / std::f32::consts::SQRT_2) - db(residual);
            // Flat through the voice range; the top few kHz may droop a little.
            let allowed = if freq > top * 0.8 { 1.5 } else { 0.1 };
            assert!((db(amp) - db(0.5)).abs() < allowed, "{from}->{to} {freq} Hz level {:.3} dB", db(amp) - db(0.5));
            worst = worst.min(quality);
        }
        println!("resampler {from} -> {to}: worst tone purity {worst:.1} dB");
        assert!(worst > 70.0);
    }
    // Going down, sound above the new limit must not fold back as a false tone.
    let out = resample(&tone(48_000, 23_000.0, 48_000), 48_000, 44_100, 480);
    println!("resampler alias rejection at 23 kHz: {:.1} dB", db(0.5 / std::f32::consts::SQRT_2) - db(rms(&out[2000..])));
    assert!(db(rms(&out[2000..])) < db(0.5) - 60.0);
    // Same rate is an exact copy; block size does not matter.
    let x = pink(3, 5000, 0.1);
    assert!(resample(&x, 48_000, 48_000, 7) == x);
    let (one, many) = (resample(&x, 44_100, 48_000, 1), resample(&x, 44_100, 48_000, 4096));
    assert_eq!(one.len(), many.len());
    let apart = one.iter().zip(&many).fold(0f32, |m, (a, b)| m.max((a - b).abs()));
    assert!(apart < 1e-5, "block size changes the result by {apart}");
}

#[test]
fn microphone_path_to_speaker_path_with_noise_removal() {
    // A 44.1 kHz "microphone": speech in a room hiss at -40 dBFS.
    let rate = 44_100u32;
    let (voice, mask) = speech(rate, 12.0, 0.1);
    let room = pink(9, voice.len(), 0.01);
    let mic: Vec<f32> = voice.iter().zip(&room).map(|(a, b)| a + b).collect();

    let sender = Shared::new().unwrap();
    let mut uplink = Uplink::new(sender.clone(), rate).unwrap();
    let receiver = Shared::new().unwrap();
    let mut down = Downlink::new(receiver.clone(), rate);
    let mut packets: Vec<Vec<u8>> = Vec::new();
    let mut out = Vec::new();
    let (mut loudest_in, mut loudest_out) = (0f32, 0f32);
    let mut block = [0f32; 441];
    // Capture and playback both run in 10 ms device blocks.
    for chunk in mic.chunks_exact(441) {
        let before = packets.len();
        uplink.push(chunk, |p| packets.push(p));
        for p in &packets[before..] {
            receiver.playout.lock().unwrap().push(p);
        }
        down.render(&mut block);
        out.extend_from_slice(&block);
        loudest_in = loudest_in.max(sender.input_level.get());
        loudest_out = loudest_out.max(receiver.output_level.get());
    }
    assert!(packets.iter().all(|p| p.len() <= 1100));
    for (i, p) in packets.iter().enumerate() {
        assert_eq!(codec::parse(p).unwrap().0, i as u32, "sequence numbers count up from 0");
    }
    let expected = (mic.len() as f32 / rate as f32 / 0.02) as usize;
    assert!((packets.len() as i64 - expected as i64).abs() <= 2, "one packet per 20 ms");

    let delay = delay_of(&voice, &out, 12_000);
    let from = 2 * rate as usize;
    let (mut s_in, mut s_out, mut p_in, mut p_out, mut ns, mut np) = (0f32, 0f32, 0f32, 0f32, 0, 0);
    for i in from..out.len() - delay {
        // The settled middle of each pause, and each phrase.
        let at = (i as f32 / rate as f32) % 1.8;
        if mask[i] {
            s_in += voice[i] * voice[i];
            s_out += out[i + delay] * out[i + delay];
            ns += 1;
        } else if at > 1.4 && at < 1.75 {
            p_in += mic[i] * mic[i];
            p_out += out[i + delay] * out[i + delay];
            np += 1;
        }
    }
    let speech_change = 10.0 * (s_out / s_in).log10();
    let noise_cut = 10.0 * ((p_in / np as f32) / (p_out / np as f32).max(1e-12)).log10();
    let _ = ns;
    println!(
        "44.1 kHz mic -> packets -> 44.1 kHz speaker: end to end delay {:.0} ms (10 ms device blocks), \
         speech level {speech_change:+.1} dB, room noise between phrases reduced {noise_cut:.1} dB, \
         meters peaked at in {loudest_in:.2} / out {loudest_out:.2}",
        delay as f32 * 1000.0 / rate as f32
    );
    assert!(speech_change.abs() < 3.0);
    assert!(noise_cut > 12.0);
    assert!(delay as f32 / (rate as f32) < 0.2, "under 200 ms without network delay");
    assert!(loudest_in > 0.5 && loudest_in <= 1.0 && loudest_out > 0.5 && loudest_out <= 1.0);

    // Volume: 0 is exact silence, 1.5 is louder but never clips.
    let replay = |volume: f32| -> Vec<f32> {
        let shared = Shared::new().unwrap();
        shared.set_volume(volume);
        let mut down = Downlink::new(shared.clone(), 48_000);
        let mut out = Vec::new();
        let mut block = [0f32; 960];
        for p in &packets[..300] {
            shared.playout.lock().unwrap().push(p);
            down.render(&mut block);
            out.extend_from_slice(&block);
        }
        out
    };
    let (mute, normal, loud) = (replay(0.0), replay(1.0), replay(1.5));
    assert!(mute.iter().all(|v| *v == 0.0));
    let gain = db(rms(&loud)) - db(rms(&normal));
    assert!((gain - 3.52).abs() < 0.3, "1.5 is +3.5 dB: {gain:.2}");
    assert!(peak(&loud) <= 1.0);
    let shared = Shared::new().unwrap();
    for (asked, got) in [(-1.0, 0.0), (0.4, 0.4), (9.0, 1.5), (f32::NAN, 1.0)] {
        shared.set_volume(asked);
        assert_eq!(shared.volume(), got);
    }
    assert_eq!(soft_limit(0.5), 0.5);
    assert!(soft_limit(4.0) <= 1.0 && soft_limit(-4.0) >= -1.0);

    // The microphone switched off and on again: numbers keep counting.
    let mut again = Uplink::new(sender.clone(), 48_000).unwrap();
    let mut first = None;
    again.push(&vec![0.0; FRAME * 2], |p| first = first.or(Some(codec::parse(&p).unwrap().0)));
    assert_eq!(first, Some(packets.len() as u32));
}

#[test]
fn noise_removal_and_meters() {
    let mut denoiser = Denoiser::new();
    let room = pink(11, 48_000 * 4, 0.005);
    let mut out = room.clone();
    for frame in out.chunks_exact_mut(480) {
        denoiser.process(frame);
    }
    assert!(out[..480].iter().all(|v| *v == 0.0), "the network's unusable first frame is muted");
    let cut = db(rms(&room[96_000..])) - db(rms(&out[96_000..]));
    println!("noise removal: room noise at -46 dBFS reduced {cut:.1} dB");
    assert!(cut > 20.0);

    assert_eq!(normalized(&[0.0; 480]), 0.0);
    assert_eq!(normalized(&[0.0005; 480]), 0.0, "-66 dBFS reads as nothing");
    assert!((normalized(&[1.0; 480]) - 1.0).abs() < 1e-6);
    assert!((normalized(&[0.0316; 480]) - 0.5).abs() < 0.01, "-30 dBFS is the middle");
    let level = Level::default();
    level.feed(&[0.5; 480], 0.01);
    let top = level.get();
    assert!(top > 0.85);
    for _ in 0..10 {
        level.feed(&[0.0; 480], 0.01);
    }
    assert!(level.get() < top - 0.2 && level.get() > 0.0, "falls smoothly");
    for _ in 0..40 {
        level.feed(&[0.0; 480], 0.01);
    }
    assert_eq!(level.get(), 0.0);
}

#[test]
fn test_helpers_match_the_live_codec() {
    let (voice, _) = speech(RATE, 3.0, 0.1);
    let other: Vec<f32> = pink(21, voice.len(), 0.05);
    let live_a = encode_all(&voice, 100);
    let live_b = encode_all(&other, 2_000_000);
    // Two streams interleaved through the public helpers, as two peers in one
    // process would do it.
    let (mut heard_a, mut heard_b) = (Vec::new(), Vec::new());
    for (i, (fa, fb)) in voice.chunks_exact(FRAME).zip(other.chunks_exact(FRAME)).enumerate() {
        let pa = crate::encode_test(fa, 100 + i as u32).unwrap();
        let pb = crate::encode_test(fb, 2_000_000 + i as u32).unwrap();
        assert!(pa == live_a[i], "same bytes as the live encoder");
        assert!(pb == live_b[i]);
        heard_b.extend(crate::decode_test(&pb).unwrap());
        heard_a.extend(crate::decode_test(&pa).unwrap());
    }
    assert!(heard_a == decode_all(&live_a), "same samples as the live decoder");
    assert!(heard_b == decode_all(&live_b));
    assert!(crate::encode_test(&voice[..959], 0).is_err());
    assert!(crate::encode_test(&voice[..961], 0).is_err());
    assert!(crate::decode_test(&[]).is_err());
    assert!(crate::decode_test(&[1, 2, 3, 4, 5, 6, 7, 8]).is_err());
    // A gap (lost packets) is tolerated and still gives 960 samples.
    let p = crate::encode_test(&voice[..FRAME], 9_000).unwrap();
    let q = crate::encode_test(&voice[FRAME..2 * FRAME], 9_001).unwrap();
    let r = crate::encode_test(&voice[2 * FRAME..3 * FRAME], 9_002).unwrap();
    assert_eq!(crate::decode_test(&p).unwrap().len(), 960);
    let _ = q;
    assert_eq!(crate::decode_test(&r).unwrap().len(), 960);
}

#[test]
fn fast_enough_for_real_time() {
    let (voice, _) = speech(RATE, 20.0, 0.1);
    let shared = Shared::new().unwrap();
    let mut uplink = Uplink::new(shared.clone(), 44_100).unwrap();
    let mut down = Downlink::new(shared.clone(), 44_100);
    let mut block = [0f32; 441];
    let start = std::time::Instant::now();
    for chunk in voice.chunks_exact(480) {
        let mut packets = Vec::new();
        uplink.push(chunk, |p| packets.push(p));
        for p in packets {
            shared.playout.lock().unwrap().push(&p);
        }
        down.render(&mut block);
    }
    let ms = start.elapsed().as_secs_f32() * 1000.0;
    println!("20 s of two-way processing (resample, denoise, encode, decode, resample) took {ms:.0} ms");
    assert!(ms < 5000.0, "at least 4 times faster than real time");
}

#[test]
fn device_names_can_be_listed_without_opening_anything() {
    // Reads names only. No stream is created, so no microphone is activated
    // and nothing is played.
    let (inputs, outputs) = crate::devices();
    println!("devices(): {} microphones, {} speakers listed", inputs.len(), outputs.len());
    assert!(inputs.iter().chain(&outputs).all(|n| !n.is_empty()));
}

/// Opens the default speakers through the real `Voice`, sends nothing (so
/// only digital silence is written) and never touches a microphone. Not run
/// by default: `cargo test -- --ignored speakers_open`.
#[test]
#[ignore = "opens the real output device (silence only)"]
fn speakers_open_and_close_with_silence_only() {
    let (send, mut packets) = tokio::sync::mpsc::channel(8);
    let mut voice = crate::Voice::new(None, send).unwrap();
    voice.set_volume(1.0);
    std::thread::sleep(std::time::Duration::from_millis(600));
    println!("Voice::new: error() = {:?}, levels() = {:?}", voice.error(), voice.levels());
    assert_eq!(voice.levels(), (0.0, 0.0), "no microphone level, silent output");
    voice.set_mic(None, false).unwrap();
    assert!(packets.try_recv().is_err(), "nothing is sent while the microphone is off");
    drop(voice);
}
