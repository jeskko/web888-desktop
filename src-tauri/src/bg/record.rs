// SPDX-License-Identifier: GPL-3.0-or-later
//! A session's audio to a WAV file, as it comes: a long one needn't fit in
//! memory, and one that is cut off (the power, a crash) still plays.

use std::fs::File;
use std::io::{BufWriter, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

pub struct Recording {
    file: BufWriter<File>,
    pub path: PathBuf,
    rate: u32,
    channels: u16,
    /// Bytes of samples written, asked for, and those the header tells.
    done: u64,
    want: u64,
    told: u64,
}

/// The header for so many bytes of samples.
fn header(rate: u32, channels: u16, data: u32) -> [u8; 44] {
    let frame = 2 * channels;
    let mut h = [0; 44];
    h[..4].copy_from_slice(b"RIFF");
    h[4..8].copy_from_slice(&(36 + data).to_le_bytes());
    h[8..16].copy_from_slice(b"WAVEfmt ");
    h[16..20].copy_from_slice(&16u32.to_le_bytes());
    h[20..22].copy_from_slice(&1u16.to_le_bytes()); // PCM
    h[22..24].copy_from_slice(&channels.to_le_bytes());
    h[24..28].copy_from_slice(&rate.to_le_bytes());
    h[28..32].copy_from_slice(&(rate * frame as u32).to_le_bytes());
    h[32..34].copy_from_slice(&frame.to_le_bytes());
    h[34..36].copy_from_slice(&16u16.to_le_bytes());
    h[36..40].copy_from_slice(b"data");
    h[40..].copy_from_slice(&data.to_le_bytes());
    h
}

impl Recording {
    /// A new file in the folder, never over another.
    pub fn new(
        dir: &Path,
        name: &str,
        rate: u32,
        stereo: bool,
        seconds: f64,
    ) -> std::io::Result<Self> {
        let (file, path) = crate::files::create(dir, name)?;
        let channels = 1 + stereo as u16;
        let mut file = BufWriter::new(file);
        file.write_all(&header(rate, channels, 0))?;
        let frame = 2 * channels as u64;
        Ok(Self {
            file,
            path,
            rate,
            channels,
            done: 0,
            want: (seconds * rate as f64) as u64 * frame,
            told: 0,
        })
    }

    pub fn seconds(&self) -> f64 {
        self.done as f64 / self.per_second() as f64
    }

    fn per_second(&self) -> u64 {
        2 * self.channels as u64 * self.rate as u64
    }

    /// Whether audio like this goes on in this file.
    pub fn fits(&self, rate: u32, stereo: bool) -> bool {
        rate == self.rate && self.channels == 1 + stereo as u16
    }

    /// The next samples; true when it has what was asked for.
    pub fn write(&mut self, pcm: &[i16]) -> std::io::Result<bool> {
        let left = ((self.want - self.done) / 2) as usize;
        let pcm = &pcm[..pcm.len().min(left)];
        let b: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
        self.file.write_all(&b)?;
        self.done += b.len() as u64;
        if self.done - self.told >= 10 * self.per_second() {
            self.tell()?;
        }
        Ok(self.done >= self.want)
    }

    /// The header as the file is now.
    fn tell(&mut self) -> std::io::Result<()> {
        self.told = self.done;
        self.file.seek(SeekFrom::Start(0))?;
        self.file
            .write_all(&header(self.rate, self.channels, self.done as u32))?;
        self.file.seek(SeekFrom::End(0))?;
        self.file.flush()
    }

    /// Whole on the disk. (One without any sound goes.)
    pub fn finish(mut self) -> std::io::Result<Option<PathBuf>> {
        if self.done == 0 {
            std::fs::remove_file(&self.path)?;
            return Ok(None);
        }
        self.tell()?;
        self.file.get_ref().sync_all()?;
        Ok(Some(self.path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_wav_file() {
        let d = std::env::temp_dir().join(format!("web888-desktop-wav-{}", std::process::id()));
        let mut r = Recording::new(&d, "a.wav", 12_000, false, 0.001).unwrap();
        assert!(r.fits(12_000, false) && !r.fits(12_000, true) && !r.fits(24_000, false));
        assert!(!r.write(&[1; 8]).unwrap());
        assert!(r.write(&[2; 8]).unwrap(), "12 samples are enough");
        let p = r.finish().unwrap().unwrap();
        let b = std::fs::read(&p).unwrap();
        assert_eq!(b.len(), 44 + 24);
        assert_eq!(b[..44], header(12_000, 1, 24));
        assert_eq!((b[4], b[40], b[44], b[66]), (60, 24, 1, 2));
        // nothing came: no file
        let r = Recording::new(&d, "b.wav", 12_000, true, 1.0).unwrap();
        let p = r.path.clone();
        assert_eq!(r.finish().unwrap(), None);
        assert!(!p.exists());
        std::fs::remove_dir_all(&d).unwrap();
    }
}
