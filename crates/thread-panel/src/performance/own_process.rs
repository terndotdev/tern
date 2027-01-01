//! How much tern itself uses, as its computer says. A browser tells no page that.

use sysinfo::{Pid, ProcessRefreshKind, ProcessesToUpdate, System};
use tern_protocol::thread_resources::Usage;

/// Reads how much this process uses. Its CPU use is over the time since the
/// read before, so the first read has none.
#[derive(Default)]
pub struct OwnProcess(Option<System>);

impl OwnProcess {
    pub fn read(&mut self) -> Option<Usage> {
        let baseline = self.0.is_some();
        if self.0.is_none() {
            self.0 = System::new().ok();
        }
        let system = self.0.as_mut()?;
        let pid = Pid::from_u32(std::process::id());
        system.refresh_processes_specifics(
            ProcessesToUpdate::Some(&[pid]),
            true,
            ProcessRefreshKind::nothing()
                .with_cpu()
                .with_memory()
                .without_tasks(),
        );
        let process = system.process(pid)?;
        let cpu = process.cpu_usage();
        Some(Usage {
            resident_bytes: tern_process_memory::used(pid.as_u32(), process.memory()),
            cpu_percent: (baseline && cpu.is_finite()).then_some(cpu),
        })
    }
}
