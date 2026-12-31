use super::Readings;

#[cfg(windows)]
mod windows;

#[cfg(any(target_os = "linux", target_os = "macos"))]
fn load_per_cpu() -> Option<f64> {
    let load = sysinfo::System::load_average().ok()?.one;
    let cpus = std::thread::available_parallelism().ok()?.get();
    Some(load / cpus as f64)
}

#[cfg(target_os = "linux")]
pub(in crate::own::resources) async fn read() -> Readings {
    let (memory, cpu) = tokio::join!(
        tokio::fs::read_to_string("/proc/pressure/memory"),
        tokio::fs::read_to_string("/proc/pressure/cpu"),
    );
    let memory = memory.unwrap_or_default();
    let cpu_some = psi(&cpu.unwrap_or_default(), "some");
    Readings {
        memory_some: psi(&memory, "some"),
        memory_full: psi(&memory, "full"),
        cpu_some,
        load_per_cpu: cpu_some.is_none().then(load_per_cpu).flatten(),
        ..Readings::default()
    }
}

#[cfg(target_os = "linux")]
fn psi(text: &str, kind: &str) -> Option<f64> {
    let line = text
        .lines()
        .find_map(|line| line.strip_prefix(kind)?.strip_prefix(' '))?;
    line.split_whitespace()
        .find_map(|field| field.strip_prefix("avg60="))?
        .parse()
        .ok()
}

#[cfg(target_os = "macos")]
pub(in crate::own::resources) async fn read() -> Readings {
    use std::time::Duration;
    let mut command = tokio::process::Command::new("/usr/sbin/sysctl");
    command
        .args(["-n", "kern.memorystatus_vm_pressure_level"])
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let memory_level = tokio::time::timeout(Duration::from_secs(1), command.output())
        .await
        .ok()
        .and_then(Result::ok)
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .and_then(|text| text.trim().parse::<i32>().ok())
        .map(|level| match level {
            4.. => super::Level::Severe,
            2.. => super::Level::Elevated,
            _ => super::Level::None,
        });
    Readings {
        memory_level,
        load_per_cpu: load_per_cpu(),
        ..Readings::default()
    }
}

#[cfg(windows)]
pub(in crate::own::resources) async fn read() -> Readings {
    let snapshot = tokio::task::spawn_blocking(windows::snapshot).await.ok();
    Readings {
        snapshot,
        ..Readings::default()
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
pub(in crate::own::resources) async fn read() -> Readings {
    Readings::default()
}
