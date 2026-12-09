//! Windows Job Object：把 agent 进程放进 Job，关闭 Job 时整棵进程树结束（ADR-0020）。
//!
//! 无法在 macOS 上运行，仅通过 `cargo check --target x86_64-pc-windows-msvc` 验证编译。

use std::os::windows::io::RawHandle;

use windows_sys::Win32::Foundation::{CloseHandle, HANDLE};
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject,
};
use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SET_QUOTA, PROCESS_TERMINATE};

/// 持有 Job Object 句柄；Drop 时关闭，触发 `KILL_ON_JOB_CLOSE`。
pub struct JobHandle(HANDLE);

impl JobHandle {
    /// 用 pid 打开进程并加入新建的 Job。
    pub fn assign(pid: u32) -> Option<Self> {
        // SAFETY: 仅调用 Win32 API，句柄在 Drop 中关闭。
        unsafe {
            let job = CreateJobObjectW(std::ptr::null(), std::ptr::null());
            if job.is_null() {
                return None;
            }
            let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
            info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
            let ok = SetInformationJobObject(
                job,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of_val(&info) as u32,
            );
            if ok == 0 {
                CloseHandle(job);
                return None;
            }
            let process = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, 0, pid);
            if process.is_null() {
                CloseHandle(job);
                return None;
            }
            let assigned = AssignProcessToJobObject(job, process as RawHandle as HANDLE);
            CloseHandle(process);
            if assigned == 0 {
                CloseHandle(job);
                return None;
            }
            Some(Self(job))
        }
    }

    /// 立即终止 Job 中的全部进程。
    pub fn terminate(&self) {
        // SAFETY: 句柄由 self 持有且有效。
        unsafe {
            TerminateJobObject(self.0, 1);
        }
    }
}

impl Drop for JobHandle {
    fn drop(&mut self) {
        // SAFETY: 句柄由 self 独占。
        unsafe {
            CloseHandle(self.0);
        }
    }
}

// SAFETY: Win32 句柄是进程级的不透明值，Job 操作（Terminate/CloseHandle）可跨线程调用；
// 句柄所有权由 self 独占，Drop 只关闭一次。
unsafe impl Send for JobHandle {}
unsafe impl Sync for JobHandle {}
