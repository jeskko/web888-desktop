// SPDX-License-Identifier: GPL-3.0-or-later
//! What a session's waterfall lines show: the strongest signals (as
//! ui/peaks.ts finds them in a window) and a picture.

use super::frames::Line;

/// Peaks at least this far above the floor count (dB).
const LEAST_DB: f64 = 8.0;

#[derive(Debug, PartialEq)]
pub struct Peak {
    pub hz: f64,
    pub db: f64,
    /// Above the noise floor (dB).
    pub snr: f64,
    /// Where it is 3 dB down or at the floor + 3 dB (Hz).
    pub width: f64,
}

#[derive(Debug, PartialEq)]
pub struct Peaks {
    pub floor: f64,
    pub lo: f64,
    pub hi: f64,
    pub bin: f64,
    pub lines: usize,
    pub peaks: Vec<Peak>,
}

/// The lines of the newest one's view, newest first.
fn same<'a>(lines: impl DoubleEndedIterator<Item = &'a Line>) -> Vec<&'a Line> {
    let mut it = lines.rev().peekable();
    let Some(&last) = it.peek() else {
        return Vec::new();
    };
    it.take_while(|l| (l.f0, l.df, l.levels.len()) == (last.f0, last.df, last.levels.len()))
        .collect()
}

/// The bins' levels averaged as power (dB), and the noise floor.
fn average(lines: &[&Line]) -> (Vec<f64>, f64) {
    let n = lines[0].levels.len();
    let mut p = vec![0f64; n];
    for l in lines {
        for (p, &v) in p.iter_mut().zip(&l.levels) {
            *p += 10f64.powf((l.db0 + l.step * v as f32) as f64 / 10.0);
        }
    }
    let db: Vec<f64> = (p.iter())
        .map(|p| 10.0 * (p / lines.len() as f64).log10())
        .collect();
    let mut sorted = db.clone();
    sorted.sort_by(f64::total_cmp);
    (db, sorted[n * 3 / 10])
}

/// The strongest signals first; none without lines.
pub fn peaks<'a>(lines: impl DoubleEndedIterator<Item = &'a Line>, most: usize) -> Option<Peaks> {
    let same = same(lines);
    let last = *same.first().filter(|l| !l.levels.is_empty())?;
    let n = last.levels.len();
    let (db, floor) = average(&same);
    let mut out = Vec::new();
    let mut taken = vec![false; n];
    let mut order: Vec<usize> = (0..n).collect();
    order.sort_by(|&a, &b| db[b].total_cmp(&db[a]));
    for i in order {
        if out.len() >= most || db[i] < floor + LEAST_DB {
            break;
        }
        if taken[i] {
            continue;
        }
        // down each side to the valley around it: one signal
        let edge = (db[i] - 3.0).max(floor + 3.0);
        let (mut a, mut b) = (i, i);
        while a > 0 && !taken[a - 1] && db[a - 1] > edge {
            a -= 1;
        }
        while b < n - 1 && !taken[b + 1] && db[b + 1] > edge {
            b += 1;
        }
        let width = (b - a + 1) as f64 * last.df;
        let falls = |from: usize, to: usize| db[to] > floor + 3.0 && db[to] <= db[from] + 1.0;
        while a > 0 && !taken[a - 1] && falls(a, a - 1) {
            a -= 1;
        }
        while b < n - 1 && !taken[b + 1] && falls(b, b + 1) {
            b += 1;
        }
        // the shoulder of a stronger one beside it is no signal of its own
        let shoulder = (a > 0 && taken[a - 1] && db[a - 1] >= db[i] - 1.0)
            || (b < n - 1 && taken[b + 1] && db[b + 1] >= db[i] - 1.0);
        taken[a..=b].fill(true);
        if !shoulder {
            out.push(Peak {
                hz: last.f0 + i as f64 * last.df,
                db: db[i],
                snr: db[i] - floor,
                width,
            });
        }
    }
    Some(Peaks {
        floor,
        lo: last.f0 - last.df / 2.0,
        hi: last.f0 + (n as f64 - 0.5) * last.df,
        bin: last.df,
        lines: same.len(),
        peaks: out,
    })
}

/// The picture's width, the spectrum's height above the waterfall, the
/// scale's between them, and the waterfall's rows at most.
const WIDTH: usize = 1024;
const GRAPH: usize = 140;
const SCALE: usize = 22;
const ROWS: usize = 420;
/// The levels shown: from this far under the floor, so many dB.
const UNDER: f64 = 5.0;
const RANGE: f64 = 60.0;

type Rgb = [u8; 3];

/// A level's colour, 0 to 1: black, blue, cyan, yellow, white.
fn colour(x: f64) -> Rgb {
    const C: [[f64; 3]; 6] = [
        [0.0, 0.0, 16.0],
        [16.0, 24.0, 110.0],
        [20.0, 120.0, 190.0],
        [70.0, 210.0, 170.0],
        [250.0, 220.0, 70.0],
        [255.0, 255.0, 255.0],
    ];
    let x = x.clamp(0.0, 1.0) * (C.len() - 1) as f64;
    let i = (x as usize).min(C.len() - 2);
    let f = x - i as f64;
    std::array::from_fn(|k| (C[i][k] + f * (C[i + 1][k] - C[i][k])) as u8)
}

/// The digits and the point, 3 x 5 (rows from the top, 3 bits each).
fn glyph(c: char) -> [u8; 5] {
    match c {
        '0' => [7, 5, 5, 5, 7],
        '1' => [2, 6, 2, 2, 7],
        '2' => [7, 1, 7, 4, 7],
        '3' => [7, 1, 3, 1, 7],
        '4' => [5, 5, 7, 1, 1],
        '5' => [7, 4, 7, 1, 7],
        '6' => [7, 4, 7, 5, 7],
        '7' => [7, 1, 2, 2, 2],
        '8' => [7, 5, 7, 5, 7],
        '9' => [7, 5, 7, 1, 7],
        _ => [0, 0, 0, 0, 2],
    }
}

/// A round step for the scale: at most ten in the span.
fn step(span: f64) -> f64 {
    let least = span / 10.0;
    let ten = 10f64.powf(least.log10().floor());
    [1.0, 2.0, 5.0, 10.0].map(|m| m * ten)[..]
        .iter()
        .copied()
        .find(|&s| s >= least)
        .unwrap_or(10.0 * ten)
}

pub struct Picture {
    pub png: Vec<u8>,
    /// What it covers (Hz, UTC s).
    pub lo: f64,
    pub hi: f64,
    pub from: f64,
    pub to: f64,
}

/// The averaged spectrum above, a scale (kHz with `offset` Hz added), and
/// the waterfall, newest at the top. None without lines.
pub fn picture<'a>(
    lines: impl DoubleEndedIterator<Item = &'a Line>,
    offset: f64,
) -> Option<Picture> {
    let same = same(lines);
    let last = *same.first().filter(|l| !l.levels.is_empty())?;
    let n = last.levels.len();
    let (db, floor) = average(&same);
    let level = |db: f64| (db - floor + UNDER) / RANGE;
    // the bins of a column: the strongest is shown, so nothing narrow is lost
    let bins = |x: usize| x * n / WIDTH..((x + 1) * n / WIDTH).max(x * n / WIDTH + 1);
    let per_row = same.len().div_ceil(ROWS);
    let rows = same.len().div_ceil(per_row);
    let height = GRAPH + SCALE + rows;
    let mut img = vec![[0u8; 3]; WIDTH * height];

    for x in 0..WIDTH {
        let top = bins(x).map(|i| db[i]).fold(f64::MIN, f64::max);
        let h = (level(top).clamp(0.0, 1.0) * (GRAPH - 1) as f64) as usize;
        for y in GRAPH - 1 - h..GRAPH {
            let edge = y == GRAPH - 1 - h;
            img[y * WIDTH + x] = if edge { [120, 230, 200] } else { [20, 60, 80] };
        }
    }
    for (r, part) in same.chunks(per_row).enumerate() {
        for x in 0..WIDTH {
            let v = (part.iter())
                .flat_map(|l| bins(x).map(|i| (l.db0 + l.step * l.levels[i] as f32) as f64))
                .fold(f64::MIN, f64::max);
            img[(GRAPH + SCALE + r) * WIDTH + x] = colour(level(v));
        }
    }
    let (lo, hi) = (
        last.f0 - last.df / 2.0,
        last.f0 + (n as f64 - 0.5) * last.df,
    );
    let s = step(hi - lo);
    let decimals = if s < 1000.0 { 1 } else { 0 } + (s < 100.0) as usize;
    let mut f = ((lo + offset) / s).ceil() * s;
    while f <= hi + offset {
        let x = ((f - offset - lo) / (hi - lo) * WIDTH as f64) as usize;
        for y in (0..GRAPH).step_by(4).chain(GRAPH..GRAPH + 6) {
            if x < WIDTH {
                img[y * WIDTH + x] = [150, 150, 150];
            }
        }
        // the figures, twice their size
        let text = format!("{:.decimals$}", f / 1e3);
        let left = x as i64 - text.len() as i64 * 4;
        for (c, ch) in text.chars().enumerate() {
            for (gy, row) in glyph(ch).into_iter().enumerate() {
                for (px, py) in (0..6).flat_map(|px| [(px, 0), (px, 1)]) {
                    let at = left + 8 * c as i64 + px;
                    if row >> (2 - px / 2) & 1 == 1 && (0..WIDTH as i64).contains(&at) {
                        img[(GRAPH + 9 + 2 * gy + py) * WIDTH + at as usize] = [230, 230, 230];
                    }
                }
            }
        }
        f += s;
    }

    let mut out = Vec::new();
    let mut e = png::Encoder::new(&mut out, WIDTH as u32, height as u32);
    e.set_color(png::ColorType::Rgb);
    e.set_depth(png::BitDepth::Eight);
    let mut w = e.write_header().ok()?;
    w.write_image_data(img.as_flattened()).ok()?;
    w.finish().ok()?;
    Some(Picture {
        png: out,
        lo,
        hi,
        from: same.last()?.time,
        to: last.time,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(f0: f64, time: f64, at: &[(usize, u8)]) -> Line {
        let mut levels: Vec<u8> = (0..512).map(|i| 20 + (i * 7 % 5) as u8).collect();
        for &(i, v) in at {
            levels[i] = v;
        }
        Line {
            f0,
            df: 100.0,
            db0: -120.0,
            step: 0.5,
            time,
            levels,
        }
    }

    #[test]
    fn the_strongest_signals() {
        let old = line(6e6, 0.0, &[(100, 200)]);
        let signals = [(50, 120), (51, 140), (52, 119), (300, 80)];
        let l = [&old, &line(7e6, 1.0, &signals), &line(7e6, 2.0, &signals)];
        let p = peaks(l.into_iter(), 10).unwrap();
        assert_eq!(p.lines, 2, "the old view's is left out");
        let hz: Vec<f64> = p.peaks.iter().map(|p| p.hz).collect();
        assert_eq!(hz, [7_005_100.0, 7_030_000.0]);
        assert!((p.peaks[0].db - -50.0).abs() < 0.1);
        assert!((p.floor - -109.5).abs() < 1.0, "{}", p.floor);
        assert_eq!(peaks(l.into_iter(), 1).unwrap().peaks.len(), 1);
        assert_eq!(peaks([].into_iter(), 1), None);
    }

    #[test]
    fn a_picture() {
        let l: Vec<Line> = (0..900)
            .map(|k| line(7e6, k as f64, &[(256, 150)]))
            .collect();
        let p = picture(l.iter(), 0.0).unwrap();
        assert_eq!((p.from, p.to), (0.0, 899.0));
        let d = png::Decoder::new(std::io::Cursor::new(&p.png));
        let r = d.read_info().unwrap();
        let i = r.info();
        assert_eq!(i.width as usize, WIDTH);
        assert_eq!(i.height as usize, GRAPH + SCALE + 300, "three lines a row");
        assert!(picture([].into_iter(), 0.0).is_none());
    }

    #[test]
    fn the_scale() {
        assert_eq!(step(100_000.0), 10_000.0);
        assert_eq!(step(120_000.0), 20_000.0);
        assert_eq!(step(937.5), 100.0);
    }
}
