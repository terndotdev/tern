//! Formatting for the thread panel's live resource readings.

/// `bytes` of memory in units of 1024, as the systems' own monitors write them.
pub fn memory(bytes: u64) -> String {
    const MB: u64 = 1024 * 1024;
    const GB: u64 = 1024 * MB;
    if bytes >= GB {
        format!("{:.1}GB", bytes as f64 / GB as f64)
    } else {
        format!("{}MB", bytes / MB)
    }
}

pub fn cpu(percent: f32) -> String {
    format!("{percent:.0}%")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_binary_memory_and_cpu_per_core() {
        assert_eq!(memory(0), "0MB");
        assert_eq!(memory(512 << 20), "512MB");
        assert_eq!(memory((1 << 30) - 1), "1023MB");
        assert_eq!(memory(1 << 30), "1.0GB");
        assert_eq!(memory((1 << 30) + (256 << 20)), "1.2GB");
        assert_eq!(memory(16 << 30), "16.0GB");
        assert_eq!(cpu(123.5), "124%");
        assert_eq!(cpu(0.0), "0%");
    }
}
