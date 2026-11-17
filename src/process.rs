use anyhow::{bail, Context, Result};
use std::os::windows::io::AsRawHandle;
use std::os::windows::process::CommandExt;
use windows::Win32::{
    Foundation::*,
    System::{JobObjects::*, Threading::*},
};

/// Every transient host and its descendants leave with the owning job.
pub struct ProcessJob(HANDLE);
impl ProcessJob {
    pub fn attach(child: &std::process::Child) -> Result<Self> {
        unsafe {
            let job = Self(CreateJobObjectW(None, None)?);
            let limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                    LimitFlags: JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
                    ..Default::default()
                },
                ..Default::default()
            };
            SetInformationJobObject(
                job.0,
                JobObjectExtendedLimitInformation,
                &limits as *const _ as *const _,
                std::mem::size_of_val(&limits) as u32,
            )?;
            AssignProcessToJobObject(job.0, HANDLE(child.as_raw_handle()))?;
            Ok(job)
        }
    }
    pub fn terminate(&self) {
        unsafe {
            let _ = TerminateJobObject(self.0, 1);
        }
    }
}
impl Drop for ProcessJob {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseHandle(self.0);
        }
    }
}

pub struct UpdateLock(HANDLE);
impl UpdateLock {
    pub fn acquire(root: &Path) -> Result<Self> {
        unsafe {
            // Stable across the Calendar -> Sifmo rename: an old helper must
            // still be excluded from a simultaneous write to this data root.
            let name = crate::platform::wide(&format!(
                "Local\\LightCalendarRefresh-{}",
                crate::model::hash(root.to_string_lossy().to_lowercase())
            ));
            let handle = CreateMutexW(None, false, windows::core::PCWSTR(name.as_ptr()))?;
            let status = WaitForSingleObject(handle, 0);
            if status != WAIT_OBJECT_0 && status != WAIT_ABANDONED {
                let _ = CloseHandle(handle);
                bail!("正在更新，请稍后再试");
            }
            Ok(Self(handle))
        }
    }
}
impl Drop for UpdateLock {
    fn drop(&mut self) {
        unsafe {
            let _ = ReleaseMutex(self.0);
            let _ = CloseHandle(self.0);
        }
    }
}
use std::{
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

pub fn bounded(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: &[(&str, String)],
    input: Option<String>,
    timeout: Duration,
    limit: usize,
) -> Result<Vec<u8>> {
    let output = capture(exe, args, cwd, env, input, timeout, limit)?;
    if !output.success {
        bail!("连接器退出码 {}，请完成本地初始化或重新登录", output.code);
    }
    Ok(output.stdout)
}

pub struct Captured {
    pub success: bool,
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
/// Callers may classify setup diagnostics, but must never log raw helper output.
pub fn capture(
    exe: &Path,
    args: &[String],
    cwd: &Path,
    env: &[(&str, String)],
    input: Option<String>,
    timeout: Duration,
    limit: usize,
) -> Result<Captured> {
    let mut command = Command::new(exe);
    command
        .args(args)
        .current_dir(cwd)
        .creation_flags(0x08000000)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (k, v) in env {
        command.env(k, v);
    }
    let mut child = command
        .spawn()
        .context("启动连接器失败，请检查可执行文件路径")?;
    let job = match ProcessJob::attach(&child) {
        Ok(job) => job,
        Err(e) => {
            let _ = child.kill();
            let _ = child.wait();
            return Err(e);
        }
    };
    let mut stdin = child.stdin.take().unwrap();
    let writer = std::thread::spawn(move || {
        if let Some(s) = input {
            let _ = stdin.write_all(s.as_bytes());
        }
    });
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let reader = std::thread::spawn(move || {
        let mut data = Vec::new();
        let _ = stdout.take(limit as u64 + 1).read_to_end(&mut data);
        data
    });
    // Keep bounded diagnostics in memory; continue draining excess bytes.
    let errors = std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut data = Vec::new();
        let _ = (&mut stderr).take(65536).read_to_end(&mut data);
        let _ = std::io::copy(&mut stderr, &mut std::io::sink());
        data
    });
    let start = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if start.elapsed() > timeout {
            job.terminate();
            let _ = child.wait();
            let _ = writer.join();
            let _ = errors.join();
            let _ = reader.join();
            bail!("连接器超时");
        }
        std::thread::sleep(Duration::from_millis(30));
    };
    // A detached daemon must not keep a pipe reader (or a browser) alive after its host exits.
    job.terminate();
    let _ = writer.join();
    let errors = errors.join().unwrap_or_default();
    let bytes = reader.join().unwrap_or_default();
    if bytes.len() > limit {
        bail!("连接器输出超过上限");
    }
    Ok(Captured {
        success: status.success(),
        code: status.code().unwrap_or(-1),
        stdout: bytes,
        stderr: errors,
    })
}
