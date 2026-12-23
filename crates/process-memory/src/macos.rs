//! The physical footprint, which Activity Monitor's Memory column and `top`
//! show: the dirty and compressed pages and the GPU memory a process holds,
//! without the clean pages of the files it maps.
// Only `proc_pid_rusage` gives it, and calling C is unsafe. The block below says
// what keeps it sound.
#![allow(unsafe_code)]

use nix::libc;

pub fn footprint(pid: u32) -> Option<u64> {
    let pid = libc::pid_t::try_from(pid).ok()?;
    let mut usage = std::mem::MaybeUninit::<libc::rusage_info_v2>::uninit();
    // SAFETY: the kernel writes a whole `rusage_info_v2` for this flavor, which
    // `usage` has room for, and it is read only once the call says it did.
    unsafe {
        let status = libc::proc_pid_rusage(pid, libc::RUSAGE_INFO_V2, usage.as_mut_ptr().cast());
        (status == 0).then(|| usage.assume_init().ri_phys_footprint)
    }
}
