// SPDX-License-Identifier: GPL-3.0-or-later
//! A receiver's binary messages (web888-ng's doc/api.md §6): audio as
//! 16-bit PCM, which is what a background session asks for, and waterfall
//! lines.

/// Samples were lost before this frame.
const GAP: u8 = 2;
const STEREO: u8 = 4;
const MULAW: u8 = 8;
const OPUS: u8 = 16;
/// The first sample's UTC follows the header.
const TIME: u8 = 32;
const PACKED: u8 = 8;

#[derive(Debug, PartialEq)]
pub struct Audio {
    pub gap: bool,
    pub stereo: bool,
    pub rate: u32,
    /// The channel's power before AGC (dBFS).
    pub rssi: f32,
    /// When the first sample was at the antenna (UTC, s), if it says.
    pub time: Option<f64>,
    /// Both channels' when stereo, left first.
    pub pcm: Vec<i16>,
}

/// A waterfall line.
#[derive(Clone, Debug, PartialEq)]
pub struct Line {
    /// The first bin's centre and the bins' width (Hz).
    pub f0: f64,
    pub df: f64,
    /// The level of value 0 and the step per value (dB).
    pub db0: f32,
    pub step: f32,
    /// UTC of its end (s).
    pub time: f64,
    pub levels: Vec<u8>,
}

#[derive(Debug, PartialEq)]
pub enum Frame {
    Audio(Audio),
    Line(Line),
}

fn at<const N: usize>(b: &[u8], i: usize) -> Option<[u8; N]> {
    b.get(i..i + N)?.try_into().ok()
}

/// A binary message; none for a kind that isn't used here, or a short one.
pub fn parse(b: &[u8]) -> Option<Frame> {
    let (kind, flags) = (*b.first()?, *b.get(1)?);
    let n = u16::from_le_bytes(at(b, 2)?) as usize;
    match kind {
        1 if flags & (MULAW | OPUS) == 0 => {
            let time = (flags & TIME != 0)
                .then(|| at(b, 16).map(f64::from_le_bytes))
                .map_or(Some(None), |t| t.map(Some))?;
            let from = 16 + if time.is_some() { 8 } else { 0 };
            let pcm = b.get(from..from + 2 * n)?;
            Some(Frame::Audio(Audio {
                gap: flags & GAP != 0,
                stereo: flags & STEREO != 0,
                rate: u32::from_le_bytes(at(b, 8)?),
                rssi: f32::from_le_bytes(at(b, 12)?),
                time,
                pcm: (pcm.as_chunks::<2>().0.iter())
                    .map(|s| i16::from_le_bytes(*s))
                    .collect(),
            }))
        }
        2 => {
            let levels = b.get(40..)?;
            Some(Frame::Line(Line {
                f0: f64::from_le_bytes(at(b, 8)?),
                df: f64::from_le_bytes(at(b, 16)?),
                db0: f32::from_le_bytes(at(b, 24)?),
                step: f32::from_le_bytes(at(b, 28)?),
                time: f64::from_le_bytes(at(b, 32)?) / 1e3,
                levels: if flags & PACKED != 0 {
                    unpack(levels, n)?
                } else {
                    levels.get(..n)?.to_vec()
                },
            }))
        }
        _ => None,
    }
}

/// The `n` levels of a packed line: per 64 bins a 3-bit Rice parameter k,
/// then per bin the zig-zagged difference from the one before (the first's
/// from 128) as so many ones, a zero and k low bits.
fn unpack(p: &[u8], n: usize) -> Option<Vec<u8>> {
    let mut pos = 0usize;
    let mut bit = || {
        let v = p.get(pos / 8)? >> (7 - pos % 8) & 1;
        pos += 1;
        Some(v as i32)
    };
    let mut out = Vec::with_capacity(n);
    let mut prev = 128i32;
    while out.len() < n {
        let k = bit()? << 2 | bit()? << 1 | bit()?;
        for _ in 0..(n - out.len()).min(64) {
            let mut u = 0i32;
            while bit()? == 1 {
                u += 1;
                if u > 600 {
                    return None;
                }
            }
            for _ in 0..k {
                u = u << 1 | bit()?;
            }
            prev += if u & 1 == 1 { -((u + 1) >> 1) } else { u >> 1 };
            out.push(u8::try_from(prev).ok()?);
        }
    }
    Some(out)
}

#[cfg(test)]
pub mod tests {
    use super::*;

    /// A line as the server packs it (crates/web/src/wfpack.rs), with one
    /// parameter for all.
    fn pack(levels: &[u8], k: u32) -> Vec<u8> {
        let mut bits = Vec::new();
        let mut prev = 128i32;
        for block in levels.chunks(64) {
            bits.extend((0..3).rev().map(|i| k >> i & 1));
            for &v in block {
                let d = v as i32 - prev;
                prev = v as i32;
                let u = if d < 0 { -2 * d - 1 } else { 2 * d } as u32;
                bits.extend(std::iter::repeat_n(1, (u >> k) as usize));
                bits.push(0);
                bits.extend((0..k).rev().map(|i| u >> i & 1));
            }
        }
        let byte = |b: &[u32]| (0..8).fold(0, |a, i| a << 1 | b.get(i).copied().unwrap_or(0) as u8);
        bits.chunks(8).map(byte).collect()
    }

    #[test]
    fn packed_lines() {
        let l: Vec<u8> = (0..200u32).map(|i| (i * i % 251) as u8).collect();
        for k in [2, 5, 7] {
            assert_eq!(unpack(&pack(&l, k), 200).unwrap(), l, "k {k}");
        }
        assert_eq!(unpack(&pack(&l, 5)[..50], 200), None, "cut short");
    }

    #[test]
    fn messages() {
        let mut b = vec![1, TIME | GAP, 2, 0, 9, 0, 0, 0];
        b.extend(12_000u32.to_le_bytes());
        b.extend((-71.5f32).to_le_bytes());
        b.extend(1.7e9f64.to_le_bytes());
        b.extend([1, 0, 0xff, 0xff]);
        let Some(Frame::Audio(a)) = parse(&b) else {
            panic!()
        };
        assert_eq!((a.gap, a.stereo, a.rate), (true, false, 12_000));
        assert_eq!(
            (a.rssi, a.time, &a.pcm[..]),
            (-71.5, Some(1.7e9), &[1, -1][..])
        );
        assert_eq!(parse(&b[..b.len() - 1]), None, "cut short");
        b[1] |= OPUS;
        assert_eq!(parse(&b), None, "not asked for");
        assert_eq!(parse(&[]), None);
        assert_eq!(parse(&[3; 100]), None, "another kind");
    }
}
