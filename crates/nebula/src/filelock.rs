use std::fs::{File, OpenOptions};
use std::io;
use std::path::{Path, PathBuf};
use std::thread;
use std::time::{Duration, Instant};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LockMode {
    Shared,
    Exclusive,
}

impl LockMode {
    pub fn parse(s: &str) -> Option<LockMode> {
        match s.trim().to_ascii_lowercase().as_str() {
            "" | "独占" | "写" | "exclusive" | "ex" => Some(LockMode::Exclusive),
            "共享" | "读" | "shared" | "sh" => Some(LockMode::Shared),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            LockMode::Shared => "共享",
            LockMode::Exclusive => "独占",
        }
    }
}

/// 进程内持有的一把文件锁；Drop 时尽力解锁。
pub struct FileLock {
    file: File,
    path: PathBuf,
    mode: LockMode,
    released: bool,
}

impl FileLock {
    /// 以共享或独占方式锁定 path（不存在则创建），最多等待 timeout。
    pub fn acquire(path: &Path, mode: LockMode, timeout: Duration) -> io::Result<FileLock> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let file = opts.open(path)?;

        let deadline = Instant::now().checked_add(timeout);
        loop {
            if try_lock(&file, mode)? {
                break;
            }
            let Some(deadline) = deadline else {
                return Err(timeout_error(path, timeout));
            };
            let now = Instant::now();
            if now >= deadline {
                return Err(timeout_error(path, timeout));
            }
            thread::sleep((deadline - now).min(Duration::from_millis(20)));
        }

        let lock = FileLock {
            file,
            path: path.to_path_buf(),
            mode,
            released: false,
        };
        lock.write_owner();
        Ok(lock)
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn mode(&self) -> LockMode {
        self.mode
    }

    /// 解锁；重复调用无副作用。
    pub fn release(&mut self) -> io::Result<()> {
        if self.released {
            return Ok(());
        }
        unlock(&self.file)?;
        self.released = true;
        Ok(())
    }

    /// 锁文件为空时写入持有者信息，便于崩溃后诊断；不覆盖已有内容。
    fn write_owner(&self) {
        use std::io::Write;
        let Ok(meta) = self.file.metadata() else {
            return;
        };
        if meta.len() != 0 {
            return;
        }
        let host = std::env::var("COMPUTERNAME")
            .or_else(|_| std::env::var("HOSTNAME"))
            .unwrap_or_else(|_| "unknown".to_string());
        let host: String = host.chars().filter(|c| !c.is_control()).take(128).collect();
        let mut f = &self.file;
        let _ = writeln!(
            f,
            "pid={}\nhost={}\nmode={}\nsince={}",
            std::process::id(),
            host,
            self.mode.label(),
            chrono::Local::now().format("%Y-%m-%d %H:%M:%S")
        );
        let _ = f.sync_all();
    }
}

impl Drop for FileLock {
    fn drop(&mut self) {
        let _ = self.release();
    }
}

fn timeout_error(path: &Path, timeout: Duration) -> io::Error {
    io::Error::new(
        io::ErrorKind::WouldBlock,
        format!(
            "文件锁超时：{}（等待 {} 毫秒）",
            path.display(),
            timeout.as_millis()
        ),
    )
}

#[cfg(unix)]
fn try_lock(file: &File, mode: LockMode) -> io::Result<bool> {
    use std::os::unix::io::AsRawFd;
    let op = match mode {
        LockMode::Shared => libc::LOCK_SH,
        LockMode::Exclusive => libc::LOCK_EX,
    } | libc::LOCK_NB;
    let r = unsafe { libc::flock(file.as_raw_fd(), op) };
    if r == 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    match e.raw_os_error() {
        Some(n) if n == libc::EWOULDBLOCK || n == libc::EAGAIN => Ok(false),
        _ => Err(e),
    }
}

#[cfg(unix)]
fn unlock(file: &File) -> io::Result<()> {
    use std::os::unix::io::AsRawFd;
    let r = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_UN) };
    if r == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(windows)]
fn try_lock(file: &File, mode: LockMode) -> io::Result<bool> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::{ERROR_LOCK_VIOLATION, HANDLE};
    use windows_sys::Win32::Storage::FileSystem::{
        LockFileEx, LOCKFILE_EXCLUSIVE_LOCK, LOCKFILE_FAIL_IMMEDIATELY,
    };
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    let flags = LOCKFILE_FAIL_IMMEDIATELY
        | match mode {
            LockMode::Shared => 0,
            LockMode::Exclusive => LOCKFILE_EXCLUSIVE_LOCK,
        };
    let r = unsafe { LockFileEx(file.as_raw_handle() as HANDLE, flags, 0, 1, 0, &mut ov) };
    if r != 0 {
        return Ok(true);
    }
    let e = io::Error::last_os_error();
    if e.raw_os_error() == Some(ERROR_LOCK_VIOLATION as i32) {
        Ok(false)
    } else {
        Err(e)
    }
}

#[cfg(windows)]
fn unlock(file: &File) -> io::Result<()> {
    use std::os::windows::io::AsRawHandle;
    use windows_sys::Win32::Foundation::HANDLE;
    use windows_sys::Win32::Storage::FileSystem::UnlockFileEx;
    use windows_sys::Win32::System::IO::OVERLAPPED;

    let mut ov: OVERLAPPED = unsafe { std::mem::zeroed() };
    let r = unsafe { UnlockFileEx(file.as_raw_handle() as HANDLE, 0, 1, 0, &mut ov) };
    if r != 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn case_path(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("nebula-lock-test-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("test.lock")
    }

    #[test]
    fn exclusive_blocks_until_released() {
        let p = case_path("exclusive");
        let mut a = FileLock::acquire(&p, LockMode::Exclusive, Duration::ZERO).unwrap();
        let err = FileLock::acquire(&p, LockMode::Exclusive, Duration::ZERO)
            .err()
            .expect("锁已被占用");
        assert_eq!(err.kind(), io::ErrorKind::WouldBlock);
        a.release().unwrap();
        let b = FileLock::acquire(&p, LockMode::Exclusive, Duration::ZERO).unwrap();
        drop(b);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn shared_locks_coexist_but_block_exclusive() {
        let p = case_path("shared");
        let a = FileLock::acquire(&p, LockMode::Shared, Duration::ZERO).unwrap();
        let b = FileLock::acquire(&p, LockMode::Shared, Duration::ZERO).unwrap();
        assert_eq!(
            FileLock::acquire(&p, LockMode::Exclusive, Duration::ZERO)
                .err()
                .expect("锁已被占用")
                .kind(),
            io::ErrorKind::WouldBlock
        );
        drop(a);
        drop(b);
        let c = FileLock::acquire(&p, LockMode::Exclusive, Duration::ZERO).unwrap();
        drop(c);
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }

    #[test]
    fn owner_metadata_is_written_once() {
        let p = case_path("owner");
        let a = FileLock::acquire(&p, LockMode::Exclusive, Duration::ZERO).unwrap();
        // Windows 的字节范围锁会让其他句柄读不到被锁字节，先释放再检查。
        drop(a);
        let text = fs::read_to_string(&p).unwrap();
        assert!(text.contains("pid="));
        assert!(text.contains("host="));
        let _ = fs::remove_dir_all(p.parent().unwrap());
    }
}
