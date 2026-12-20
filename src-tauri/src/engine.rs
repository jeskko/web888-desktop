// SPDX-License-Identifier: GPL-3.0-or-later
//! The TDoA engine natively: the server's web888-tdoa, run with the same
//! settings and output as the web page's WebAssembly worker
//! (web888-tdoa-wasm's `params` and `run`), on a thread of its own. The
//! page's `NativeWorker` (ui/native-engine.ts) stands in for the worker.
//!
//! `tdoa_run` takes one binary body: a little-endian u32 length, that
//! many bytes of JSON (`Request`), zero padding to a multiple of 4, then
//! each segment's samples (I, Q interleaved f32, in the order of the
//! JSON). It answers in the same layout: the JSON `{"ms","result"}`
//! (`result` as web888-tdoa-wasm writes it) and then the map's scores.

use num_complex::Complex32 as C32;
use serde::Deserialize;
use std::time::Instant;
use tauri::ipc::{InvokeBody, Request, Response};
use web888_tdoa::{Area, Point, Recording, Segment};

#[derive(Deserialize)]
struct Seg {
    t0: f64,
    rate: f64,
    n: usize,
}

#[derive(Deserialize)]
struct Rx {
    lat: f64,
    lon: f64,
    delay: f64,
    segs: Vec<Seg>,
}

#[derive(Deserialize)]
struct BoxArea {
    lat0: f64,
    lon0: f64,
    lat1: f64,
    lon1: f64,
}

#[derive(Deserialize)]
struct Req {
    fs: f64,
    block: f64,
    margin: f64,
    band: (f64, f64),
    notches: Vec<(f64, f64)>,
    phat: bool,
    #[serde(rename = "box")]
    area: BoxArea,
    nlat: usize,
    nlon: usize,
    receivers: Vec<Rx>,
}

/// The largest map (cells) taken.
const MAX_CELLS: usize = 4 << 20;

fn pad4(n: usize) -> usize {
    n.div_ceil(4) * 4
}

/// The request's settings and recordings from the binary body.
fn decode(body: &[u8]) -> Result<(Req, Vec<Recording>), String> {
    let len = u32::from_le_bytes(body.get(..4).ok_or("short body")?.try_into().unwrap()) as usize;
    let json = body.get(4..4 + len).ok_or("short body")?;
    let req: Req = serde_json::from_slice(json).map_err(|e| format!("bad request: {e}"))?;
    if req.nlat.saturating_mul(req.nlon) > MAX_CELLS {
        return Err("map too large".into());
    }
    let mut at = pad4(4 + len);
    let mut recs = Vec::with_capacity(req.receivers.len());
    for (k, rx) in req.receivers.iter().enumerate() {
        let mut rec = Recording {
            name: format!("rx{k}"),
            at: Point::new(rx.lat, rx.lon),
            iq: Vec::new(),
            segments: Vec::new(),
            delay: rx.delay,
        };
        for s in &rx.segs {
            let bytes = s.n.checked_mul(8).ok_or("segment too long")?;
            let raw = body.get(at..at + bytes).ok_or("samples missing")?;
            at += bytes;
            // as the worker's td_segment: empty or broken segments are left out
            if s.n == 0 || !s.rate.is_finite() || s.rate <= 0.0 || !s.t0.is_finite() {
                continue;
            }
            rec.segments.push(Segment {
                start: rec.iq.len(),
                t0: s.t0,
                rate: s.rate,
            });
            let (iq, _) = raw.as_chunks::<8>();
            rec.iq.extend(iq.iter().map(|b| {
                let i = f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
                let q = f32::from_le_bytes([b[4], b[5], b[6], b[7]]);
                C32::new(i, q)
            }));
        }
        recs.push(rec);
    }
    Ok((req, recs))
}

/// One analysis, answered in the binary layout.
pub fn analyse(body: &[u8]) -> Result<Vec<u8>, String> {
    let start = Instant::now();
    let (req, recs) = decode(body)?;
    // as the worker's td_notch: only proper ranges
    let notches = req
        .notches
        .iter()
        .copied()
        .filter(|(lo, hi)| lo < hi)
        .collect();
    let p = web888_tdoa_wasm::params(req.fs, req.block, req.margin, req.band, notches, req.phat);
    let area = Area {
        lat0: req.area.lat0,
        lon0: req.area.lon0,
        lat1: req.area.lat1,
        lon1: req.area.lon1,
    };
    let mut map = Vec::new();
    let result = web888_tdoa_wasm::run(&recs, &p, area, req.nlat, req.nlon, &mut map);
    let ms = start.elapsed().as_secs_f64() * 1000.0;
    let json = format!("{{\"ms\":{ms:.1},\"result\":{result}}}");
    let mut out = Vec::with_capacity(pad4(4 + json.len()) + 4 * map.len());
    out.extend_from_slice(&(json.len() as u32).to_le_bytes());
    out.extend_from_slice(json.as_bytes());
    out.resize(pad4(out.len()), 0);
    for v in map {
        out.extend_from_slice(&v.to_le_bytes());
    }
    Ok(out)
}

#[tauri::command]
pub async fn tdoa_run(request: Request<'_>) -> Result<Response, String> {
    let InvokeBody::Raw(body) = request.body() else {
        return Err("expected a binary body".into());
    };
    let body = body.clone();
    let out = tauri::async_runtime::spawn_blocking(move || analyse(&body))
        .await
        .map_err(|e| e.to_string())??;
    Ok(Response::new(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A body as the page builds it.
    fn body(json: &str, samples: &[f32]) -> Vec<u8> {
        let mut b = Vec::new();
        b.extend_from_slice(&(json.len() as u32).to_le_bytes());
        b.extend_from_slice(json.as_bytes());
        b.resize(pad4(b.len()), 0);
        for v in samples {
            b.extend_from_slice(&v.to_le_bytes());
        }
        b
    }

    /// Noise and the same noise 3 samples later: the lag is found.
    #[test]
    fn delayed_noise() {
        let fs = 12_000.0;
        let n = 48_000usize; // 4 s: whole 1-s blocks after the lag margins
        let lag = 3usize;
        let mut x = 0x1234_5678u32;
        let mut noise = || {
            x ^= x << 13;
            x ^= x >> 17;
            x ^= x << 5;
            (x as f32 / u32::MAX as f32) - 0.5
        };
        let src: Vec<(f32, f32)> = (0..n + lag).map(|_| (noise(), noise())).collect();
        let mut samples = Vec::new();
        for &(i, q) in &src[lag..] {
            samples.extend([i, q]);
        }
        for &(i, q) in &src[..n] {
            samples.extend([i, q]);
        }
        let json = format!(
            r#"{{"fs":{fs},"block":1,"margin":0.0005,"band":[0,0],"notches":[[5,1]],"phat":false,
            "box":{{"lat0":59,"lon0":20,"lat1":62,"lon1":26}},"nlat":8,"nlon":8,
            "receivers":[{{"lat":60.17,"lon":24.94,"delay":0,"segs":[{{"t0":100,"rate":{fs},"n":{n}}}]}},
                         {{"lat":61.50,"lon":23.76,"delay":0,"segs":[{{"t0":100,"rate":{fs},"n":{n}}}]}}]}}"#
        );
        let out = analyse(&body(&json, &samples)).unwrap();
        let len = u32::from_le_bytes(out[..4].try_into().unwrap()) as usize;
        let reply: serde_json::Value = serde_json::from_slice(&out[4..4 + len]).unwrap();
        let pair = &reply["result"]["pairs"][0];
        assert!(pair["blocks"].as_u64().unwrap() > 0, "{reply}");
        let peak = pair["peak_lag"].as_f64().unwrap();
        assert!(
            (peak.abs() - lag as f64 / fs).abs() < 0.5 / fs,
            "peak at {peak}"
        );
        assert_eq!(out.len() - pad4(4 + len), 4 * 64);
    }

    #[test]
    fn broken_bodies() {
        assert!(analyse(&[]).is_err());
        assert!(analyse(&body("{", &[])).is_err());
        let json = r#"{"fs":1,"block":1,"margin":0,"band":[0,0],"notches":[],"phat":false,
            "box":{"lat0":0,"lon0":0,"lat1":1,"lon1":1},"nlat":2,"nlon":2,
            "receivers":[{"lat":0,"lon":0,"delay":0,"segs":[{"t0":0,"rate":1,"n":10}]}]}"#;
        assert_eq!(
            analyse(&body(json, &[0.0; 4])).unwrap_err(),
            "samples missing"
        );
    }
}
