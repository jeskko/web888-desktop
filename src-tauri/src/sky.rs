// SPDX-License-Identifier: GPL-3.0-or-later
//! A path's sky-wave modes for the calibration table (web888-prop's
//! `sky_modes`: VOACAP, from hfcast), as a receiver's web888d answers
//! `/api/propagation/modes`; the sunspot number from web888-prop's
//! built-in table. Not on Windows: hfcast doesn't build there.

#[cfg(unix)]
use web888_prop::SkyMode;

/// The year and month (1-12) of UTC Unix time `t`.
#[cfg(unix)]
fn year_month(t: f64) -> (i32, u32) {
    // days to a civil date (Howard Hinnant's algorithm)
    let z = (t / 86_400.0).floor() as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    ((yoe + era * 400 + i64::from(m <= 2)) as i32, m as u32)
}

#[cfg(unix)]
#[tauri::command]
pub async fn sky_modes(
    from: (f64, f64),
    to: (f64, f64),
    mhz: f64,
    t: f64,
) -> Result<Vec<Vec<SkyMode>>, String> {
    let (year, month) = year_month(t);
    let ssn = web888_prop::builtin_ssn(year, month);
    tauri::async_runtime::spawn_blocking(move || {
        web888_prop::sky_modes(from, to, mhz, year as u32, month, ssn)
    })
    .await
    .map_err(|e| e.to_string())?
}

#[cfg(not(unix))]
#[tauri::command]
pub async fn sky_modes(
    from: (f64, f64),
    to: (f64, f64),
    mhz: f64,
    t: f64,
) -> Result<Vec<Vec<()>>, String> {
    let _ = (from, to, mhz, t);
    Err("not on Windows".into())
}

#[cfg(all(test, unix))]
mod tests {
    use super::year_month;

    #[test]
    fn months() {
        assert_eq!(year_month(0.0), (1970, 1));
        assert_eq!(year_month(1_798_243_200.0), (2026, 12)); // 2026-12-26
        assert_eq!(year_month(1_798_761_599.0), (2026, 12)); // 2027-01-01 minus 1 s
        assert_eq!(year_month(1_798_761_600.0), (2027, 1));
    }
}
