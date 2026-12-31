//! Where sound waits: a WAV file the person asked for, and what the
//! recogniser has not come to yet.

use crate::{CHANNELS, RATE};
use std::collections::VecDeque;
use std::fs::File;
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

fn pcm(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32767.0).round() as i16
}

/// A WAV file that can be played at any time while it still grows.
pub struct Wav {
    file: BufWriter<File>,
    path: PathBuf,
    bytes: u64,
    told: u64,
}

/// A WAV file cannot hold more: about six hours.
const FULL: u64 = u32::MAX as u64 - 4096;

fn header(bytes: u64) -> Vec<u8> {
    let (bytes, frame) = (bytes as u32, CHANNELS as u32 * 2);
    let mut out = b"RIFF".to_vec();
    out.extend((36 + bytes).to_le_bytes());
    out.extend(b"WAVEfmt \x10\0\0\0\x01\0");
    out.extend((CHANNELS as u16).to_le_bytes());
    out.extend(RATE.to_le_bytes());
    out.extend((RATE * frame).to_le_bytes());
    out.extend((frame as u16).to_le_bytes());
    out.extend(b"\x10\0data");
    out.extend(bytes.to_le_bytes());
    out
}

impl Wav {
    pub fn create(path: &Path) -> std::io::Result<Wav> {
        if let Some(folder) = path.parent().filter(|p| !p.as_os_str().is_empty()) {
            std::fs::create_dir_all(folder)?;
        }
        let mut file = BufWriter::new(File::create(path)?);
        file.write_all(&header(0))?;
        file.flush()?;
        Ok(Wav { file, path: path.to_path_buf(), bytes: 0, told: 0 })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn add(&mut self, sound: &[f32]) -> std::io::Result<()> {
        if self.bytes + sound.len() as u64 * 2 > FULL {
            return Err(std::io::Error::other("a WAV file holds no more than about six hours"));
        }
        for sample in sound {
            self.file.write_all(&pcm(*sample).to_le_bytes())?;
        }
        self.bytes += sound.len() as u64 * 2;
        // The length at its beginning is brought up to date each second.
        if self.bytes - self.told >= RATE as u64 * 4 {
            self.tell()?;
        }
        Ok(())
    }

    fn tell(&mut self) -> std::io::Result<()> {
        self.told = self.bytes;
        self.file.seek(SeekFrom::Start(0))?;
        self.file.write_all(&header(self.bytes))?;
        self.file.seek(SeekFrom::End(0))?;
        self.file.flush()
    }
}

impl Drop for Wav {
    fn drop(&mut self) {
        let _ = self.tell();
    }
}

/// Samples in memory before the rest goes to a file: ten minutes at 16 kHz.
const NEAR: usize = 16_000 * 600;

/// One channel of sound in the order it came. However far the reader is
/// behind, only so much of it is in memory.
pub struct Backlog {
    /// The oldest.
    near: VecDeque<i16>,
    /// What came after it.
    far: Option<Far>,
    folder: PathBuf,
    most: usize,
}

struct Far {
    file: File,
    path: PathBuf,
    read: u64,
    written: u64,
}

impl Drop for Far {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl Far {
    fn create(folder: &Path) -> std::io::Result<Far> {
        static COUNT: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        std::fs::create_dir_all(folder)?;
        let n = COUNT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let path = folder.join(format!("heard-{}-{n}.pcm", std::process::id()));
        let mut how = File::options();
        how.read(true).write(true).create_new(true);
        #[cfg(unix)]
        std::os::unix::fs::OpenOptionsExt::mode(&mut how, 0o600);
        // Gone as soon as nobody has it open, also when Meccha is killed.
        #[cfg(windows)]
        std::os::windows::fs::OpenOptionsExt::custom_flags(&mut how, 0x0400_0000);
        let file = how.open(&path)?;
        #[cfg(unix)]
        let _ = std::fs::remove_file(&path);
        Ok(Far { file, path, read: 0, written: 0 })
    }
}

impl Backlog {
    pub fn new(folder: &Path) -> Backlog {
        Backlog { near: VecDeque::new(), far: None, folder: folder.to_path_buf(), most: NEAR }
    }

    pub fn len(&self) -> usize {
        self.near.len() + self.far.as_ref().map_or(0, |f| ((f.written - f.read) / 2) as usize)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    pub fn push(&mut self, sound: &[f32]) {
        if self.far.is_none() && self.near.len() + sound.len() > self.most {
            // Without a file it all stays in memory.
            self.far = Far::create(&self.folder).ok();
        }
        if let Some(far) = &mut self.far {
            let bytes: Vec<u8> = sound.iter().flat_map(|s| pcm(*s).to_le_bytes()).collect();
            let wrote = far.file.seek(SeekFrom::Start(far.written)).and_then(|_| far.file.write_all(&bytes));
            if wrote.is_ok() {
                far.written += bytes.len() as u64;
                return;
            }
            // The disk is full: take back what is there, so the order holds.
            self.fetch(usize::MAX);
            self.far = None;
            self.most = usize::MAX;
        }
        self.near.extend(sound.iter().map(|s| pcm(*s)));
    }

    /// Up to `samples` from the file into memory.
    fn fetch(&mut self, samples: usize) {
        let Some(far) = &mut self.far else { return };
        let mut bytes = vec![0; (far.written - far.read).min((samples as u64).saturating_mul(2)) as usize];
        if far.file.seek(SeekFrom::Start(far.read)).and_then(|_| far.file.read_exact(&mut bytes)).is_err() {
            bytes.fill(0);
        }
        far.read += bytes.len() as u64;
        self.near.extend(bytes.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])));
        if far.read == far.written {
            self.far = None;
        }
    }

    /// The oldest samples, `most` or fewer, a multiple of `whole`.
    pub fn take(&mut self, most: usize, whole: usize) -> Vec<f32> {
        if self.near.len() < most {
            self.fetch(most.max(self.most.min(NEAR) / 10));
        }
        let n = self.near.len().min(most) / whole * whole;
        self.near.drain(..n).map(|s| s as f32 / 32768.0).collect()
    }

    pub fn clear(&mut self) {
        self.near = VecDeque::new();
        self.far = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_waits_comes_out_as_it_went_in_and_leaves_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let mut waits = Backlog { most: 10_000, ..Backlog::new(dir.path()) };
        let (mut wrote, mut read, mut most) = (0u32, 0u32, 0);
        let sample = |n: u32| (n % 30_000) as f32 / 32767.0;
        for round in 0..200 {
            let part: Vec<f32> = (0..1_000).map(|i| sample(wrote + i)).collect();
            waits.push(&part);
            wrote += 1_000;
            // First too slow, then faster.
            let got = waits.take(if round < 100 { 300 } else { 1_900 }, 100);
            for (i, s) in got.iter().enumerate() {
                assert!((s - sample(read + i as u32)).abs() < 1e-4, "sample {} is {s}", read + i as u32);
            }
            read += got.len() as u32;
            most = most.max(waits.near.len());
        }
        while !waits.is_empty() {
            read += waits.take(5_000, 1).len() as u32;
        }
        assert_eq!(read, wrote);
        assert!(most <= 11_000, "{most} samples were in memory");
        drop(waits);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    #[test]
    fn a_kept_sound_is_a_whole_wav_file_while_it_grows_and_after() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("new/kept.wav");
        let mut wav = Wav::create(&path).unwrap();
        for _ in 0..150 {
            wav.add(&[0.5, -0.5].repeat(480)).unwrap();
        }
        let length = |bytes: &[u8]| u32::from_le_bytes(bytes[40..44].try_into().unwrap()) as usize;
        let growing = std::fs::read(&path).unwrap();
        assert!(length(&growing) >= RATE as usize * 4 && growing.len() >= 44 + length(&growing));
        assert_eq!(wav.path(), path);
        drop(wav);
        let done = std::fs::read(&path).unwrap();
        assert_eq!((done.len(), length(&done)), (44 + 150 * 480 * 4, 150 * 480 * 4));
        let heard = meccha_watch::watch(&path, &Default::default()).unwrap();
        assert!(heard.text.contains("1.50 s") && heard.text.contains("48000 Hz, stereo"), "{}", heard.text);
    }
}
