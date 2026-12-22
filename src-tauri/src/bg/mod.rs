// SPDX-License-Identifier: GPL-3.0-or-later
//! Background sessions: a receiver listened to with no window, for the MCP
//! endpoint's programs (mcp.rs). Each is a session of its own at the
//! receiver, as a window's page is, with its dial, decoders (decode.rs),
//! spectrum (spectrum.rs) and recording (record.rs).
//!
//! It takes one of the receiver's few channels, so it has an end from the
//! start, there are a few at most, and what the receiver's owner limits
//! (time, idling, a kick) ends it for good; only a connection that broke
//! is made again. What it decoded stays until it is stopped.
//!
//! Frequencies in here are the receiver's own (Hz); the tools' are kHz on
//! the air, with a converter's offset.

mod decode;
mod frames;
mod record;
mod spectrum;

use crate::receivers::Receiver;
use crate::ws::{self, To};
use decode::{Decoder, Piece, RATE, Tuned};
use frames::{Audio, Frame, Line};
use futures_util::{SinkExt, StreamExt};
use record::Recording;
use serde_json::{Value, json};
use std::collections::{BTreeMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;
use tokio::sync::{mpsc, watch};
use tokio::time::Instant;
use tokio_tungstenite::tungstenite::Message;

/// Sessions at a time, and ended ones kept for their decodes.
const MOST: usize = 4;
const MOST_ENDED: usize = 8;
/// How long one runs unless told, and at most (minutes).
pub const MINUTES: f64 = 60.0;
const MINUTES_MOST: f64 = 24.0 * 60.0;
/// How long to wait before each new try after a connection broke (s).
const AGAIN: [u64; 5] = [2, 5, 10, 30, 60];
/// One that lasted this long was a good one: the waits begin anew.
const STEADY: Duration = Duration::from_secs(120);
/// A receiver says something every second: this long without is a dead
/// connection.
const SILENCE: Duration = Duration::from_secs(30);
/// The waterfall asked for, and the lines kept (10 min).
const BINS: u32 = 2048;
const FPS: u32 = 2;
const LINES: usize = 1200;
/// Its width unless told (Hz).
const SPAN: f64 = 100_000.0;
/// A recording that is waited for, and the longest (s).
pub const RECORD_WAIT: f64 = 120.0;
const RECORD_MOST: f64 = 6.0 * 3600.0;

/// What a session is to receive.
#[derive(Clone, Debug, Default)]
pub struct Want {
    /// The dial (kHz on the air).
    pub khz: Option<f64>,
    pub mode: Option<String>,
    pub span_khz: Option<f64>,
}

const MODES: [&str; 10] = [
    "usb", "lsb", "cw", "am", "sam", "sal", "sar", "sas", "iq", "nbfm",
];

#[derive(Clone, Debug, PartialEq)]
enum Link {
    Connecting,
    Open,
    /// Broken; it is tried again.
    Broken(String),
    Ended(String),
}

/// The radio as its hello tells.
#[derive(Clone, Debug, Default)]
struct Radio {
    adc: f64,
    lo: f64,
    hi: f64,
    decim: (f64, f64),
    /// A converter's: on the air = the receiver's + this.
    offset: f64,
}

struct Now {
    link: Link,
    /// It has been open.
    been: bool,
    radio: Radio,
    server: String,
    want: Want,
    /// The receiver's `state`, whole.
    state: Value,
    /// Granted, or the place in the queue.
    lease: Option<(bool, u64)>,
    level: f32,
    /// The receiver's last complaint.
    problem: String,
    tuned: Arc<Tuned>,
    decoders: BTreeMap<String, Decoder>,
    lines: VecDeque<Line>,
    /// The next sample's number.
    next: u64,
    recording: Option<Recording>,
    recorded: String,
    /// To the receiver, while connected.
    tx: Option<mpsc::UnboundedSender<Value>>,
    /// Times the connection was made again.
    again: u32,
}

struct Inner {
    id: u32,
    rx: Receiver,
    downloads: PathBuf,
    started: f64,
    end: Instant,
    now: Mutex<Now>,
    /// Something changed (`until`).
    changed: watch::Sender<()>,
    stop: watch::Sender<bool>,
}

#[derive(Clone)]
pub struct Session(Arc<Inner>);

/// The sessions there are.
#[derive(Clone)]
pub struct Sessions {
    downloads: PathBuf,
    all: Arc<Mutex<(u32, Vec<Session>)>>,
}

/// How a connection ended.
enum End {
    /// For good.
    Over(String),
    Broken(String),
}

fn unix() -> f64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs_f64()
}

fn round(x: f64, digits: i32) -> f64 {
    let k = 10f64.powi(digits);
    (x * k).round() / k
}

impl Radio {
    fn of(hello: &Value) -> Self {
        let r = &hello["radio"];
        let f = |k: &str| r[k].as_f64().unwrap_or_default();
        Self {
            adc: f("adc_hz"),
            lo: f("rf_lo"),
            hi: f("rf_hi"),
            decim: (f("wf_decim_min").max(1.0), f("wf_decim_max").max(1.0)),
            offset: f("freq_offset_hz"),
        }
    }

    fn khz(&self, hz: f64) -> f64 {
        (hz + self.offset).round() / 1e3
    }

    fn hz(&self, khz: f64) -> f64 {
        (khz * 1e3 - self.offset).round()
    }

    /// The narrowest view at least this wide.
    fn decim_for(&self, span: f64) -> f64 {
        let mut d = self.decim.0;
        while d * 2.0 <= self.decim.1 && self.adc / (d * 2.0) >= span {
            d *= 2.0;
        }
        d
    }

    fn covers(&self, khz: f64) -> Result<f64, String> {
        let hz = self.hz(khz);
        if hz.is_finite() && (self.lo..=self.hi).contains(&hz) {
            return Ok(hz);
        }
        Err(format!(
            "the receiver covers {} to {} kHz",
            self.khz(self.lo),
            self.khz(self.hi)
        ))
    }
}

impl Now {
    fn on(&self) -> Vec<&str> {
        let on = self.decoders.iter().filter(|(_, d)| d.on());
        on.map(|(n, _)| n.as_str()).collect()
    }

    /// The mode's message: the decoders' passband in USB.
    fn mode_message(&self, mode: &str) -> Value {
        let mut m = json!({ "type": "mode", "mode": mode });
        let bands = self.on().into_iter().map(decode::passband);
        let all = bands.reduce(|a, b| (a.0.min(b.0), a.1.max(b.1)));
        if let ("usb", Some((lo, hi))) = (mode, all) {
            m["lo"] = json!(lo);
            m["hi"] = json!(hi);
        }
        m
    }

    fn view_message(&self, dial: f64, span: f64) -> Value {
        json!({ "type": "wf", "center_hz": dial, "decim": self.radio.decim_for(span) as u32, "bins": BINS, "fps": FPS, "pack": true })
    }

    /// What makes the receiver's session this one, after its hello.
    fn messages(&self, hello: &Value) -> Result<Vec<Value>, String> {
        let proto = hello["proto"].as_u64().unwrap_or(2).clamp(2, 3);
        let feature = |f: &str| {
            let all = hello["features"].as_array();
            all.is_some_and(|a| a.iter().any(|x| x == f))
        };
        let mut audio = json!({ "type": "audio", "agc": true, "audio_rate": RATE as u32, "codec": "pcm16", "nr": 0, "nb": 0, "notch": false, "squelch": false });
        if feature("timestamps") {
            audio["timestamps"] = json!(true);
        }
        let mut out = vec![
            json!({ "type": "hello", "proto": proto, "codecs": ["pcm16"] }),
            audio,
        ];
        let mut dial = self.state["hz"].as_f64().unwrap_or(self.radio.lo);
        if let Some(k) = self.want.khz {
            dial = self.radio.covers(k)?;
            out.push(json!({ "type": "tune", "hz": dial }));
        }
        let mode = self.want.mode.as_deref();
        if let Some(m) = mode.or(self.state["mode"].as_str()) {
            out.push(self.mode_message(m));
        }
        let span = self.want.span_khz.map_or(SPAN, |s| s * 1e3);
        out.push(self.view_message(dial, span));
        Ok(out)
    }

    /// The receiver is tuned as asked.
    fn as_wanted(&self) -> bool {
        let at = self.state["hz"].as_f64().unwrap_or_default();
        let khz = self.want.khz.map(|k| self.radio.hz(k));
        khz.is_none_or(|h| (h - at).abs() < 1.0)
            && (self.want.mode.as_deref()).is_none_or(|m| self.state["mode"] == m)
    }

    fn say(&self, m: Value) -> Result<(), String> {
        let tx = self.tx.as_ref().ok_or_else(|| self.not_open())?;
        tx.send(m).map_err(|_| self.not_open())
    }

    fn not_open(&self) -> String {
        match &self.link {
            Link::Ended(w) => format!("this session is over ({w}); its decodes can still be read"),
            Link::Broken(w) => format!("the connection broke ({w}); it is being made again"),
            _ => "not connected yet".into(),
        }
    }

    /// The receiver's new state: another tuning starts the decoders anew.
    fn stated(&mut self, s: Value) {
        let f = |k: &str| s[k].as_f64().unwrap_or_default();
        let t = Tuned {
            n: self.tuned.n,
            mode: s["mode"].as_str().unwrap_or_default().into(),
            dial: f("hz"),
            lo: f("lo"),
            hi: f("hi"),
            pitch: f("pitch"),
        };
        if t != *self.tuned {
            self.tuned = Arc::new(Tuned { n: t.n + 1, ..t });
        }
        self.state = s;
    }

    fn heard(&mut self, a: Audio) {
        self.level = a.rssi;
        if a.gap {
            self.skip();
        }
        if let Some(r) = &mut self.recording {
            let done = if r.fits(a.rate, a.stereo) {
                r.write(&a.pcm).map_err(|e| e.to_string())
            } else {
                Err("the audio changed".into())
            };
            match done {
                Ok(false) => {}
                Ok(true) => self.recorded(None),
                Err(e) => self.recorded(Some(e)),
            }
        }
        if a.stereo || a.rate != RATE as u32 {
            return;
        }
        let n = a.pcm.len() as u64;
        let piece = Piece {
            first: self.next,
            pcm: a.pcm.iter().map(|&s| s as f32 / 32768.0).collect(),
            time: a.time,
            came: unix(),
            tuned: self.tuned.clone(),
        };
        self.next += n;
        self.decoders.values().for_each(|d| d.push(&piece));
    }

    /// Samples were lost: what comes next doesn't join what was before.
    fn skip(&mut self) {
        self.next += RATE as u64;
    }

    /// The recording is done.
    fn recorded(&mut self, problem: Option<String>) {
        let Some(r) = self.recording.take() else {
            return;
        };
        self.recorded = match (r.finish(), problem) {
            (Ok(Some(p)), None) => p.display().to_string(),
            (Ok(Some(p)), Some(e)) => format!("{} (cut short: {e})", p.display()),
            (Ok(None), _) => "nothing was recorded".into(),
            (Err(e), _) => format!("the recording failed: {e}"),
        };
    }

    fn end(&mut self, why: &str) {
        self.link = Link::Ended(why.into());
        self.tx = None;
        self.recorded(None);
        self.decoders.values_mut().for_each(Decoder::stop);
    }
}

impl Session {
    fn now(&self) -> MutexGuard<'_, Now> {
        self.0.now.lock().unwrap()
    }

    pub fn receiver(&self) -> &Receiver {
        &self.0.rx
    }

    pub fn name(&self) -> String {
        format!("bg{}", self.0.id)
    }

    fn ended(&self) -> bool {
        matches!(self.now().link, Link::Ended(_))
    }

    fn change(&self, f: impl FnOnce(&mut Now)) {
        f(&mut self.now());
        self.0.changed.send_replace(());
    }

    /// Waits until `f` has an answer; none within the time.
    async fn until<T>(&self, time: Duration, f: impl Fn(&Now) -> Option<T>) -> Option<T> {
        let mut changed = self.0.changed.subscribe();
        let wait = async {
            loop {
                if let Some(t) = f(&self.now()) {
                    return t;
                }
                if changed.changed().await.is_err() {
                    std::future::pending::<()>().await;
                }
            }
        };
        tokio::time::timeout(time, wait).await.ok()
    }

    pub fn state(&self) -> Value {
        let n = self.now();
        let r = &n.radio;
        let (status, problem) = match &n.link {
            Link::Connecting => ("connecting", n.problem.clone()),
            Link::Open => ("receiving", n.problem.clone()),
            Link::Broken(w) => ("connection broken, trying again", w.clone()),
            Link::Ended(w) => ("over", w.clone()),
        };
        let over = matches!(n.link, Link::Ended(_));
        let left = (self.0.end - Instant::now()).as_secs_f64() / 60.0;
        let mut o = json!({
            "session": self.name(),
            "receiver": self.0.rx.name,
            "status": status,
            "started": decode::utc(self.0.started),
            "minutes_left": if over { 0.0 } else { round(left, 1) },
            "decoders_on": n.on(),
        });
        if !problem.is_empty() {
            o["problem"] = json!(problem);
        }
        if let Some(hz) = n.state["hz"].as_f64() {
            o["khz"] = json!(r.khz(hz));
            o["mode"] = n.state["mode"].clone();
            o["passband_hz"] = json!([n.state["lo"], n.state["hi"]]);
            o["level_dbfs"] = json!(round(n.level as f64, 0));
            o["receiver_range_khz"] = json!([r.khz(r.lo), r.khz(r.hi)]);
            let (c, d) = (&n.state["wf"]["center_hz"], &n.state["wf"]["decim"]);
            if let (Some(c), Some(d)) = (c.as_f64(), d.as_f64()) {
                let half = r.adc / d / 2.0;
                o["waterfall_khz"] = json!([r.khz(c - half), r.khz(c + half)]);
            }
            o["server"] = json!(n.server);
        }
        if let (false, Some((granted, place))) = (over, n.lease) {
            o["channel"] = if granted {
                json!("ours")
            } else {
                json!(format!("waiting, position {place}"))
            };
        }
        let have = n
            .decoders
            .iter()
            .map(|(k, d)| (k.clone(), json!(d.count())));
        let have: serde_json::Map<_, _> = have.collect();
        if !have.is_empty() {
            o["decodes"] = have.into();
        }
        if let Some(r) = &n.recording {
            o["recording"] = json!({ "file": r.path, "seconds": round(r.seconds(), 0) });
        } else if !n.recorded.is_empty() {
            o["last_recording"] = json!(n.recorded);
        }
        if n.again > 0 {
            o["connected_again"] = json!(n.again);
        }
        o
    }

    pub async fn tune(&self, want: Want) -> Result<Value, String> {
        {
            let mut n = self.now();
            let was = n.state["hz"].as_f64().ok_or_else(|| n.not_open())?;
            let hz = want.khz.map(|k| n.radio.covers(k)).transpose()?;
            let mode = want.mode.as_deref().map(known_mode).transpose()?;
            if let Some(m) = &mode {
                for d in n.on() {
                    fits(d, m)?;
                }
            }
            n.problem.clear();
            if let Some(hz) = hz {
                n.say(json!({ "type": "tune", "hz": hz }))?;
                n.want.khz = want.khz;
            }
            if let Some(m) = &mode {
                n.say(n.mode_message(m))?;
                n.want.mode = Some(m.clone());
            }
            if let Some(s) = want.span_khz {
                n.want.span_khz = Some(s);
            }
            // the dial in the view
            let dial = hz.unwrap_or(was);
            let centre = n.state["wf"]["center_hz"].as_f64().unwrap_or_default();
            let decim = n.state["wf"]["decim"].as_f64().unwrap_or(1.0);
            let half = n.radio.adc / decim / 2.0;
            if want.span_khz.is_some() || (dial - centre).abs() > 0.9 * half {
                let span = n.want.span_khz.map_or(SPAN, |s| s * 1e3);
                n.say(n.view_message(dial, span))?;
            }
        }
        let done = self.until(Duration::from_secs(5), |n| n.as_wanted().then_some(()));
        if done.await.is_none() {
            let p = self.now().problem.clone();
            return Err(if p.is_empty() {
                "the receiver didn't tune as asked".into()
            } else {
                format!("the receiver didn't tune as asked: {p}")
            });
        }
        tokio::time::sleep(Duration::from_millis(500)).await;
        Ok(self.state())
    }

    /// Turns a decoder on or off.
    pub fn decoder(&self, name: &str, on: bool) -> Result<(), String> {
        let mut n = self.now();
        known_decoder(name)?;
        if !on {
            if let Some(d) = n.decoders.get_mut(name) {
                d.stop();
            }
            return Ok(());
        }
        if n.decoders.get(name).is_some_and(Decoder::on) {
            return Ok(());
        }
        let mode = n.state["mode"].as_str().map(str::to_string);
        let mode = mode.ok_or_else(|| n.not_open())?;
        if !matches!(n.link, Link::Open) {
            return Err(n.not_open());
        }
        fits(name, &mode)?;
        let d = Decoder::start(name).map_err(|e| e.to_string())?;
        n.decoders.insert(name.into(), d);
        // its passband
        let m = n.mode_message(&mode);
        n.say(m)
    }

    pub fn decodes(&self, name: &str, minutes: Option<f64>, limit: usize) -> Result<Value, String> {
        known_decoder(name)?;
        let n = self.now();
        let since = minutes.map_or(0.0, |m| unix() - 60.0 * m);
        let d = n.decoders.get(name);
        let d = d.ok_or_else(|| format!("{name} hasn't been on in this session"))?;
        Ok(d.decodes(since, limit, n.radio.offset))
    }

    /// The strongest signals in the next so many seconds.
    pub async fn signals(&self, seconds: f64, limit: usize) -> Result<Value, String> {
        let from = {
            let n = self.now();
            if !matches!(n.link, Link::Open) {
                return Err(n.not_open());
            }
            n.lines.back().map_or(0.0, |l| l.time)
        };
        tokio::time::sleep(Duration::from_secs_f64(seconds)).await;
        let n = self.now();
        let new = n.lines.iter().filter(|l| l.time > from);
        let p = spectrum::peaks(new, limit).ok_or("no waterfall came from the receiver")?;
        let r = &n.radio;
        Ok(json!({
            "from_khz": r.khz(p.lo),
            "to_khz": r.khz(p.hi),
            "resolution_hz": round(p.bin, 1),
            "noise_floor_dbfs": round(p.floor, 1),
            "averaged_lines": p.lines,
            "signals": p.peaks.iter().map(|x| json!({
                "khz": r.khz(x.hz), "dbfs": round(x.db, 1), "snr": round(x.snr, 1), "width_hz": x.width.round(),
            })).collect::<Vec<_>>(),
        }))
    }

    /// A PNG of the last minutes' waterfall, and what it shows.
    pub fn picture(&self) -> Result<(Vec<u8>, String), String> {
        let n = self.now();
        let p = spectrum::picture(n.lines.iter(), n.radio.offset);
        let p = p.ok_or("no waterfall has come from the receiver yet")?;
        let t = |t: f64| decode::utc(t).as_str().unwrap_or("?").to_string();
        let said = format!(
            "{} to {} kHz; the spectrum averaged above, the waterfall below from {} (top) to {} UTC (bottom)",
            n.radio.khz(p.lo),
            n.radio.khz(p.hi),
            t(p.to),
            t(p.from),
        );
        Ok((p.png, said))
    }

    /// Records to a file; a short one is waited for, a long one goes on by
    /// itself. 0 s: ends the one going on.
    pub async fn record(&self, seconds: f64) -> Result<Value, String> {
        if seconds <= 0.0 {
            let mut n = self.now();
            if n.recording.is_none() {
                return Err("nothing is being recorded".into());
            }
            n.recorded(None);
            return Ok(json!({ "file": n.recorded }));
        }
        let seconds = seconds.clamp(1.0, RECORD_MOST);
        let path = {
            let mut n = self.now();
            if n.recording.is_some() {
                return Err("a recording is running already (seconds 0 ends it)".into());
            }
            if !matches!(n.link, Link::Open) {
                return Err(n.not_open());
            }
            if n.lease.is_some_and(|l| !l.0) {
                return Err("no audio: the session waits for a channel".into());
            }
            let mode = n.state["mode"].as_str().unwrap_or_default().to_string();
            let rate = n.state["audio_rate"].as_u64().unwrap_or(RATE as u64);
            let stereo = matches!(mode.as_str(), "sas" | "iq");
            let khz = n.radio.khz(n.state["hz"].as_f64().unwrap_or_default());
            // 2026-11-17_091205_7074k_usb_web888.wav, as the page names them
            let t = decode::utc(unix()).as_str().unwrap_or_default().to_string();
            let t = t.replace(' ', "_").replace(':', "");
            let name = format!("{t}_{khz}k_{mode}_web888.wav");
            let r = Recording::new(&self.0.downloads, &name, rate as u32, stereo, seconds)
                .map_err(|e| format!("{}: {e}", self.0.downloads.display()))?;
            let path = r.path.display().to_string();
            n.recorded.clear();
            n.recording = Some(r);
            path
        };
        if seconds > RECORD_WAIT {
            return Ok(json!({ "file": path, "recording": true, "seconds": seconds }));
        }
        let time = Duration::from_secs_f64(seconds + 10.0);
        let done = |n: &Now| n.recording.is_none().then(|| n.recorded.clone());
        match self.until(time, done).await {
            Some(f) if Path::new(&f).is_file() => Ok(json!({ "file": f, "seconds": seconds })),
            Some(why) => Err(why),
            None => {
                let mut n = self.now();
                n.recorded(Some("the audio stopped".into()));
                Err(n.recorded.clone())
            }
        }
    }

    /// Runs until it is over.
    async fn run(self) {
        let mut stop = self.0.stop.subscribe();
        let over = async {
            tokio::select! {
                _ = stop.wait_for(|&s| s) => "stopped",
                _ = tokio::time::sleep_until(self.0.end) => "its time was up",
            }
        };
        tokio::pin!(over);
        let mut tries = 0;
        let why = loop {
            self.change(|n| n.link = Link::Connecting);
            let since = Instant::now();
            let end = tokio::select! {
                w = &mut over => break w.to_string(),
                e = self.connection() => e,
            };
            let been = {
                let mut n = self.now();
                n.tx = None;
                n.skip();
                n.been
            };
            let why = match end {
                End::Over(w) => break w,
                End::Broken(w) if !been => break w,
                End::Broken(w) => w,
            };
            // (one that lets in and breaks at once isn't asked every 2 s)
            if since.elapsed() > STEADY {
                tries = 0;
            }
            let wait = AGAIN[tries.min(AGAIN.len() - 1)];
            tries += 1;
            self.change(|n| {
                n.link = Link::Broken(why);
                n.lease = None;
                n.again += 1;
            });
            tokio::select! {
                w = &mut over => break w.to_string(),
                _ = tokio::time::sleep(Duration::from_secs(wait)) => {}
            }
        };
        self.change(|n| n.end(&why));
    }

    /// One connection, to its end.
    async fn connection(&self) -> End {
        let to = To::receiver(&self.0.rx);
        let ws = match ws::connect(&to).await {
            Ok(ws) => ws,
            Err(ws::Failed { status, why }) => {
                return match status {
                    Some(401) => {
                        End::Over("the receiver asks for a password: log in in the app".into())
                    }
                    Some(403) => End::Over("the receiver refused".into()),
                    _ => End::Broken(why),
                };
            }
        };
        let (mut sink, mut stream) = ws.split();
        let (tx, mut out) = mpsc::unbounded_channel::<Value>();
        let mut busy = String::new();
        loop {
            let msg = tokio::select! {
                Some(m) = out.recv() => {
                    if let Err(e) = sink.send(Message::text(m.to_string())).await {
                        return End::Broken(e.to_string());
                    }
                    continue;
                }
                m = tokio::time::timeout(SILENCE, stream.next()) => m,
            };
            match msg {
                Ok(Some(Ok(Message::Text(t)))) => {
                    let Ok(m) = serde_json::from_str::<Value>(&t) else {
                        continue;
                    };
                    if m["type"] == "busy" {
                        busy = m["msg"].as_str().unwrap_or("busy").to_string();
                    } else if let Err(e) = self.message(m, &tx) {
                        return End::Over(e);
                    }
                }
                Ok(Some(Ok(Message::Binary(b)))) => match frames::parse(&b) {
                    Some(Frame::Audio(a)) => self.change(|n| n.heard(a)),
                    Some(Frame::Line(l)) => self.change(|n| {
                        if n.lines.len() >= LINES {
                            n.lines.pop_front();
                        }
                        n.lines.push_back(l);
                    }),
                    None => {}
                },
                Ok(Some(Ok(Message::Close(f)))) => {
                    let (code, reason) = f.map_or((1005, String::new()), |f| {
                        (u16::from(f.code), f.reason.to_string())
                    });
                    return closed(code, reason, busy);
                }
                Ok(Some(Ok(_))) => {} // (pings are answered by the library)
                Ok(Some(Err(e))) => return End::Broken(e.to_string()),
                Ok(None) => return closed(1006, String::new(), busy),
                Err(_) => return End::Broken("nothing came for 30 s".into()),
            }
        }
    }

    /// A JSON message; an error ends the session.
    fn message(&self, m: Value, tx: &mpsc::UnboundedSender<Value>) -> Result<(), String> {
        let mut r = Ok(());
        self.change(|n| match m["type"].as_str().unwrap_or_default() {
            "hello" => {
                n.radio = Radio::of(&m);
                n.server = m["server"].as_str().unwrap_or_default().into();
                n.problem.clear();
                match n.messages(&m) {
                    Ok(all) => all.into_iter().for_each(|m| drop(tx.send(m))),
                    Err(e) => r = Err(e),
                }
                n.tx = Some(tx.clone());
                (n.link, n.been) = (Link::Open, true);
            }
            "state" => n.stated(m),
            "lease" => {
                let place = m["position"].as_u64().unwrap_or_default();
                n.lease = Some((m["granted"] == true, place));
            }
            "error" => n.problem = m["msg"].as_str().unwrap_or_default().into(),
            _ => {}
        });
        r
    }
}

/// What a close means (web888-ng's doc/api.md §6.3).
fn closed(code: u16, reason: String, busy: String) -> End {
    let own = |s: &str| {
        End::Over(if reason.is_empty() {
            s.into()
        } else {
            format!("{s}: {reason}")
        })
    };
    match code {
        1008 => own("the receiver's owner ended it"),
        4001 => own("the receiver's time limit"),
        4002 => own("the receiver's limit for idle listeners"),
        4003 => own("the receiver's daily limit"),
        4004 => own("the receiver speaks another protocol version"),
        _ if !busy.is_empty() => End::Broken(busy),
        _ if !reason.is_empty() => End::Broken(reason),
        _ => End::Broken("the receiver closed the connection".into()),
    }
}

fn known_mode(m: &str) -> Result<String, String> {
    let m = m.to_lowercase();
    if MODES.contains(&m.as_str()) {
        Ok(m)
    } else {
        Err(format!("modes: {}", MODES.join(", ")))
    }
}

fn known_decoder(name: &str) -> Result<(), String> {
    if decode::NAMES.contains(&name) {
        return Ok(());
    }
    Err(format!(
        "decoders in the background: {} (others: in a window)",
        decode::NAMES.join(", ")
    ))
}

/// Whether a decoder works in a mode.
fn fits(name: &str, mode: &str) -> Result<(), String> {
    let ok = decode::modes(name);
    if ok.contains(&mode) {
        return Ok(());
    }
    Err(format!("{name} needs mode {}", ok.join(" or ")))
}

impl Sessions {
    pub fn new(downloads: PathBuf) -> Self {
        Self {
            downloads,
            all: Arc::default(),
        }
    }

    pub fn all(&self) -> Vec<Session> {
        self.all.lock().unwrap().1.clone()
    }

    /// Those that go on.
    pub fn running(&self) -> usize {
        self.all().iter().filter(|s| !s.ended()).count()
    }

    pub fn get(&self, name: &str) -> Result<Session, String> {
        let all = self.all();
        let name = name.trim().to_lowercase();
        let one = all.iter().find(|s| s.name() == name);
        one.cloned().ok_or_else(|| {
            let names: Vec<_> = all.iter().map(Session::name).collect();
            if names.is_empty() {
                "there are no background sessions: start_background makes one".into()
            } else {
                format!("no session \"{name}\"; there are: {}", names.join(", "))
            }
        })
    }

    /// A new session, once it receives or waits for a channel.
    pub async fn start(
        &self,
        rx: Receiver,
        mut want: Want,
        decoders: &[String],
        minutes: Option<f64>,
    ) -> Result<Session, String> {
        let minutes = minutes.unwrap_or(MINUTES).clamp(1.0, MINUTES_MOST);
        want.mode = want.mode.as_deref().map(known_mode).transpose()?;
        let mut run = BTreeMap::new();
        for d in decoders {
            let d = d.to_lowercase();
            known_decoder(&d)?;
            // (all of them work in USB)
            fits(&d, want.mode.get_or_insert_with(|| "usb".into()))?;
            run.insert(d.clone(), Decoder::start(&d).map_err(|e| e.to_string())?);
        }
        let s = {
            let mut all = self.all.lock().unwrap();
            let running = all.1.iter().filter(|s| !s.ended()).count();
            if running >= MOST {
                return Err(format!(
                    "{MOST} background sessions are running, which is the most: stop one"
                ));
            }
            // the oldest that are over make room
            while all.1.len() - running >= MOST_ENDED {
                let k = all.1.iter().position(Session::ended).unwrap_or(0);
                all.1.remove(k);
            }
            all.0 += 1;
            let s = Session(Arc::new(Inner {
                id: all.0,
                rx,
                downloads: self.downloads.clone(),
                started: unix(),
                end: Instant::now() + Duration::from_secs_f64(60.0 * minutes),
                now: Mutex::new(Now {
                    link: Link::Connecting,
                    been: false,
                    radio: Radio::default(),
                    server: String::new(),
                    want,
                    state: Value::Null,
                    lease: None,
                    level: 0.0,
                    problem: String::new(),
                    tuned: Arc::default(),
                    decoders: run,
                    lines: VecDeque::new(),
                    next: 0,
                    recording: None,
                    recorded: String::new(),
                    tx: None,
                    again: 0,
                }),
                changed: watch::channel(()).0,
                stop: watch::channel(false).0,
            }));
            all.1.push(s.clone());
            s
        };
        tauri::async_runtime::spawn(s.clone().run());
        // its first audio, or the queue, or why not
        let first = s.until(ws::CONNECT_TIMEOUT + Duration::from_secs(5), |n| {
            let waits = n.lease.is_some_and(|l| !l.0);
            match &n.link {
                Link::Ended(w) => Some(Err(w.clone())),
                Link::Open if n.as_wanted() && (n.level != 0.0 || waits) => Some(Ok(())),
                _ => None,
            }
        });
        // (without an answer it goes on: its state says how it is)
        match first.await {
            Some(Err(e)) => {
                self.forget(&s);
                Err(e)
            }
            _ => Ok(s),
        }
    }

    /// Ends a session and forgets it; the file of its recording is whole
    /// then.
    pub async fn stop(&self, s: &Session) {
        s.0.stop.send_replace(true);
        s.until(Duration::from_secs(5), |n| {
            matches!(n.link, Link::Ended(_)).then_some(())
        })
        .await;
        self.forget(s);
    }

    /// The receiver is gone from the app's list: so are its sessions.
    pub fn receiver_gone(&self, id: u32) {
        for s in self.all().iter().filter(|s| s.0.rx.id == id) {
            s.0.stop.send_replace(true);
        }
    }

    pub async fn stop_all(&self) {
        let all = self.all();
        futures_util::future::join_all(all.iter().map(|s| self.stop(s))).await;
    }

    fn forget(&self, s: &Session) {
        let mut all = self.all.lock().unwrap();
        all.1.retain(|x| x.0.id != s.0.id);
    }
}

/// For the start page: the sessions, as the tools see them.
#[tauri::command]
pub fn bg_list(all: tauri::State<'_, Sessions>) -> Vec<Value> {
    all.all().iter().map(Session::state).collect()
}

#[tauri::command]
pub async fn bg_stop(session: String, all: tauri::State<'_, Sessions>) -> Result<(), String> {
    let s = all.get(&session)?;
    all.stop(&s).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::net::TcpListener;
    use tokio_tungstenite::WebSocketStream;

    type Peer = WebSocketStream<tokio::net::TcpStream>;

    async fn say(ws: &mut Peer, m: Value) {
        ws.send(Message::text(m.to_string())).await.unwrap();
    }

    /// Lets one in as web888d does, answers its messages up to its view
    /// with the state they make: that state.
    async fn accept(l: &TcpListener) -> (Peer, Value) {
        let (s, _) = l.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
        // a converter: 28 MHz on the air is 128 MHz less here
        let radio = json!({ "adc_hz": 122_880_000.0, "rf_lo": 0.0, "rf_hi": 60e6, "wf_decim_min": 4, "wf_decim_max": 8192, "freq_offset_hz": 100e6 });
        say(&mut ws, json!({ "type": "hello", "proto": 3, "server": "test", "features": ["timestamps"], "radio": radio })).await;
        let mut st = json!({ "type": "state", "hz": 1e6, "mode": "am", "lo": -4000.0, "hi": 4000.0, "audio_rate": 12000 });
        say(&mut ws, st.clone()).await;
        say(&mut ws, json!({ "type": "lease", "granted": true })).await;
        while let Some(Ok(m)) = ws.next().await {
            let Ok(t) = m.to_text() else { continue };
            let m: Value = serde_json::from_str(t).unwrap();
            for k in ["hz", "mode", "lo", "hi"] {
                if !m[k].is_null() {
                    st[k] = m[k].clone();
                }
            }
            if m["type"] == "wf" {
                st["wf"] = m;
                break;
            }
        }
        say(&mut ws, st.clone()).await;
        // 1 ms of audio
        let mut b = vec![1, 0, 12, 0, 0, 0, 0, 0];
        b.extend(12_000u32.to_le_bytes());
        b.extend((-80f32).to_le_bytes());
        b.extend([0; 24]);
        ws.send(Message::binary(b)).await.unwrap();
        (ws, st)
    }

    fn receiver(l: &TcpListener) -> Receiver {
        let url = format!("http://{}/", l.local_addr().unwrap());
        serde_json::from_value(json!({ "id": 1, "url": url, "name": "test" })).unwrap()
    }

    fn close(code: u16, why: &str) -> Message {
        Message::Close(Some(tokio_tungstenite::tungstenite::protocol::CloseFrame {
            code: code.into(),
            reason: why.to_string().into(),
        }))
    }

    async fn over(s: &Session) -> Option<String> {
        s.until(Duration::from_secs(5), |n| match &n.link {
            Link::Ended(w) => Some(w.clone()),
            _ => None,
        })
        .await
    }

    #[tokio::test]
    async fn a_broken_connection_is_made_again_a_limit_isnt() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let all = Sessions::new(std::env::temp_dir());
        let want = Want {
            khz: Some(128_074.0),
            ..Want::default()
        };
        let on = ["ft8".to_string()];
        let session = all.start(receiver(&l), want, &on, None);
        let serve = async {
            let (ws, st) = accept(&l).await;
            // (web888d takes no 1024.0 here)
            assert_eq!(st["wf"]["decim"], json!(1024));
            assert_eq!(
                (&st["hz"], &st["mode"], &st["lo"], &st["hi"]),
                (
                    &json!(28_074_000.0),
                    &json!("usb"),
                    &json!(100.0),
                    &json!(3200.0)
                )
            );
            drop(ws); // broken without a word
            let (ws, again) = accept(&l).await;
            assert_eq!(again["hz"], st["hz"]);
            ws
        };
        let (s, mut ws) = tokio::join!(session, serve);
        let s = s.unwrap();
        let back = s.until(Duration::from_secs(5), |n| {
            (n.again == 1 && n.as_wanted() && n.link == Link::Open).then_some(())
        });
        back.await.unwrap();
        let st = s.state();
        assert_eq!(
            (&st["khz"], &st["connected_again"]),
            (&json!(128_074.0), &json!(1))
        );
        assert_eq!(all.running(), 1);
        ws.send(close(4001, "an hour a day")).await.unwrap();
        let why = over(&s).await.unwrap();
        assert_eq!(why, "the receiver's time limit: an hour a day");
        // over, and its decodes can be read until it is stopped
        assert_eq!(all.running(), 0);
        assert!(s.decodes("ft8", None, 10).is_ok());
        assert!(s.decoder("cw", true).is_err());
        all.stop(&s).await;
        assert!(all.get("bg1").is_err());
        // it isn't asked again
        let more = tokio::time::timeout(Duration::from_secs(3), l.accept()).await;
        assert!(more.is_err());
    }

    #[tokio::test]
    async fn what_cant_start_leaves_nothing() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let all = Sessions::new(std::env::temp_dir());
        let want = |khz, mode: &str| Want {
            khz: Some(khz),
            mode: Some(mode.into()),
            span_khz: None,
        };
        let no = |w, d: &[&str]| {
            let d: Vec<String> = d.iter().map(|d| d.to_string()).collect();
            let (all, rx) = (all.clone(), receiver(&l));
            async move { all.start(rx, w, &d, None).await.err().unwrap() }
        };
        assert!(no(want(1e5, "fm"), &[]).await.contains("modes:"));
        assert!(
            no(want(1e5, "am"), &["ft8"])
                .await
                .contains("needs mode usb")
        );
        assert!(no(want(1e5, "usb"), &["hfdl"]).await.contains("window"));
        // out of its range: known when it has said hello
        let (e, _) = tokio::join!(no(want(7074.0, "usb"), &[]), async {
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            say(
                &mut ws,
                json!({ "type": "hello", "radio": { "rf_hi": 60e6, "freq_offset_hz": 100e6 } }),
            )
            .await;
            ws
        });
        assert_eq!(e, "the receiver covers 100000 to 160000 kHz");
        // full
        let (e, _) = tokio::join!(no(want(1.2e5, "usb"), &[]), async {
            let (s, _) = l.accept().await.unwrap();
            let mut ws = tokio_tungstenite::accept_async(s).await.unwrap();
            say(
                &mut ws,
                json!({ "type": "busy", "msg": "all channels are taken" }),
            )
            .await;
            ws.send(close(1013, "")).await.unwrap();
            ws
        });
        assert_eq!(e, "all channels are taken");
        assert!(all.all().is_empty());
    }

    #[test]
    fn the_view() {
        let r = Radio {
            adc: 122.88e6,
            decim: (4.0, 8192.0),
            ..Radio::default()
        };
        assert_eq!(r.decim_for(100e3), 1024.0); // 120 kHz
        assert_eq!(r.decim_for(1.0), 8192.0);
        assert_eq!(r.decim_for(1e9), 4.0);
    }
}
