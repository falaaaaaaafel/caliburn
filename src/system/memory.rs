//! How much memory there is for tabs.

use std::path::{Path, PathBuf};
use std::time::Duration;

/// Sizes in bytes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Memory {
    pub total: u64,
    /// What programs can still get without anything being swapped out or killed.
    pub available: u64,
}

const MIB: u64 = 1 << 20;
/// Up to 2 GB of memory; a little less than that is what Linux sees of it.
const SMALL: u64 = 2300 * MIB;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Room {
    Plenty,
    /// The computer has little memory: only the tab in front stays awake.
    Small,
    /// The memory is almost used up, whatever there is of it.
    Short,
}

impl Room {
    /// How long a hidden tab stays awake, if the user asked for `chosen`.
    pub fn rest_after(self, chosen: Duration) -> Duration {
        match self {
            Room::Plenty => chosen,
            // Long enough to look something up in another tab and come back.
            Room::Small => chosen.min(Duration::from_secs(20)),
            Room::Short => Duration::ZERO,
        }
    }
}

impl Memory {
    /// What the computer has, or less if Caliburn itself may only use a part of it.
    pub fn now() -> Option<Self> {
        let computer = computer(&std::fs::read_to_string("/proc/meminfo").ok()?)?;
        let groups = std::fs::read_to_string("/proc/self/cgroup").unwrap_or_default();
        Some(own_share(&groups, Path::new("/sys/fs/cgroup")).filter(|share| share.total < computer.total).map_or(computer, |share| Self {
            total: share.total,
            available: share.available.min(computer.available),
        }))
    }

    pub fn room(self) -> Room {
        // A fifth, but never more than the biggest page needs. What is left has to last until the tabs
        // that were put to sleep have really given back theirs.
        if self.available < (self.total / 5).min(700 * MIB) {
            Room::Short
        } else if self.total < SMALL {
            Room::Small
        } else {
            Room::Plenty
        }
    }
}

/// What Caliburn and its pages have for themselves. Code and files that programs share are not in it.
pub fn used_by_caliburn() -> u64 {
    let statuses = std::fs::read_dir("/proc").into_iter().flatten().flatten().filter_map(|entry| {
        let id = entry.file_name().to_str()?.parse::<u32>().ok()?;
        let status = std::fs::read_to_string(entry.path().join("status")).ok()?;
        let number = |name: &str| status.lines().find_map(|line| line.strip_prefix(name)?.split_whitespace().next()?.parse::<u64>().ok());
        // The kernel's own threads have none of these.
        let own = number("RssAnon:")? + number("VmSwap:").unwrap_or(0);
        Some((id, number("PPid:")? as u32, own * 1024))
    });
    family(std::process::id(), &statuses.collect::<Vec<_>>())
}

/// The sum over a process and everything it started, from (process, parent, bytes).
fn family(root: u32, processes: &[(u32, u32, u64)]) -> u64 {
    let (mut members, mut sum, mut at) = (vec![root], 0, 0);
    while let Some(member) = members.get(at).copied() {
        sum += processes.iter().filter(|(id, ..)| *id == member).map(|(.., bytes)| bytes).sum::<u64>();
        members.extend(processes.iter().filter(|(id, parent, _)| *parent == member && *id != root).map(|(id, ..)| id));
        at += 1;
        if at > processes.len() {
            break;
        }
    }
    sum
}

fn computer(meminfo: &str) -> Option<Memory> {
    let field = |name: &str| {
        let line = meminfo.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?;
        Some(line.trim().strip_suffix("kB")?.trim().parse::<u64>().ok()? * 1024)
    };
    Some(Memory { total: field("MemTotal")?, available: field("MemAvailable")? })
}

/// The limit on the control group Caliburn runs in: systemd, containers and Caliburn's own memory test
/// set one. The tightest of the groups around it counts.
fn own_share(groups: &str, root: &Path) -> Option<Memory> {
    groups
        .lines()
        .filter_map(|line| {
            let mut parts = line.splitn(3, ':').skip(1);
            let (kinds, path) = (parts.next()?, parts.next()?.trim_start_matches('/'));
            match kinds {
                "" => Some((root.to_path_buf(), path, ["memory.max", "memory.current", "file", "shmem"])),
                _ if kinds.split(',').any(|kind| kind == "memory") => {
                    Some((root.join("memory"), path, ["memory.limit_in_bytes", "memory.usage_in_bytes", "total_cache", "total_shmem"]))
                }
                _ => None,
            }
        })
        .flat_map(|(root, path, names)| {
            let around: Vec<PathBuf> = root.join(path).ancestors().take_while(|dir| dir.starts_with(&root)).map(Path::to_path_buf).collect();
            around.into_iter().filter_map(move |dir| share(&dir, names))
        })
        .min_by_key(|share| share.total)
}

fn share(dir: &Path, [limit, used, files, shared]: [&str; 4]) -> Option<Memory> {
    let number = |name: &str| std::fs::read_to_string(dir.join(name)).ok()?.trim().parse::<u64>().ok();
    let (total, used) = (number(limit)?, number(used)?);
    let stat = std::fs::read_to_string(dir.join("memory.stat")).ok()?;
    let part = |name: &str| stat.lines().find_map(|line| line.strip_prefix(name)?.strip_prefix(' ')?.parse::<u64>().ok()).unwrap_or(0);
    // Files that were read count as used, but give way at once. Shared memory is among them and does not.
    let gives_way = part(files).saturating_sub(part(shared));
    Some(Memory { total, available: total.saturating_sub(used.saturating_sub(gives_way)) })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_computer_can_be_read() {
        let memory = Memory::now().unwrap();
        assert!(memory.total > 100 * MIB && memory.available <= memory.total, "{memory:?}");
    }

    #[test]
    fn caliburns_own_memory_is_that_of_its_family() {
        let processes = [(1, 0, 1), (10, 1, 100), (11, 10, 20), (12, 11, 3), (20, 1, 5000)];
        assert_eq!(family(10, &processes), 123);
        assert_eq!(family(99, &processes), 0);
        assert!(used_by_caliburn() > MIB / 4);
    }

    #[test]
    fn a_small_computer_and_a_full_one_are_told_apart() {
        let laptop = computer("MemTotal:        1950000 kB\nMemFree:  50000 kB\nMemAvailable:    1100000 kB\n").unwrap();
        assert_eq!(laptop, Memory { total: 1_950_000 * 1024, available: 1_100_000 * 1024 });
        assert_eq!(laptop.room(), Room::Small);
        assert_eq!(Memory { available: 150 * MIB, ..laptop }.room(), Room::Short);
        let desktop = Memory { total: 16_000 * MIB, available: 9_000 * MIB };
        assert_eq!(desktop.room(), Room::Plenty);
        assert_eq!(Memory { available: 600 * MIB, ..desktop }.room(), Room::Short);
        assert_eq!(computer("nonsense"), None);
    }

    #[test]
    fn the_users_choice_is_the_longest_wait() {
        let (half_an_hour, moment) = (Duration::from_secs(1800), Duration::from_secs(1));
        assert_eq!(Room::Plenty.rest_after(half_an_hour), half_an_hour);
        assert!(Room::Short.rest_after(half_an_hour) < Room::Small.rest_after(half_an_hour));
        assert_eq!(Room::Small.rest_after(moment), moment);
    }

    #[test]
    fn the_tightest_limit_around_caliburn_counts() {
        let root = std::env::temp_dir().join(format!("caliburn-memory-{}", std::process::id()));
        let write = |dir: &str, files: &[(&str, &str)]| {
            std::fs::create_dir_all(root.join(dir)).unwrap();
            files.iter().for_each(|(name, text)| std::fs::write(root.join(dir).join(name), text).unwrap());
        };
        write("user/app", &[("memory.max", "max\n"), ("memory.current", "900\n"), ("memory.stat", "anon 1\nfile 0\n")]);
        assert_eq!(own_share("0::/user/app\n", &root), None, "no limit");
        write("user", &[("memory.max", "1000\n"), ("memory.current", "700\n"), ("memory.stat", "anon 1\nfile 400\nfile_mapped 9\nshmem 100\n")]);
        assert_eq!(own_share("0::/user/app\n", &root), Some(Memory { total: 1000, available: 600 }));
        write("memory/box", &[("memory.limit_in_bytes", "500\n"), ("memory.usage_in_bytes", "450\n"), ("memory.stat", "total_cache 50\ntotal_shmem 0\n")]);
        assert_eq!(own_share("5:cpu:/box\n4:memory:/box\n0::/user\n", &root), Some(Memory { total: 500, available: 100 }));
        std::fs::remove_dir_all(root).unwrap();
    }
}
