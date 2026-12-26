use super::Memory;

/// From Linux's `/proc`; other systems say nothing.
pub fn memory() -> Option<Memory> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let bytes = |name: &str| Some(text.lines().find_map(|l| l.strip_prefix(name))?.split_whitespace().next()?.parse::<u64>().ok()? * 1024);
    Some(Memory { total: bytes("MemTotal:")?, free: bytes("MemAvailable:")? })
}
