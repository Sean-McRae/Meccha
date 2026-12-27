use super::Memory;

/// From Linux's `/proc`; other systems say nothing.
pub fn memory() -> Option<Memory> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    let bytes = |name: &str| Some(text.lines().find_map(|l| l.strip_prefix(name))?.split_whitespace().next()?.parse::<u64>().ok()? * 1024);
    Some(Memory { total: bytes("MemTotal:")?, free: bytes("MemAvailable:")? })
}

pub fn own_memory() -> Option<Memory> {
    let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
    Some(allowed(std::path::Path::new("/sys/fs/cgroup"), &groups, memory()?))
}

/// What the control groups this process is in (as `/proc/self/cgroup` names
/// them, version 2) leave of `all`. Files read before are no loss: the system
/// takes their room back.
fn allowed(root: &std::path::Path, groups: &str, all: Memory) -> Memory {
    let Some(own) = groups.lines().find_map(|line| line.strip_prefix("0::/")) else { return all };
    root.join(own).ancestors().take_while(|group| group.starts_with(root)).fold(all, |least, group| {
        let read = |name: &str| std::fs::read_to_string(group.join(name)).ok();
        let Some(most) = read("memory.max").and_then(|m| m.trim().parse::<u64>().ok()) else { return least };
        let used = read("memory.current").and_then(|u| u.trim().parse::<u64>().ok()).unwrap_or(0);
        let files = read("memory.stat").and_then(|s| s.lines().find_map(|l| l.strip_prefix("inactive_file "))?.trim().parse::<u64>().ok()).unwrap_or(0);
        Memory { total: least.total.min(most), free: least.free.min(most.saturating_sub(used.saturating_sub(files))) }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_part_of_the_memory_is_all_there_is() {
        let root = tempfile::tempdir().unwrap();
        let group = root.path().join("outer/inner");
        std::fs::create_dir_all(&group).unwrap();
        let left = |groups: &str| {
            let left = allowed(root.path(), groups, Memory { total: 1000, free: 700 });
            (left.total, left.free)
        };
        assert_eq!(left("0::/outer/inner\n"), (1000, 700), "no limit is told");
        std::fs::write(group.join("memory.max"), "max\n").unwrap();
        std::fs::write(root.path().join("outer/memory.max"), "500\n").unwrap();
        std::fs::write(root.path().join("outer/memory.current"), "300\n").unwrap();
        std::fs::write(root.path().join("outer/memory.stat"), "anon 200\ninactive_file 100\nactive_file 0\n").unwrap();
        assert_eq!(left("0::/outer/inner\n"), (500, 300), "the group around it counts, files read before do not");
        assert_eq!(left("12:memory:/x\n0::/elsewhere\n"), (1000, 700));
        assert_eq!(left(""), (1000, 700));
    }
}
