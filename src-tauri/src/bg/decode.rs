// SPDX-License-Identifier: GPL-3.0-or-later
//! A session's decoders: the ones the receiver's page runs as WebAssembly
//! (web888-ng's crates), here as they are, each on a thread of its own.
//! What they put out is kept longer than a page does: somebody comes for
//! it later.

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use web888_digi_wasm as digi;

/// The audio rate the decoders take.
pub const RATE: f64 = 12_000.0;

/// The decoders, by the names the tools use.
pub const NAMES: [&str; 8] = ["ft8", "ft4", "ft2", "wspr", "js8", "cw", "rtty", "psk"];

/// Decodes kept of FT8 and the like (a busy band's night), signals kept of
/// CW and the like, and the characters of each.
const KEEP_DECODES: usize = 30_000;
const KEEP_SIGNALS: usize = 1000;
const KEEP_TEXT: usize = 4000;

/// What the audio is of: made anew at each tuning (`n`).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tuned {
    pub n: u64,
    pub mode: String,
    pub dial: f64,
    pub lo: f64,
    pub hi: f64,
    pub pitch: f64,
}

impl Tuned {
    /// The frequency of an audio tone (Hz).
    fn rf(&self, hz: f64) -> f64 {
        match self.mode.as_str() {
            "lsb" => self.dial - hz,
            "cw" => self.dial + hz - self.pitch,
            _ => self.dial + hz,
        }
    }

    /// The audio the passband lets through, inside its skirts (as the page
    /// has it, ui/src/cw.ts).
    fn band(&self) -> (f64, f64) {
        let (a, b) = match self.mode.as_str() {
            "lsb" => (-self.hi, -self.lo),
            "cw" => (self.lo + self.pitch, self.hi + self.pitch),
            _ => (self.lo, self.hi),
        };
        let (a, b) = ((a + 25.0).max(100.0), (b - 25.0).min(5500.0));
        if b - a < 80.0 {
            let c = (a + b) / 2.0;
            (c - 40.0, c + 40.0)
        } else {
            (a, b)
        }
    }
}

/// The modes a decoder works in.
pub fn modes(name: &str) -> &'static [&'static str] {
    match name {
        "cw" | "rtty" => &["usb", "lsb", "cw"],
        "psk" => &["usb", "lsb"],
        _ => &["usb"],
    }
}

/// The passband a decoder wants in USB (Hz above the dial).
pub fn passband(name: &str) -> (f64, f64) {
    if name == "wspr" {
        (1250.0, 1750.0)
    } else {
        (100.0, 3200.0)
    }
}

/// A piece of audio.
#[derive(Clone)]
pub struct Piece {
    /// The first sample's number, without a break while none are lost.
    pub first: u64,
    pub pcm: Arc<[f32]>,
    /// The first sample's UTC by the receiver, if it says; and when it came.
    pub time: Option<f64>,
    pub came: f64,
    pub tuned: Arc<Tuned>,
}

/// A decode, a message or a signal with its text.
#[derive(Clone, Debug)]
struct Row {
    /// Whose text it adds to: the tuning and the decoder's number.
    id: (u64, u64),
    first: f64,
    last: f64,
    rf: f64,
    text: String,
    /// It may go on.
    active: bool,
    more: Value,
}

/// What a decoder has.
#[derive(Default)]
struct Got {
    rows: VecDeque<Row>,
    /// Periods decoded (FT8 and the like).
    periods: u64,
    /// The period being waited for (UTC, s).
    next: Option<f64>,
}

impl Got {
    fn row(&mut self, id: (u64, u64)) -> Option<&mut Row> {
        self.rows.iter_mut().rev().find(|r| r.id == id)
    }

    fn add(&mut self, r: Row, keep: usize) {
        if self.rows.len() >= keep {
            // the oldest that is over, else the oldest
            let k = self.rows.iter().position(|r| !r.active).unwrap_or(0);
            self.rows.remove(k);
        }
        self.rows.push_back(r);
    }
}

/// A running decoder; it ends when dropped or stopped, its decodes stay.
pub struct Decoder {
    tx: Option<mpsc::Sender<Piece>>,
    got: Arc<Mutex<Got>>,
    slots: bool,
}

/// Seconds since 1970 as "2026-12-22 08:41:15".
pub fn utc(t: f64) -> Value {
    if !t.is_finite() || t <= 0.0 {
        return Value::Null;
    }
    let (days, s) = ((t / 86400.0).floor() as i64, t as i64 % 86400);
    let (y, m, d) = date(days);
    json!(format!(
        "{y}-{m:02}-{d:02} {:02}:{:02}:{:02}",
        s / 3600,
        s / 60 % 60,
        s % 60
    ))
}

/// The date so many days after 1970-01-01.
pub fn date(days: i64) -> (i64, u32, u32) {
    // years from March of year 0, in eras of 400
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    (y, m as u32, (doy - (153 * mp + 2) / 5 + 1) as u32)
}

impl Decoder {
    pub fn start(name: &str) -> std::io::Result<Self> {
        let mut run: Box<dyn Run> = match name {
            "ft8" => Box::new(Digi::new(digi::FT8, 15.0, 14.0)),
            "ft4" => Box::new(Digi::new(digi::FT4, 7.5, 6.6)),
            // (two of its periods, and what starts in them to its end)
            "ft2" => Box::new(Digi::new(digi::FT2, 7.5, 10.0)),
            "wspr" => Box::new(Digi::new(digi::WSPR, 120.0, 114.0)),
            "js8" => Box::new(Js8::new()),
            "cw" => Box::new(Cw::default()),
            "rtty" => Box::new(Rtty::default()),
            "psk" => Box::new(Psk::default()),
            _ => return Err(std::io::Error::other("no such decoder")),
        };
        let got = Arc::new(Mutex::new(Got::default()));
        let (tx, rx) = mpsc::channel::<Piece>();
        let out = got.clone();
        std::thread::Builder::new()
            .name(format!("bg-{name}"))
            .spawn(move || {
                let mut n = None;
                for p in rx {
                    if n != Some(p.tuned.n) {
                        n = Some(p.tuned.n);
                        // what was going on isn't any more
                        out.lock()
                            .unwrap()
                            .rows
                            .iter_mut()
                            .for_each(|r| r.active = false);
                        run.tuned(&p.tuned);
                    }
                    run.push(&p, &out);
                }
                let mut g = out.lock().unwrap();
                g.next = None;
                g.rows.iter_mut().for_each(|r| r.active = false);
            })?;
        Ok(Self {
            tx: Some(tx),
            got,
            slots: matches!(name, "ft8" | "ft4" | "ft2" | "wspr" | "js8"),
        })
    }

    pub fn on(&self) -> bool {
        self.tx.is_some()
    }

    pub fn stop(&mut self) {
        self.tx = None;
    }

    pub fn push(&self, p: &Piece) {
        if let Some(tx) = &self.tx {
            let _ = tx.send(p.clone());
        }
    }

    pub fn count(&self) -> usize {
        self.got.lock().unwrap().rows.len()
    }

    /// The newest `limit` since `since` (UTC, s), oldest first. `offset`:
    /// a converter's (Hz).
    pub fn decodes(&self, since: f64, limit: usize, offset: f64) -> Value {
        let g = self.got.lock().unwrap();
        // (a signal still heard counts as new)
        let mut fit: Vec<&Row> = g.rows.iter().filter(|r| r.last >= since).collect();
        fit.sort_by(|a, b| a.last.total_cmp(&b.last));
        let shown = fit[fit.len().saturating_sub(limit)..].iter().map(|r| {
            let mut o = json!({ "utc": utc(r.first), "khz": ((r.rf + offset).round() / 1e3) });
            if !self.slots || r.last > r.first {
                o["last"] = utc(r.last);
            }
            if !self.slots {
                o["active"] = json!(r.active);
            }
            for (k, v) in r.more.as_object().into_iter().flatten() {
                o[k] = v.clone();
            }
            o["text"] = json!(r.text);
            o
        });
        let mut o = json!({
            "on": self.on(),
            "count": fit.len(),
            "older_left_out": fit.len() > limit,
            "decodes": shown.collect::<Vec<_>>(),
        });
        if self.slots {
            o["periods_decoded"] = json!(g.periods);
            o["period_now"] = g.next.map_or(Value::Null, utc);
        }
        o
    }
}

trait Run: Send {
    /// Another tuning: a new stream.
    fn tuned(&mut self, t: &Tuned);
    fn push(&mut self, p: &Piece, out: &Mutex<Got>);
}

/// Sample numbers to UTC: by the receiver's times, or (an older one that
/// gives none) by when the audio came and this computer's clock: a piece
/// is late by its way here, and the least late says the most.
#[derive(Default)]
struct Clock {
    offset: Option<f64>,
    timed: bool,
}

impl Clock {
    fn observe(&mut self, p: &Piece) {
        if let Some(t) = p.time {
            self.offset = Some(t - p.first as f64 / RATE);
            self.timed = true;
        } else if !self.timed {
            let o = p.came - (p.first + p.pcm.len() as u64) as f64 / RATE;
            self.offset = Some(match self.offset {
                // (the sample rate is a little off: it may creep up)
                Some(now) if o < now + 1.0 => o.min(now + 1e-5),
                _ => o,
            });
        }
    }
}

/// Keeps the newest audio and gives out the periods that are whole (as
/// ui/src/digi.ts, the skimmers' own).
struct Slots {
    period: f64,
    collect: f64,
    kept: VecDeque<f32>,
    first: u64,
    next: Option<f64>,
}

impl Slots {
    fn new(period: f64, collect: f64) -> Self {
        Self {
            period,
            collect,
            kept: VecDeque::new(),
            first: 0,
            next: None,
        }
    }

    fn reset(&mut self) {
        self.kept.clear();
        self.next = None;
    }

    /// A period's UTC start and its audio, when it is complete enough.
    fn push(&mut self, p: &Piece, clock: &Clock) -> Option<(f64, Vec<f32>)> {
        if self.kept.is_empty() || p.first != self.first + self.kept.len() as u64 {
            self.reset();
            self.first = p.first;
        }
        self.kept.extend(p.pcm.iter());
        let offset = clock.offset?;
        let now = offset + (self.first + self.kept.len() as u64) as f64 / RATE;
        let boundary = (now / self.period).ceil() * self.period;
        let mut start = *self.next.get_or_insert(boundary);
        // more than a period away: a clock stepped
        if now >= start + self.period + self.collect || start > now + self.period {
            start = boundary;
            self.next = Some(start);
        }
        let mut whole = None;
        if now >= start + self.collect {
            self.next = Some(start + self.period);
            let from = ((start - offset) * RATE).round() - self.first as f64;
            if from >= 0.0 {
                let n = (self.collect * RATE) as usize;
                let audio = self.kept.iter().skip(from as usize).take(n);
                whole = Some((start, audio.copied().collect()));
            }
        }
        let keep = ((self.period.max(self.collect) + 1.0) * RATE) as usize;
        if self.kept.len() > keep {
            let over = self.kept.len() - keep;
            self.kept.drain(..over);
            self.first += over as u64;
        }
        whole
    }
}

/// FT8, FT4, FT2 and WSPR.
struct Digi {
    mode: u32,
    slots: Slots,
    clock: Clock,
    dec: digi::Decoders,
    n: u64,
}

impl Digi {
    fn new(mode: u32, period: f64, collect: f64) -> Self {
        Self {
            mode,
            slots: Slots::new(period, collect),
            clock: Clock::default(),
            dec: digi::Decoders::default(),
            n: 0,
        }
    }
}

impl Run for Digi {
    fn tuned(&mut self, _: &Tuned) {
        self.slots.reset();
        self.dec.reset(); // another band's callsigns
    }

    fn push(&mut self, p: &Piece, out: &Mutex<Got>) {
        self.clock.observe(p);
        let slot = self.slots.push(p, &self.clock);
        out.lock().unwrap().next = self.slots.next;
        let Some((start, audio)) = slot else { return };
        // done before the next one is due
        let end = Instant::now() + Duration::from_secs_f64(self.slots.period - 1.0);
        let Some((rows, _)) = self.dec.decode(self.mode, false, &audio, Some(end)) else {
            return;
        };
        let mut g = out.lock().unwrap();
        g.periods += 1;
        for r in rows {
            let mut more = json!({ "snr": r.snr.round() });
            if let Some(d) = r.drift {
                more["drift_hz"] = json!(d.round());
            }
            if r.uncertain {
                more["uncertain"] = json!(true);
            }
            self.n += 1;
            let start = start + r.at as f64;
            let row = Row {
                id: (p.tuned.n, self.n),
                first: start,
                last: start,
                rf: p.tuned.rf(r.hz),
                text: r.text,
                active: false,
                more,
            };
            g.add(row, KEEP_DECODES);
        }
    }
}

/// JS8's four speeds: period, the part decoded (s), tone spacing (Hz).
const JS8: [(web888_js8::Submode, &str, f64, f64, f64); 4] = [
    (web888_js8::Submode::Normal, "normal", 15.0, 14.0, 6.25),
    (web888_js8::Submode::Fast, "fast", 10.0, 9.2, 10.0),
    (web888_js8::Submode::Turbo, "turbo", 6.0, 5.4, 20.0),
    (web888_js8::Submode::Slow, "slow", 30.0, 28.5, 3.125),
];

struct Js8 {
    slots: Vec<Slots>,
    clock: Clock,
    frames: web888_js8::Frames,
    n: u64,
}

impl Js8 {
    fn new() -> Self {
        let slots = JS8.iter().map(|m| Slots::new(m.2, m.3)).collect();
        Self {
            slots,
            clock: Clock::default(),
            frames: web888_js8::Frames::new(),
            n: 0,
        }
    }

    /// A period's frames into messages: a message's next frame comes at
    /// about its frequency, a few periods later at most.
    fn join(&mut self, k: usize, frames: &[web888_js8::Frame], start: f64, t: &Tuned, g: &mut Got) {
        let (_, speed, period, _, baud) = JS8[k];
        for r in g.rows.iter_mut().rev().take(300) {
            if r.active && r.more["speed"] == speed && start - r.last > 3.0 * period {
                r.active = false;
            }
        }
        let mut frames: Vec<_> = frames.iter().collect();
        frames.sort_by(|a, b| a.freq.total_cmp(&b.freq));
        for f in frames {
            let Some(u) = web888_js8::message::unpack(f.bits >> 3, f.kind) else {
                continue;
            };
            let rf = t.rf(f.freq as f64);
            let (first, last) = (f.kind & 1 != 0, f.kind & 2 != 0);
            let open = g.rows.iter_mut().rev().take(300).find(|r| {
                !first
                    && r.active
                    && r.more["speed"] == speed
                    && (r.rf - rf).abs() <= 4.0 * baud
                    && r.last < start
            });
            let said = [("from", u.from), ("to", u.to), ("grid", u.grid)];
            if let Some(r) = open {
                // consecutive periods: "…" for a frame not heard
                if start - r.last > 1.5 * period {
                    r.text += "…";
                }
                r.text += &u.text;
                (r.last, r.rf, r.active) = (start, rf, !last);
                r.more["snr"] = json!(f.snr.round());
                if last {
                    r.more["complete"] = json!(r.more["start_missed"].is_null());
                }
                for (k, v) in said {
                    if let (Some(v), true) = (v, r.more[k].is_null()) {
                        r.more[k] = json!(v);
                    }
                }
                continue;
            }
            let mut more =
                json!({ "speed": speed, "snr": f.snr.round(), "complete": first && last });
            if !first {
                more["start_missed"] = json!(true);
            }
            for (k, v) in said {
                if let Some(v) = v {
                    more[k] = json!(v);
                }
            }
            self.n += 1;
            let row = Row {
                id: (t.n, self.n),
                first: start,
                last: start,
                rf,
                text: u.text,
                active: !last,
                more,
            };
            g.add(row, KEEP_DECODES);
        }
    }
}

impl Run for Js8 {
    fn tuned(&mut self, _: &Tuned) {
        self.slots.iter_mut().for_each(Slots::reset);
    }

    fn push(&mut self, p: &Piece, out: &Mutex<Got>) {
        self.clock.observe(p);
        for k in 0..JS8.len() {
            let Some((start, audio)) = self.slots[k].push(p, &self.clock) else {
                continue;
            };
            let frames = self.frames.decode(JS8[k].0, &audio);
            let mut g = out.lock().unwrap();
            g.periods += 1;
            self.join(k, &frames, start, &p.tuned, &mut g);
        }
        out.lock().unwrap().next = self.slots[0].next;
    }
}

/// New text of a signal, which begins with its first.
fn text(g: &mut Got, t: &Tuned, id: u32, hz: f64, text: &str, now: f64, more: Value) {
    let id = (t.n, id as u64);
    if g.row(id).is_none() {
        if text.trim().is_empty() {
            return;
        }
        let row = Row {
            id,
            first: now,
            last: now,
            rf: t.rf(hz),
            text: String::new(),
            active: true,
            more,
        };
        g.add(row, KEEP_SIGNALS);
    }
    let r = g.row(id).expect("just there");
    r.text += text;
    r.last = now;
    let over = r.text.chars().count().saturating_sub(KEEP_TEXT);
    if over > 0 {
        r.text = r.text.chars().skip(over).collect();
    }
}

/// The signals heard now, by the decoder's number, frequency and figures.
fn active(g: &mut Got, t: &Tuned, now: Vec<(u32, f64, Value)>) {
    g.rows.iter_mut().for_each(|r| r.active = false);
    for (id, hz, more) in now {
        if let Some(r) = g.row((t.n, id as u64)) {
            (r.rf, r.active, r.more) = (t.rf(hz), true, more);
        }
    }
}

/// The skimmers for CW, RTTY and PSK are alike: audio in, events out.
macro_rules! skimmer {
    ($name:ident, $skim:ty, $event:pat => $new:expr, $a:ident => $figures:expr) => {
        #[derive(Default)]
        struct $name {
            s: $skim,
            runs: u64,
        }

        impl Run for $name {
            fn tuned(&mut self, t: &Tuned) {
                let (lo, hi) = t.band();
                self.s = <$skim>::new(lo, hi);
                self.runs = 0;
            }

            fn push(&mut self, p: &Piece, out: &Mutex<Got>) {
                self.s.push(&p.pcm);
                let ev = self.s.poll();
                if ev.is_empty() && self.s.runs == self.runs {
                    return;
                }
                self.runs = self.s.runs;
                let now = p.time.unwrap_or(p.came);
                let mut g = out.lock().unwrap();
                for e in ev {
                    #[allow(irrefutable_let_patterns)]
                    if let $event = e {
                        let (id, hz, new): (u32, f64, String) = $new;
                        text(&mut g, &p.tuned, id, hz, &new, now, json!({}));
                    }
                }
                let act = self.s.active();
                let act = act.iter().map(|$a| ($a.id, $a.hz, $figures)).collect();
                active(&mut g, &p.tuned, act);
            }
        }
    };
}

skimmer!(CwSkim, web888_cw::Skimmer, web888_cw::Event { id, hz, text, .. } => (id, hz, text), a => {
    // (neither is measured at first)
    let mut o = json!({});
    if a.wpm > 0.0 {
        o["wpm"] = json!(a.wpm.round());
    }
    if a.snr > -90.0 {
        o["snr"] = json!(a.snr.round());
    }
    o
});
skimmer!(Rtty, web888_fsk::Skimmer, web888_fsk::Event::Text { id, hz, text, .. } => (id, hz, text), a => json!({
    "baud": a.params.baud,
    "shift_hz": a.params.shift().round(),
    "charset": a.params.charset.to_string(),
    "snr": a.snr.max(-99.0).round(),
    "locked": a.locked,
}));
skimmer!(Psk, web888_psk::Skimmer, web888_psk::Event::Text { id, hz, text, .. } => (id, hz, text), a => json!({
    "baud": a.baud,
}));

/// The CW skimmer with its text from the neural decoder, as the page has
/// it unless told otherwise.
#[derive(Default)]
struct Cw(CwSkim);

impl Run for Cw {
    fn tuned(&mut self, t: &Tuned) {
        self.0.tuned(t);
        self.0.s.neural = true;
    }

    fn push(&mut self, p: &Piece, out: &Mutex<Got>) {
        self.0.push(p, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Audio from sample `first` in pieces of 0.1 s, its value the sample's
    /// number, timed so that sample 0 was at `t0`.
    fn pieces(first: u64, seconds: f64, t0: f64) -> impl Iterator<Item = Piece> {
        let n = (seconds * 10.0) as u64;
        (0..n).map(move |k| {
            let first = first + k * 1200;
            Piece {
                first,
                pcm: (first..first + 1200).map(|i| i as f32).collect(),
                time: Some(t0 + first as f64 / RATE),
                came: 0.0,
                tuned: Arc::default(),
            }
        })
    }

    fn periods(s: &mut Slots, p: impl Iterator<Item = Piece>) -> Vec<(f64, f32, usize)> {
        let mut c = Clock::default();
        p.filter_map(|p| {
            c.observe(&p);
            s.push(&p, &c)
        })
        .map(|(t, a)| (t, a[0], a.len()))
        .collect()
    }

    #[test]
    fn whole_periods() {
        // the audio begins 4 s into a period: the first whole one is next
        let mut s = Slots::new(15.0, 14.0);
        let got = periods(&mut s, pieces(0, 50.0, 1_000_004.0 - 10.0));
        // (1 000 005 is a multiple of 15)
        let at = |t: f64| ((t - 999_994.0) * RATE) as f32;
        assert_eq!(got, [1_000_005.0, 1_000_020.0].map(|t| (t, at(t), 168_000)));
    }

    #[test]
    fn a_period_with_a_hole_isnt_decoded() {
        let mut s = Slots::new(15.0, 14.0);
        let first = pieces(0, 20.0, 1_000_004.0);
        let rest = pieces(21 * RATE as u64, 40.0, 1_000_004.0);
        let got = periods(&mut s, first.chain(rest));
        let t: Vec<f64> = got.iter().map(|g| g.0).collect();
        assert_eq!(t, [1_000_005.0, 1_000_035.0, 1_000_050.0]);
    }

    #[test]
    fn time_without_the_receivers() {
        // pieces come 0.05 to 0.35 s late: the least late counts
        let mut c = Clock::default();
        for (k, mut p) in pieces(0, 5.0, 0.0).enumerate() {
            p.time = None;
            p.came = 5000.0 + (p.first + 1200) as f64 / RATE + 0.05 + 0.1 * (k % 4) as f64;
            c.observe(&p);
        }
        assert!((c.offset.unwrap() - 5000.05).abs() < 0.002);
    }

    /// What `name` decodes in `x`, noise added, the audio beginning at
    /// 1 000 003 UTC and the dial on 7074 kHz.
    fn heard(name: &str, mut x: Vec<f32>) -> serde_json::Value {
        let mut r = 1u32;
        for v in &mut x {
            r = r.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *v += 0.1 * ((r >> 16) as f32 / 32768.0 - 1.0);
        }
        let mut d = Decoder::start(name).unwrap();
        let tuned = Tuned {
            n: 1,
            mode: "usb".into(),
            dial: 7_074_000.0,
            ..Tuned::default()
        };
        let tuned = Arc::new(tuned);
        for (k, c) in x.chunks(1200).enumerate() {
            let first = k as u64 * 1200;
            d.push(&Piece {
                first,
                pcm: c.into(),
                time: Some(1_000_003.0 + first as f64 / RATE),
                came: 0.0,
                tuned: tuned.clone(),
            });
        }
        d.stop();
        let end = Instant::now() + Duration::from_secs(20);
        while d.count() == 0 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        d.decodes(0.0, 10, 0.0)
    }

    #[test]
    fn an_ft8_signal() {
        use web888_ftx::{msg, tones};
        let t = tones::ft8(msg::pack("CQ N0AAA FN42").unwrap());
        // half a second into the period at 1 000 005, 2 s of audio before it
        let start = (2.5 * RATE) as usize;
        let n = 17 * RATE as usize;
        let x = tones::synth(&t, 6.25, tones::Shape::Ft8, 1500.0, RATE, start, n, 0.1);
        let v = heard("ft8", x);
        let one = &v["decodes"][0];
        assert_eq!(one["text"], "CQ N0AAA FN42", "{v}");
        assert_eq!(
            (&one["khz"], &one["utc"]),
            (&json!(7075.5), &utc(1_000_005.0))
        );
        assert_eq!(
            (v["count"].as_u64(), v["periods_decoded"].as_u64()),
            (Some(1), Some(1))
        );
    }

    #[test]
    fn an_ft2_signal_has_its_periods_time() {
        use web888_ftx::{ft2, msg, tones};
        let t = tones::ft4(msg::pack("CQ N0AAA FN42").unwrap());
        // 0.3 s into the second period of the slot at 1 000 005
        let start = ((2.0 + 3.75 + 0.3) * RATE) as usize;
        let n = (12.5 * RATE) as usize;
        let baud = ft2::BAUD as f64;
        let x = tones::synth(&t, baud, tones::Shape::Ft4, 1500.0, RATE, start, n, 0.1);
        let v = heard("ft2", x);
        let one = &v["decodes"][0];
        assert_eq!(one["text"], "CQ N0AAA FN42", "{v}");
        assert_eq!(one["utc"], utc(1_000_008.75));
        assert_eq!(v["count"].as_u64(), Some(1));
    }

    #[test]
    fn a_psk_signal() {
        // BPSK31: a 0 turns the phase over, through zero
        let text = " de n0call n0call cq cq de n0call n0call pse k ";
        let mut bits = vec![0; 40];
        bits.extend(web888_psk::varicode::encode(text));
        bits.extend([1; 30]);
        let sym = (RATE / 31.25) as usize;
        let (mut now, mut x) = (1.0, Vec::new());
        for b in bits {
            let next = if b == 0 { -now } else { now };
            for i in 0..sym {
                let w = (std::f64::consts::PI * i as f64 / sym as f64).cos();
                let a = (now + next) / 2.0 + (now - next) / 2.0 * w;
                let t = x.len() as f64 / RATE;
                x.push((0.2 * a * (std::f64::consts::TAU * 1200.0 * t).sin()) as f32);
            }
            now = next;
        }
        let mut r = 1u32;
        for v in &mut x {
            r = r.wrapping_mul(1_103_515_245).wrapping_add(12_345);
            *v += 0.05 * ((r >> 16) as f32 / 32768.0 - 1.0);
        }
        let mut d = Decoder::start("psk").unwrap();
        let tuned = Arc::new(Tuned {
            n: 1,
            mode: "usb".into(),
            dial: 14_070_000.0,
            lo: 100.0,
            hi: 3200.0,
            pitch: 0.0,
        });
        for (k, c) in x.chunks(1200).enumerate() {
            let first = k as u64 * 1200;
            d.push(&Piece {
                first,
                pcm: c.into(),
                time: Some(1e6 + first as f64 / RATE),
                came: 0.0,
                tuned: tuned.clone(),
            });
        }
        d.stop();
        // (its thread lets go of what it has when it is done)
        let end = Instant::now() + Duration::from_secs(20);
        while Arc::strong_count(&d.got) > 1 && Instant::now() < end {
            std::thread::sleep(Duration::from_millis(20));
        }
        let v = d.decodes(0.0, 10, 0.0);
        let one = &v["decodes"][0];
        assert!(
            one["text"]
                .as_str()
                .unwrap_or("")
                .contains("cq cq de n0call"),
            "{v}"
        );
        assert!(
            (one["khz"].as_f64().unwrap() - 14_071.2).abs() < 0.01,
            "{v}"
        );
        assert_eq!(
            (&one["baud"], &one["active"]),
            (&json!(31.25), &json!(false))
        );
    }

    #[test]
    fn dates() {
        assert_eq!(utc(1_766_393_275.0), "2025-12-22 08:47:55");
        assert_eq!(utc(951_782_400.0), "2000-02-29 00:00:00");
        assert_eq!(date(0), (1970, 1, 1));
        assert_eq!(utc(0.0), Value::Null);
    }

    #[test]
    fn frequencies_and_passbands() {
        let t = |mode: &str, lo, hi| Tuned {
            mode: mode.into(),
            dial: 7e6,
            lo,
            hi,
            pitch: 700.0,
            n: 1,
        };
        let usb = t("usb", 100.0, 3200.0);
        assert_eq!((usb.rf(1000.0), usb.band()), (7_001_000.0, (125.0, 3175.0)));
        let lsb = t("lsb", -2700.0, -300.0);
        assert_eq!((lsb.rf(1000.0), lsb.band()), (6_999_000.0, (325.0, 2675.0)));
        let cw = t("cw", -200.0, 200.0);
        assert_eq!((cw.rf(700.0), cw.band()), (7e6, (525.0, 875.0)));
        // a narrow one is widened round its middle
        assert_eq!(t("cw", -25.0, 25.0).band(), (660.0, 740.0));
    }

    #[test]
    fn the_newest_since() {
        let mut g = Got::default();
        for k in 0..5 {
            let row = Row {
                id: (1, k),
                first: 100.0 * k as f64 + 1.0,
                last: 100.0 * k as f64 + 1.0,
                rf: 7_074_000.0 + k as f64,
                text: k.to_string(),
                active: k == 0,
                more: json!({ "snr": -5.0 }),
            };
            g.add(row, 4);
        }
        // full: the oldest that is over went, the active one stayed
        let d = Decoder {
            tx: None,
            got: Arc::new(Mutex::new(g)),
            slots: true,
        };
        let text = |v: &Value| {
            let d = v["decodes"].as_array().unwrap();
            d.iter()
                .map(|r| r["text"].as_str().unwrap().to_string())
                .collect::<String>()
        };
        assert_eq!(text(&d.decodes(0.0, 10, 0.0)), "0234");
        let two = d.decodes(150.0, 2, 1000.0);
        assert_eq!(
            (text(&two), &two["older_left_out"]),
            ("34".into(), &json!(true))
        );
        assert_eq!(two["decodes"][1]["khz"], 7075.004);
        assert_eq!(two["decodes"][1]["snr"], -5.0);
    }
}
