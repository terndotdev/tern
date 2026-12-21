//! Formatting for the thread panel's live resource readings.

pub fn memory(bytes: u64) -> String {
    const MB: u64 = 1_000_000;
    const GB: u64 = 1_000 * MB;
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
    fn formats_decimal_memory_and_cpu_per_core() {
        assert_eq!(memory(512_000_000), "512MB");
        assert_eq!(memory(999_999_999), "999MB");
        assert_eq!(memory(1_000_000_000), "1.0GB");
        assert_eq!(memory(1_235_000_000), "1.2GB");
        assert_eq!(cpu(123.5), "124%");
        assert_eq!(cpu(0.0), "0%");
    }
}
