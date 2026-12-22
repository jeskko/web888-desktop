// SPDX-License-Identifier: GPL-3.0-or-later
//! A KiwiSDR as a web888 receiver for the page: `kiwi://HOST[:PORT]`
//! (default port 8073). The adapter opens the Kiwi's sound channel in IQ
//! mode and speaks to the page the part of web888's protocol (v3,
//! web888-ng `doc/api.md`) the TDoA page uses:
//!
//! * `hello` → `hello` (wide IQ: yes), `lease` (granted), `state`;
//!   `tune`, `mode` → the Kiwi retuned, `state`; `wide {on}` → wide IQ
//!   frames; `audio {timestamps}` → audio frames and `timebase`; `ping` →
//!   `pong`. The rest is ignored.
//! * **Wide IQ** (kind 3, 16-bit, with antenna times): the Kiwi's IQ
//!   (about 12 kS/s, ±5 kHz around the dial). Times from its GPS stamps
//!   (GPS week seconds → UTC, 18 leap seconds), less the stamps'
//!   lateness ([`STAMP_LATE`]). A frame whose GPS solution is older than
//!   [`MAX_GPS_AGE`] s (or that has none) goes without a time, so the
//!   engine leaves it out; `timebase` says why.
//! * **Audio** (kind 1, 16-bit PCM at the Kiwi's rate): demodulated here
//!   from the IQ (SSB, CW at a 600 Hz pitch, AM).
//!
//! Courtesy to the Kiwis' owners: the session says it is a TDoA client
//! (`ident_user`), keeps one channel, and connects to a host at most once
//! per [`MIN_GAP`] (proxy.kiwisdr.com blocks an address after a few quick
//! connections). A Kiwi that is full or refuses (`too_busy`, `badp`) ends
//! the session as busy (close code 1013, the page doesn't retry).

use crate::ws::{ABNORMAL, CONNECT_TIMEOUT, Cmd, Out};
use futures_util::{SinkExt, StreamExt};
use num_complex::Complex32 as C32;
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::f64::consts::PI;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub(crate) const DEFAULT_PORT: u16 = 8073;
/// The IQ passband asked of the Kiwi (Hz either side of the dial). The
/// stamps' lateness was measured with this one.
const PASSBAND: f64 = 5000.0;
/// How late a KiwiSDR's GPS stamps are against the antenna (s): +1.39 to
/// +1.45 ms on three Kiwis, calibrated on RWM's second pulses (IQ mode,
/// ±5 kHz; 2026-12-20). The page's per-receiver delay takes what is left.
pub(crate) const STAMP_LATE: f64 = 1.40e-3;
/// The spread of that lateness between Kiwis (s), reported as the clock's
/// uncertainty.
const STAMP_SPREAD: f64 = 0.2e-3;
const GPS_EPOCH: f64 = 315_964_800.0;
/// GPS − UTC since 2017.
const LEAP_SECONDS: f64 = 18.0;
const WEEK: f64 = 604_800.0;
/// The oldest GPS solution (s) whose stamps are used (healthy Kiwis: 0-2).
pub(crate) const MAX_GPS_AGE: u8 = 10;
const KEEPALIVE: Duration = Duration::from_secs(4);
const TIMEBASE_EVERY: Duration = Duration::from_secs(10);
/// The least time between two connects to one Kiwi.
pub(crate) const MIN_GAP: Duration = Duration::from_secs(20);
/// Frames dropped after a retune (the Kiwi doesn't say when it took it).
const SETTLE: Duration = Duration::from_millis(300);
/// How the session shows in the Kiwi's user list.
const IDENT: &str = "web888-TDoA";
/// The pitch CW is heard at (Hz).
const CW_PITCH: f64 = 600.0;
/// The Kiwi's sound frames: IQ.
const SND_IQ: u8 = 0x08;

/// `HOST:PORT` of a `kiwi://` address.
pub(crate) fn parse_target(url: &str) -> Result<String, String> {
    let rest = url
        .get(..7)
        .filter(|p| p.eq_ignore_ascii_case("kiwi://"))
        .map(|_| &url[7..])
        .ok_or_else(|| format!("not a kiwi:// address: {url}"))?;
    let rest = rest.trim_end_matches('/');
    let ok = !rest.is_empty()
        && rest
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || ".-:[]".contains(c));
    if !ok {
        return Err(format!("not a KiwiSDR address: {url}"));
    }
    let has_port = if rest.starts_with('[') {
        rest.contains("]:")
    } else {
        rest.contains(':')
    };
    Ok(if has_port {
        rest.to_string()
    } else {
        format!("{rest}:{DEFAULT_PORT}")
    })
}

/// Connects to `host` no sooner than `gap` after the last connect there:
/// how long to wait (the slot is taken now).
fn slot(last: &Mutex<HashMap<String, Instant>>, host: &str, gap: Duration) -> Duration {
    let mut m = last.lock().unwrap();
    let now = Instant::now();
    let at = match m.get(host) {
        Some(&t) if t + gap > now => t + gap,
        _ => now,
    };
    m.insert(host.to_string(), at);
    at - now
}

/// `WEB888_DEBUG=kiwi`: the sessions' steps on stderr.
fn debug(msg: impl FnOnce() -> String) {
    static ON: LazyLock<bool> = LazyLock::new(|| {
        std::env::var("WEB888_DEBUG").is_ok_and(|v| v.split(',').any(|x| x == "kiwi"))
    });
    if *ON {
        eprintln!("kiwi {:.3}: {}", unix_now() % 1000.0, msg());
    }
}

static LAST_CONNECT: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);

fn unix_now() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

/// UTC (s) at the antenna of a Kiwi stamp: GPS week seconds and ns, the
/// week from the clock `now` (UTC s), less the stamps' lateness.
pub(crate) fn stamp_utc(gsec: u32, gns: u32, now: f64) -> f64 {
    let tow = gsec as f64 + gns as f64 * 1e-9;
    let gps_now = now - GPS_EPOCH + LEAP_SECONDS;
    let mut t = (gps_now / WEEK).floor() * WEEK + tow;
    if t - gps_now > WEEK / 2.0 {
        t -= WEEK;
    } else if gps_now - t > WEEK / 2.0 {
        t += WEEK;
    }
    t + GPS_EPOCH - LEAP_SECONDS - STAMP_LATE
}

/// The default passband of a mode (Hz from the dial), inside the IQ's.
fn passband(mode: &str, lo: Option<f64>, hi: Option<f64>) -> (f64, f64) {
    let (dlo, dhi) = match mode {
        "usb" => (300.0, 2700.0),
        "lsb" => (-2700.0, -300.0),
        "cw" => (-250.0, 250.0),
        _ => (-4500.0, 4500.0),
    };
    let lo = lo.unwrap_or(dlo).clamp(-PASSBAND, PASSBAND);
    let hi = hi.unwrap_or(dhi).clamp(-PASSBAND, PASSBAND);
    if lo < hi { (lo, hi) } else { (dlo, dhi) }
}

/// Audio from the IQ: a complex band-pass over the mode's passband, then
/// SSB/CW as the real part (CW moved to its pitch), AM as the envelope;
/// a slow AGC.
pub(crate) struct Demod {
    mode: String,
    taps: Vec<C32>,
    hist: Vec<C32>,
    /// CW: Hz the filtered signal is moved by, and its phase.
    shift: f64,
    phase: f64,
    rate: f64,
    dc: f32,
    level: f32,
}

const TAPS: usize = 127;

impl Demod {
    pub(crate) fn new(mode: &str, lo: f64, hi: f64, rate: f64) -> Demod {
        let fc = (lo + hi) / 2.0;
        let cut = ((hi - lo) / 2.0 / rate).min(0.5);
        let m = (TAPS / 2) as f64;
        let last = (TAPS - 1) as f64;
        // a Blackman-windowed low-pass, unity at DC, moved to the passband's centre
        let lp: Vec<f64> = (0..TAPS)
            .map(|k| {
                let x = k as f64 - m;
                let sinc = if x == 0.0 {
                    2.0 * cut
                } else {
                    (2.0 * PI * cut * x).sin() / (PI * x)
                };
                let w = 0.42 - 0.5 * (2.0 * PI * k as f64 / last).cos()
                    + 0.08 * (4.0 * PI * k as f64 / last).cos();
                sinc * w
            })
            .collect();
        let sum: f64 = lp.iter().sum::<f64>().max(1e-12);
        let taps = lp
            .iter()
            .enumerate()
            .map(|(k, h)| {
                let ph = 2.0 * PI * fc * (k as f64 - m) / rate;
                C32::new((h / sum * ph.cos()) as f32, (h / sum * ph.sin()) as f32)
            })
            .collect();
        Demod {
            mode: mode.to_string(),
            taps,
            hist: vec![C32::new(0.0, 0.0); TAPS - 1],
            shift: if mode == "cw" { CW_PITCH - fc } else { 0.0 },
            phase: 0.0,
            rate,
            dc: 0.0,
            level: 1e-4,
        }
    }

    /// Audio samples (full scale ±32767) and the passband's level (dBFS)
    /// for IQ scaled to ±1.
    pub(crate) fn run(&mut self, iq: &[C32]) -> (Vec<i16>, f32) {
        let mut x = std::mem::take(&mut self.hist);
        x.extend_from_slice(iq);
        let mut out = Vec::with_capacity(iq.len());
        let mut power = 0.0f64;
        let dphi = 2.0 * PI * self.shift / self.rate;
        for n in 0..iq.len() {
            let mut y = C32::new(0.0, 0.0);
            for (k, t) in self.taps.iter().enumerate() {
                y += t * x[n + TAPS - 1 - k];
            }
            power += y.norm_sqr() as f64;
            let a = match self.mode.as_str() {
                "am" => {
                    let e = y.norm();
                    self.dc += (e - self.dc) * 0.002;
                    e - self.dc
                }
                "cw" => {
                    self.phase = (self.phase + dphi) % (2.0 * PI);
                    (y * C32::new(self.phase.cos() as f32, self.phase.sin() as f32)).re
                }
                _ => y.re,
            };
            // AGC: the level follows peaks at once, falls slowly
            let m = a.abs();
            self.level = if m > self.level {
                m
            } else {
                self.level + (m - self.level) * 2e-4
            }
            .max(1e-6);
            let v = (a / self.level * 0.3).clamp(-1.0, 1.0);
            out.push((v * 32767.0) as i16);
        }
        self.hist = x.split_off(x.len() - (TAPS - 1));
        let db = 10.0 * (power / iq.len().max(1) as f64 + 1e-20).log10();
        (out, db as f32)
    }
}

/// The page's frames (web888-ng `ui/src/proto.ts`).
const KIND_AUDIO: u8 = 1;
const KIND_IQ: u8 = 3;
const FLAG_I16: u8 = 4;
const FLAG_TIME: u8 = 32;

/// A wide IQ frame: 16-bit, with the first sample's time when known.
pub(crate) fn iq_frame(
    seq: u32,
    frame: u64,
    centre: f64,
    rate: f64,
    time: Option<f64>,
    iq: &[[i16; 2]],
) -> Vec<u8> {
    let mut b = Vec::with_capacity(40 + 4 * iq.len());
    b.push(KIND_IQ);
    b.push(FLAG_I16 | if time.is_some() { FLAG_TIME } else { 0 });
    b.extend_from_slice(&(iq.len() as u16).to_le_bytes());
    b.extend_from_slice(&seq.to_le_bytes());
    b.extend_from_slice(&frame.to_le_bytes());
    b.extend_from_slice(&centre.to_le_bytes());
    b.extend_from_slice(&(rate as f32).to_le_bytes());
    b.extend_from_slice(&(1.0f32 / 32768.0).to_le_bytes());
    if let Some(t) = time {
        b.extend_from_slice(&t.to_le_bytes());
    }
    for [i, q] in iq {
        b.extend_from_slice(&i.to_le_bytes());
        b.extend_from_slice(&q.to_le_bytes());
    }
    b
}

/// An audio frame: 16-bit PCM, mono.
pub(crate) fn audio_frame(seq: u32, rate: f64, rssi: f32, pcm: &[i16]) -> Vec<u8> {
    let mut b = Vec::with_capacity(16 + 2 * pcm.len());
    b.push(KIND_AUDIO);
    b.push(0);
    b.extend_from_slice(&(pcm.len() as u16).to_le_bytes());
    b.extend_from_slice(&seq.to_le_bytes());
    b.extend_from_slice(&(rate.round() as u32).to_le_bytes());
    b.extend_from_slice(&rssi.to_le_bytes());
    for s in pcm {
        b.extend_from_slice(&s.to_le_bytes());
    }
    b
}

/// The Kiwi's clock as the page's `timebase` shows it.
#[derive(Clone, Copy, PartialEq, Debug)]
enum Clock {
    Unknown,
    Gps,
    Stale(u8),
    NoGps,
}

struct Session {
    host: String,
    hz: f64,
    mode: String,
    lo: f64,
    hi: f64,
    rate: Option<f64>,
    started: bool,
    wide: bool,
    audio: bool,
    timestamps: bool,
    iq_seq: u32,
    audio_seq: u32,
    frame: u64,
    last_seq: Option<u32>,
    clock: Clock,
    settle_until: Option<Instant>,
    demod: Option<Demod>,
}

/// How a session ended: the close code and reason, and whether it opened.
type End = (u16, String, bool);

impl Session {
    fn state(&self) -> String {
        json!({"type": "state", "hz": self.hz, "mode": self.mode, "lo": self.lo, "hi": self.hi})
            .to_string()
    }

    fn timebase(&self) -> String {
        let (source, unc) = match self.clock {
            Clock::Gps => ("gps".to_string(), Some(STAMP_SPREAD)),
            Clock::Stale(age) => (format!("GPS stale ({age} s)"), None),
            Clock::NoGps => ("no GPS".to_string(), None),
            Clock::Unknown => ("?".to_string(), None),
        };
        match unc {
            Some(u) => json!({"type": "timebase", "source": source, "uncertainty": u}),
            None => json!({"type": "timebase", "source": source}),
        }
        .to_string()
    }

    /// The Kiwi's tuning command for the dial.
    fn mod_cmd(&self) -> String {
        format!(
            "SET mod=iq low_cut={} high_cut={} freq={:.3}",
            -PASSBAND,
            PASSBAND,
            self.hz / 1000.0
        )
    }

    fn new_demod(&mut self) {
        if let Some(rate) = self.rate {
            self.demod = Some(Demod::new(&self.mode, self.lo, self.hi, rate));
        }
    }

    /// A message from the page: what goes to the Kiwi, what to the page.
    fn page(&mut self, text: &str, kiwi: &mut Vec<String>, out: &mut Vec<Out>) {
        let Ok(m) = serde_json::from_str::<Value>(text) else {
            return;
        };
        let f = |k: &str| m.get(k).and_then(Value::as_f64);
        match m.get("type").and_then(Value::as_str).unwrap_or("") {
            "hello" => {
                out.push(Out::Text(
                    json!({"type": "hello", "proto": 3, "server": format!("KiwiSDR {}", self.host),
                           "wide": true, "features": ["timestamps", "wide"], "radio": {"wf_decim_max": 0}})
                    .to_string(),
                ));
                out.push(Out::Text(
                    json!({"type": "lease", "granted": true}).to_string(),
                ));
                out.push(Out::Text(self.state()));
            }
            "tune" => {
                if let Some(hz) = f("hz").filter(|h| h.is_finite() && *h > 0.0) {
                    self.retune(hz, kiwi);
                    out.push(Out::Text(self.state()));
                }
            }
            "mode" => {
                if let Some(mode) = m.get("mode").and_then(Value::as_str) {
                    self.mode = mode.to_string();
                    (self.lo, self.hi) = passband(mode, f("lo"), f("hi"));
                    self.new_demod();
                    out.push(Out::Text(self.state()));
                }
            }
            "wide" => {
                self.wide = m.get("on").and_then(Value::as_bool).unwrap_or(false);
                if let Some(hz) = f("hz").filter(|h| h.is_finite() && *h > 0.0 && *h != self.hz) {
                    self.retune(hz, kiwi);
                    out.push(Out::Text(self.state()));
                }
            }
            "audio" => {
                self.audio = true;
                self.timestamps = m
                    .get("timestamps")
                    .and_then(Value::as_bool)
                    .unwrap_or(false);
                if self.timestamps {
                    out.push(Out::Text(self.timebase()));
                }
            }
            "ping" => {
                if let Some(t) = m.get("t") {
                    out.push(Out::Text(json!({"type": "pong", "t": t}).to_string()));
                }
            }
            _ => {}
        }
    }

    fn retune(&mut self, hz: f64, kiwi: &mut Vec<String>) {
        self.hz = hz;
        if self.started {
            kiwi.push(self.mod_cmd());
            self.settle_until = Some(Instant::now() + SETTLE);
        }
    }

    /// A message from the Kiwi: what goes back to it, what to the page;
    /// Err: the session ends.
    fn kiwi(
        &mut self,
        m: &[u8],
        now: f64,
        kiwi: &mut Vec<String>,
        out: &mut Vec<Out>,
    ) -> Result<(), End> {
        if m.len() < 3 {
            return Ok(());
        }
        let (tag, body) = m.split_at(3);
        match tag {
            b"MSG" => self.kiwi_msg(&String::from_utf8_lossy(body), kiwi, out),
            b"SND" => {
                self.kiwi_snd(body, now, out);
                Ok(())
            }
            _ => Ok(()),
        }
    }

    fn kiwi_msg(&mut self, s: &str, kiwi: &mut Vec<String>, out: &mut Vec<Out>) -> Result<(), End> {
        debug(|| {
            format!(
                "{}: MSG {}",
                self.host,
                s.chars().take(160).collect::<String>()
            )
        });
        for kv in s.split_whitespace() {
            let Some((k, v)) = kv.split_once('=') else {
                continue;
            };
            match k {
                "audio_rate" => {
                    let r = v.parse::<f64>().unwrap_or(12000.0) as i64;
                    kiwi.push(format!("SET AR OK in={r} out=44100"));
                }
                "sample_rate" => {
                    if let Ok(r) = v.parse::<f64>()
                        && r.is_finite()
                        && r > 0.0
                    {
                        self.rate = Some(r);
                        self.new_demod();
                    }
                }
                "too_busy" if v != "0" => {
                    let why = "KiwiSDR busy: all its channels are in use".to_string();
                    out.push(Out::Text(json!({"type": "busy", "msg": why}).to_string()));
                    return Err((1013, why, true));
                }
                "badp" if v != "0" => {
                    let why = format!(
                        "KiwiSDR refused the session (badp={v}: a password, or one session per address)"
                    );
                    out.push(Out::Text(json!({"type": "busy", "msg": why}).to_string()));
                    return Err((1013, why, true));
                }
                _ => {}
            }
        }
        if !self.started && self.rate.is_some() {
            for c in [
                "SET squelch=0 max=0",
                "SET genattn=0",
                "SET gen=0 mix=-1",
                "SET agc=0 hang=0 thresh=-100 slope=6 decay=1000 manGain=50",
                "SET compression=0",
            ] {
                kiwi.push(c.to_string());
            }
            kiwi.push(format!("SET ident_user={IDENT}"));
            self.started = true;
            if self.hz > 0.0 {
                kiwi.push(self.mod_cmd());
                self.settle_until = Some(Instant::now() + SETTLE);
            }
        }
        Ok(())
    }

    fn kiwi_snd(&mut self, body: &[u8], now: f64, out: &mut Vec<Out>) {
        // flags, seq (LE), S-meter (BE); in IQ mode: the GPS solution's
        // age, a spare byte, GPS week seconds and ns (LE); I, Q (BE i16)
        if body.len() < 17 || body[0] & SND_IQ == 0 {
            return;
        }
        let seq = u32::from_le_bytes(body[1..5].try_into().unwrap());
        let d = &body[7..];
        let age = d[0];
        let gsec = u32::from_le_bytes(d[2..6].try_into().unwrap());
        let gns = u32::from_le_bytes(d[6..10].try_into().unwrap());
        let (raw, _) = d[10..].as_chunks::<4>();
        let n = raw.len() as u64;
        if let Some(prev) = self.last_seq {
            let gap = seq.wrapping_sub(prev);
            if gap > 1 && gap < 10_000 {
                self.frame += (gap - 1) as u64 * n;
            }
        }
        self.last_seq = Some(seq);
        let frame = self.frame;
        self.frame += n;
        let clock = if gsec == 0 {
            Clock::NoGps
        } else if age > MAX_GPS_AGE {
            Clock::Stale(age)
        } else {
            Clock::Gps
        };
        if clock != self.clock {
            self.clock = clock;
            if self.timestamps {
                out.push(Out::Text(self.timebase()));
            }
        }
        if self.settle_until.is_some_and(|t| Instant::now() < t) || self.hz <= 0.0 {
            return;
        }
        let Some(rate) = self.rate else { return };
        let iq: Vec<[i16; 2]> = raw
            .iter()
            .map(|b| {
                [
                    i16::from_be_bytes([b[0], b[1]]),
                    i16::from_be_bytes([b[2], b[3]]),
                ]
            })
            .collect();
        if self.wide {
            let time = (clock == Clock::Gps).then(|| stamp_utc(gsec, gns, now));
            out.push(Out::Binary(iq_frame(
                self.iq_seq,
                frame,
                self.hz,
                rate,
                time,
                &iq,
            )));
            self.iq_seq = self.iq_seq.wrapping_add(1);
        }
        if self.audio
            && let Some(d) = self.demod.as_mut()
        {
            let x: Vec<C32> = iq
                .iter()
                .map(|&[i, q]| C32::new(i as f32 / 32768.0, q as f32 / 32768.0))
                .collect();
            let (pcm, rssi) = d.run(&x);
            out.push(Out::Binary(audio_frame(self.audio_seq, rate, rssi, &pcm)));
            self.audio_seq = self.audio_seq.wrapping_add(1);
        }
    }
}

/// One session with a Kiwi, to its end.
pub(crate) async fn run(
    url: &str,
    out: &mpsc::UnboundedSender<Out>,
    cmds: mpsc::UnboundedReceiver<Cmd>,
) -> End {
    run_with(url, out, cmds, &LAST_CONNECT, MIN_GAP).await
}

/// Before the session opens: the page ends it. Whatever else it says goes
/// to `early`, for [`next_cmd`] once the session is open.
pub(crate) async fn closed(cmds: &mut mpsc::UnboundedReceiver<Cmd>, early: &mut VecDeque<Cmd>) {
    while let Some(c) = cmds.recv().await {
        if matches!(c, Cmd::Close(..)) {
            break;
        }
        early.push_back(c);
    }
}

/// The page's next command, those from before the session opened first.
pub(crate) async fn next_cmd(
    cmds: &mut mpsc::UnboundedReceiver<Cmd>,
    early: &mut VecDeque<Cmd>,
) -> Option<Cmd> {
    match early.pop_front() {
        Some(c) => Some(c),
        None => cmds.recv().await,
    }
}

type Ws =
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>;

/// After `wait`, the Kiwi's sound channel: a new Kiwi's path, else the old.
async fn open(host: &str, wait: Duration) -> Result<Ws, String> {
    tokio::time::sleep(wait).await;
    let ts = (unix_now() * 1000.0) as u64;
    let mut why = String::new();
    for path in [
        format!("ws://{host}/kiwi/{ts}/SND"),
        format!("ws://{host}/{ts}/SND"),
    ] {
        let t = Instant::now();
        let r =
            tokio::time::timeout(CONNECT_TIMEOUT, tokio_tungstenite::connect_async(&path)).await;
        debug(|| {
            format!(
                "{path}: {} after {:.1} s",
                match &r {
                    Ok(Ok(_)) => "open".to_string(),
                    Ok(Err(e)) => e.to_string(),
                    Err(_) => "timed out".into(),
                },
                t.elapsed().as_secs_f64()
            )
        });
        match r {
            Ok(Ok((s, _))) => {
                return Ok(s);
            }
            Ok(Err(e)) => why = e.to_string(),
            Err(_) => why = "timed out".into(),
        }
    }
    Err(why)
}

async fn run_with(
    url: &str,
    out: &mpsc::UnboundedSender<Out>,
    mut cmds: mpsc::UnboundedReceiver<Cmd>,
    last: &Mutex<HashMap<String, Instant>>,
    gap: Duration,
) -> End {
    let host = match parse_target(url) {
        Ok(h) => h,
        Err(e) => return (ABNORMAL, e, false),
    };
    // at most one connect per MIN_GAP to a host
    let wait = slot(last, &host, gap);
    debug(|| {
        format!(
            "{host}: session asked, connect in {:.1} s",
            wait.as_secs_f64()
        )
    });
    let mut early = VecDeque::new();
    let ws = tokio::select! {
        r = open(&host, wait) => r,
        // switched off meanwhile: no session at the Kiwi
        _ = closed(&mut cmds, &mut early) => return (1000, String::new(), false),
    };
    let ws = match ws {
        Ok(ws) => ws,
        Err(why) => return (ABNORMAL, why, false),
    };
    let (mut sink, mut stream) = ws.split();
    if out.send(Out::Open).is_err() {
        return (ABNORMAL, "page gone".into(), true);
    }
    let mut s = Session {
        host: host.clone(),
        hz: 0.0,
        mode: "am".into(),
        lo: -4500.0,
        hi: 4500.0,
        rate: None,
        started: false,
        wide: false,
        audio: false,
        timestamps: false,
        iq_seq: 0,
        audio_seq: 0,
        frame: 0,
        last_seq: None,
        clock: Clock::Unknown,
        settle_until: None,
        demod: None,
    };
    if let Err(e) = sink.send(Message::text("SET auth t=kiwi p=")).await {
        return (ABNORMAL, e.to_string(), true);
    }
    let mut keepalive = tokio::time::interval(KEEPALIVE);
    let mut timebase = tokio::time::interval(TIMEBASE_EVERY);
    loop {
        let mut to_kiwi = Vec::new();
        let mut to_page = Vec::new();
        let mut end = None;
        tokio::select! {
            c = next_cmd(&mut cmds, &mut early) => match c {
                Some(Cmd::Text(t)) => s.page(&t, &mut to_kiwi, &mut to_page),
                Some(Cmd::Close(code, reason)) => {
                    let _ = sink.send(Message::Close(None)).await;
                    return (code, reason, true);
                }
                None => {
                    let _ = sink.send(Message::Close(None)).await;
                    return (ABNORMAL, "page gone".into(), true);
                }
            },
            m = stream.next() => match m {
                Some(Ok(Message::Binary(b))) => {
                    if let Err(e) = s.kiwi(&b, unix_now(), &mut to_kiwi, &mut to_page) { end = Some(e) }
                }
                Some(Ok(Message::Text(t))) => {
                    if let Err(e) = s.kiwi(t.as_bytes(), unix_now(), &mut to_kiwi, &mut to_page) { end = Some(e) }
                }
                Some(Ok(Message::Close(f))) => {
                    let why = f.map(|f| f.reason.to_string()).filter(|r| !r.is_empty())
                        .unwrap_or_else(|| "the KiwiSDR ended the session".into());
                    end = Some((ABNORMAL, why, true));
                }
                Some(Ok(_)) => {}
                Some(Err(e)) => end = Some((ABNORMAL, e.to_string(), true)),
                None => end = Some((ABNORMAL, "the KiwiSDR ended the session".into(), true)),
            },
            _ = keepalive.tick() => to_kiwi.push("SET keepalive".into()),
            _ = timebase.tick() => if s.timestamps { to_page.push(Out::Text(s.timebase())) },
        }
        for o in to_page {
            if out.send(o).is_err() {
                return (ABNORMAL, "page gone".into(), true);
            }
        }
        if let Some(e) = end {
            let _ = sink.send(Message::Close(None)).await;
            return e;
        }
        for c in to_kiwi {
            if let Err(e) = sink.send(Message::text(c)).await {
                return (ABNORMAL, e.to_string(), true);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;

    #[test]
    fn targets() {
        assert_eq!(
            parse_target("kiwi://kiwi.example.org").unwrap(),
            "kiwi.example.org:8073"
        );
        assert_eq!(
            parse_target("KIWI://kiwi.example.org:8074/").unwrap(),
            "kiwi.example.org:8074"
        );
        assert_eq!(
            parse_target("kiwi://[2001:db8::1]").unwrap(),
            "[2001:db8::1]:8073"
        );
        assert_eq!(
            parse_target("kiwi://[2001:db8::1]:9000").unwrap(),
            "[2001:db8::1]:9000"
        );
        for bad in ["kiwi://", "kiwi://a b", "kiwi://h/x", "ws://h", "http://h"] {
            assert!(parse_target(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn connects_spaced() {
        let last = Mutex::new(HashMap::new());
        let gap = Duration::from_secs(20);
        assert!(slot(&last, "a:1", gap).is_zero());
        let w = slot(&last, "a:1", gap);
        assert!(w > Duration::from_secs(19) && w <= gap, "{w:?}");
        // the next one queues behind the one waiting
        assert!(slot(&last, "a:1", gap) > Duration::from_secs(39));
        assert!(slot(&last, "b:1", gap).is_zero());
    }

    #[test]
    fn stamps_to_utc() {
        // 2026-12-20 21:00:00 UTC; GPS = UTC + 18 s
        let utc = 1_797_800_400.0;
        let gps = utc - GPS_EPOCH + LEAP_SECONDS;
        let tow = gps % WEEK;
        let t = stamp_utc(tow as u32, 250_000_000, utc + 0.5);
        assert!((t - (utc + 0.25 - STAMP_LATE)).abs() < 1e-6, "{t}");
        // the clock a little into the next week: the stamp's week is kept
        let t = stamp_utc(
            (WEEK - 1.0) as u32,
            0,
            utc - tow + WEEK + 10.0 - LEAP_SECONDS,
        );
        assert!(t < utc - tow + WEEK, "{t}");
    }

    #[test]
    fn demod_usb_tone() {
        // a tone 1 kHz above the dial: USB hears it, LSB doesn't
        let rate = 12_000.0;
        let x: Vec<C32> = (0..12_000)
            .map(|k| {
                let p = 2.0 * PI * 1000.0 * k as f64 / rate;
                C32::new(0.1 * p.cos() as f32, 0.1 * p.sin() as f32)
            })
            .collect();
        let level = |mode: &str| {
            let (lo, hi) = passband(mode, None, None);
            let mut d = Demod::new(mode, lo, hi, rate);
            d.run(&x).1
        };
        let (usb, lsb) = (level("usb"), level("lsb"));
        assert!((usb - -20.0).abs() < 1.0, "usb {usb} dB");
        assert!(lsb < usb - 40.0, "lsb {lsb} dB");
    }

    /// A Kiwi's sound frame in IQ mode.
    fn snd(seq: u32, age: u8, gsec: u32, gns: u32, n: usize) -> Vec<u8> {
        let mut b = b"SND".to_vec();
        b.push(SND_IQ);
        b.extend_from_slice(&seq.to_le_bytes());
        b.extend_from_slice(&[0, 0]);
        b.push(age);
        b.push(0);
        b.extend_from_slice(&gsec.to_le_bytes());
        b.extend_from_slice(&gns.to_le_bytes());
        for k in 0..n {
            b.extend_from_slice(&(k as i16).to_be_bytes());
            b.extend_from_slice(&(-(k as i16)).to_be_bytes());
        }
        b
    }

    /// Switched off while it waits for its turn, or for the Kiwi's answer:
    /// it ends, and no session opens.
    #[tokio::test]
    async fn closed_before_it_opens() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap().to_string();
        let last = Mutex::new(HashMap::new());
        let gap = Duration::from_secs(20);
        for turn in ["connecting", "waiting"] {
            let (tx, rx) = mpsc::unbounded_channel();
            let (out, mut events) = mpsc::unbounded_channel();
            let url = format!("kiwi://{addr}");
            let t0 = Instant::now();
            let close = async {
                tokio::time::sleep(Duration::from_millis(100)).await;
                tx.send(Cmd::Close(1000, String::new())).unwrap();
            };
            let (end, ()) = tokio::join!(run_with(&url, &out, rx, &last, gap), close);
            assert_eq!(end, (1000, String::new(), false), "{turn}");
            assert!(t0.elapsed() < Duration::from_secs(2), "{turn}");
            assert!(events.try_recv().is_err(), "{turn}");
        }
        // only the first reached the Kiwi
        assert!(l.accept().await.is_ok());
        let again = tokio::time::timeout(Duration::from_millis(200), l.accept()).await;
        assert!(again.is_err());
    }

    /// A pretend Kiwi: the session's commands are checked, three IQ frames
    /// sent (one lost before the third), then a frame with a stale GPS.
    #[tokio::test]
    async fn session_against_a_pretend_kiwi() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let now = unix_now();
        let tow = ((now - GPS_EPOCH + LEAP_SECONDS) % WEEK) as u32;
        let kiwi = tokio::spawn(async move {
            let (tcp, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(tcp).await.unwrap();
            let mut got = Vec::new();
            let next = async |ws: &mut tokio_tungstenite::WebSocketStream<_>| loop {
                match ws.next().await {
                    Some(Ok(Message::Text(t))) if t.as_str() != "SET keepalive" => {
                        return t.to_string();
                    }
                    Some(Ok(_)) => continue,
                    _ => return String::new(),
                }
            };
            got.push(next(&mut ws).await); // auth
            ws.send(Message::binary(b"MSG audio_rate=12000".to_vec()))
                .await
                .unwrap();
            got.push(next(&mut ws).await); // AR OK
            ws.send(Message::binary(
                b"MSG sample_rate=11998.900 too_busy=0 badp=0".to_vec(),
            ))
            .await
            .unwrap();
            while !got.last().unwrap().starts_with("SET mod=iq") {
                got.push(next(&mut ws).await);
            }
            tokio::time::sleep(SETTLE + Duration::from_millis(50)).await;
            for (seq, age) in [(10u32, 1u8), (11, 1), (13, 1), (14, 200)] {
                ws.send(Message::binary(snd(seq, age, tow, 500_000_000, 512)))
                    .await
                    .unwrap();
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
            let _ = ws.close(None).await;
            got
        });
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (ctx, crx) = mpsc::unbounded_channel();
        for m in [
            r#"{"type":"hello","proto":3,"codecs":["mulaw"]}"#,
            r#"{"type":"audio","codec":"mulaw","timestamps":true}"#,
            r#"{"type":"mode","mode":"usb"}"#,
            r#"{"type":"tune","hz":7050000}"#,
            r#"{"type":"wide","on":true,"hz":7050000,"bits":16,"timestamps":true}"#,
        ] {
            ctx.send(Cmd::Text(m.into())).unwrap();
        }
        let last = Mutex::new(HashMap::new());
        let end = run_with(
            &format!("kiwi://127.0.0.1:{port}"),
            &tx,
            crx,
            &last,
            MIN_GAP,
        )
        .await;
        drop(ctx);
        let got = kiwi.await.unwrap();
        assert_eq!(got[0], "SET auth t=kiwi p=");
        assert_eq!(got[1], "SET AR OK in=12000 out=44100");
        assert!(
            got.iter().any(|c| c == "SET ident_user=web888-TDoA"),
            "{got:?}"
        );
        assert_eq!(
            got.last().unwrap(),
            "SET mod=iq low_cut=-5000 high_cut=5000 freq=7050.000"
        );
        assert!(end.2, "{end:?}");

        let mut texts = Vec::new();
        let mut iq = Vec::new();
        let mut audio = 0;
        while let Ok(o) = rx.try_recv() {
            match o {
                Out::Text(t) => texts.push(serde_json::from_str::<Value>(&t).unwrap()),
                Out::Binary(b) if b[0] == KIND_IQ => iq.push(b),
                Out::Binary(b) if b[0] == KIND_AUDIO => audio += 1,
                _ => {}
            }
        }
        let types: Vec<&str> = texts.iter().map(|m| m["type"].as_str().unwrap()).collect();
        assert!(
            types.starts_with(&["hello", "lease", "state", "timebase"]),
            "{types:?}"
        );
        assert_eq!(texts.last().unwrap()["source"], "GPS stale (200 s)");
        assert!(
            texts
                .iter()
                .any(|m| m["type"] == "timebase" && m["source"] == "gps")
        );
        assert_eq!(
            texts.iter().rev().find(|m| m["type"] == "state").unwrap()["hz"],
            7_050_000.0
        );
        assert_eq!(audio, 4);
        // frames 0, 512, 1536 (one lost), 2048 untimed
        let frame = |b: &[u8]| u64::from_le_bytes(b[8..16].try_into().unwrap());
        let frames: Vec<u64> = iq.iter().map(|b| frame(b)).collect();
        assert_eq!(frames, [0, 512, 1536, 2048]);
        assert_eq!(iq[0][1], FLAG_I16 | FLAG_TIME);
        assert_eq!(iq[3][1], FLAG_I16);
        let centre = f64::from_le_bytes(iq[0][16..24].try_into().unwrap());
        assert_eq!(centre, 7_050_000.0);
        let t = f64::from_le_bytes(iq[0][32..40].try_into().unwrap());
        let want = stamp_utc(tow, 500_000_000, now);
        assert!((t - want).abs() < 1e-6, "{t} vs {want}");
        // the samples: I = k, Q = -k, little-endian
        let s = |b: &[u8], k: usize| i16::from_le_bytes([b[40 + 2 * k], b[41 + 2 * k]]);
        assert_eq!((s(&iq[0], 6), s(&iq[0], 7)), (3, -3));
    }
}
