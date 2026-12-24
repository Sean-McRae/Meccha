//! Robustness tests: what days of unattended running throw at Meccha
//! (cut-off and malformed streams, sloppy model output, torn and damaged
//! files, crashes mid-write, clock jumps, hostile command output,
//! interrupts at every stage), driven by a small deterministic PRNG so every
//! failure reproduces from its seed.

mod commands;
mod files;
mod interrupt;
pub(crate) mod process;
mod provider;
mod textcalls;
mod time;

/// CPU time used by the calling thread since `start`. Tests that bound a
/// computation (no quadratic rescan, no reading of a huge file) measure this:
/// unlike elapsed time it does not grow when the machine is busy.
pub struct CpuTimer(std::time::Duration);

impl CpuTimer {
    pub fn start() -> Self {
        Self(Self::now())
    }

    pub fn spent(&self) -> std::time::Duration {
        Self::now() - self.0
    }

    fn now() -> std::time::Duration {
        let mut t = libc::timespec { tv_sec: 0, tv_nsec: 0 };
        // SAFETY: fills the timespec we own; the clock exists on every Unix.
        let ok = unsafe { libc::clock_gettime(libc::CLOCK_THREAD_CPUTIME_ID, &mut t) };
        assert_eq!(ok, 0);
        std::time::Duration::new(t.tv_sec as u64, t.tv_nsec as u32)
    }
}

/// SplitMix64: tiny, fast, deterministic. Good enough to explore inputs.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Self {
        Self(seed ^ 0x9E37_79B9_7F4A_7C15)
    }

    pub fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    /// Uniform in `0..n` (`n > 0`).
    pub fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }

    pub fn chance(&mut self, percent: u64) -> bool {
        self.next() % 100 < percent
    }

    pub fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }

    /// Split `bytes` into random pieces (some empty, some one byte).
    pub fn chunks(&mut self, bytes: &[u8]) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        let mut at = 0;
        while at < bytes.len() {
            let len = match self.below(4) {
                0 => 1,
                1 => 0,
                2 => self.below(8),
                _ => self.below(200),
            };
            let end = (at + len).min(bytes.len());
            out.push(bytes[at..end].to_vec());
            at = end;
        }
        out
    }
}
