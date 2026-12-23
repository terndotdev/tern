//! The resident pages that no file backs: anonymous and shared memory. GNOME
//! System Monitor's Memory column leaves the files out the same way.
//!
//! `smaps_rollup` could share memory out among the processes that use it, but
//! the kernel walks all of a process's pages for it, too much work for every
//! process of every agent each two seconds.

pub fn footprint(pid: u32) -> Option<u64> {
    without_files(&std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?)
}

/// Reads it from `/proc/<pid>/status`, or `None` from a kernel that does not
/// tell the pages apart.
fn without_files(status: &str) -> Option<u64> {
    let field = |name| {
        let kilobytes = status
            .lines()
            .find_map(|line| line.strip_prefix(name)?.strip_prefix(':'))?
            .trim()
            .strip_suffix("kB")?;
        kilobytes.trim().parse::<u64>().ok()
    };
    Some((field("RssAnon")? + field("RssShmem")?) * 1024)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_of_mapped_files_do_not_count() {
        let status = "Name:\ttern-server\nVmRSS:\t  812000 kB\nRssAnon:\t   51200 kB\n\
                      RssFile:\t  758752 kB\nRssShmem:\t    2048 kB\nThreads:\t12\n";
        assert_eq!(without_files(status), Some((51_200 + 2_048) * 1024));
    }

    #[test]
    fn a_kernel_that_does_not_tell_pages_apart_has_no_answer() {
        assert_eq!(without_files("Name:\tsh\nVmRSS:\t    1024 kB\n"), None);
        assert_eq!(without_files("RssAnon:\t many kB\nRssShmem:\t0 kB\n"), None);
    }
}
