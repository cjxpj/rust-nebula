use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};

use rand::rngs::OsRng;
use rand::RngCore;

/// 原子写入：同目录临时文件 → 写入 → fsync → 替换目标。
///
/// 临时文件与目标在同一目录，因此 rename 不会跨文件系统；失败时删除临时文件。
/// 目标已存在时保留其权限位（Unix 的 mode / Windows 的只读标志）。
pub fn write_atomic(path: &Path, data: &[u8]) -> io::Result<()> {
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    fs::create_dir_all(parent)?;

    let file_name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "原子写：路径没有文件名"))?;
    let old_permissions = fs::metadata(path).ok().map(|m| m.permissions());

    let (tmp_path, mut tmp) = create_temp_file(parent, file_name)?;
    let result = (|| {
        tmp.write_all(data)?;
        if let Some(perms) = old_permissions {
            // 权限设置失败不应让已经写好的数据丢失；真正需要严格权限时由调用方检查。
            let _ = tmp.set_permissions(perms);
        }
        tmp.sync_all()?;
        drop(tmp);
        fs::rename(&tmp_path, path)?;
        sync_parent(parent);
        Ok(())
    })();

    if result.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    result
}

/// 在目标目录内创建一个唯一临时文件（0600，Unix）。
fn create_temp_file(parent: &Path, file_name: &std::ffi::OsStr) -> io::Result<(PathBuf, File)> {
    for _ in 0..16 {
        let mut name = OsString::from(".");
        name.push(file_name);
        name.push(format!(
            ".nebula-tmp-{}-{:016x}",
            std::process::id(),
            OsRng.next_u64()
        ));
        let candidate = parent.join(name);
        let mut opts = OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        match opts.open(&candidate) {
            Ok(f) => return Ok((candidate, f)),
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "原子写：无法创建唯一临时文件",
    ))
}

/// 目录 fsync，保证 rename 落盘；部分文件系统不支持目录 fsync，忽略其错误。
#[cfg(unix)]
fn sync_parent(parent: &Path) {
    if let Ok(dir) = File::open(parent) {
        let _ = dir.sync_all();
    }
}

#[cfg(not(unix))]
fn sync_parent(_parent: &Path) {}

#[cfg(test)]
mod tests {
    use super::*;

    fn case_dir(tag: &str) -> PathBuf {
        let p =
            std::env::temp_dir().join(format!("nebula-atomic-test-{}-{}", std::process::id(), tag));
        let _ = fs::remove_dir_all(&p);
        fs::create_dir_all(&p).unwrap();
        p
    }

    #[test]
    fn replaces_content_and_keeps_mode() {
        let dir = case_dir("mode");
        let path = dir.join("data.txt");
        fs::write(&path, b"old").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            fs::set_permissions(&path, fs::Permissions::from_mode(0o640)).unwrap();
        }
        write_atomic(&path, b"new content").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"new content");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o640);
        }
        let leftovers: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().contains(".nebula-tmp-"))
            .collect();
        assert!(leftovers.is_empty(), "临时文件未清理");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn creates_missing_parent_and_file() {
        let dir = case_dir("parent");
        let path = dir.join("a").join("b.txt");
        write_atomic(&path, b"x").unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"x");
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn directory_target_is_rejected_without_leftovers() {
        let dir = case_dir("dir");
        let target = dir.join("target");
        fs::create_dir(&target).unwrap();
        assert!(write_atomic(&target, b"x").is_err());
        let leftovers: Vec<String> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|name| name.contains(".nebula-tmp-"))
            .collect();
        crate::api::test_support::assert_no_leftovers(
            leftovers.is_empty(),
            &format!("原子写失败后应清理临时文件，实际残留：{leftovers:?}"),
        );
        let _ = fs::remove_dir_all(&dir);
    }
}
