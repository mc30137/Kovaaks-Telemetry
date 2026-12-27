//! 零第三方依赖的跨平台临时文件/目录原语（避免引入新版 `tempfile` 触发 `windows-link` / `dlltool.exe` 链接失败）。

use std::fs::{self, File, OpenOptions};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);

fn next_unique_suffix() -> String {
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{}_{}_{}", std::process::id(), nanos, seq)
}

/// 在系统临时目录创建私有匿名临时文件，句柄关闭或进程异常退出时由操作系统自动清理。
pub fn anonymous_temp_file() -> io::Result<File> {
    let dir = std::env::temp_dir();
    for _ in 0..64 {
        let path = dir.join(format!("kw_spool_{}.tmp", next_unique_suffix()));
        let mut opts = OpenOptions::new();
        opts.read(true).write(true).create_new(true);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            // FILE_FLAG_DELETE_ON_CLOSE (0x0400_0000) | FILE_ATTRIBUTE_TEMPORARY (0x0000_0100)
            opts.share_mode(0).custom_flags(0x0400_0000 | 0x0000_0100);
        }
        match opts.open(&path) {
            Ok(file) => {
                #[cfg(not(windows))]
                {
                    let _ = fs::remove_file(&path);
                }
                return Ok(file);
            }
            Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "failed to allocate unique temporary spool file",
    ))
}

/// 同目录临时写入器：先写入并刷新磁盘，再通过 `persist_noclobber` 原子提交到目标路径。
///
/// 未提交前若提前返回或 Drop，将自动删除残留临时文件。
pub struct AtomicTempFile {
    path: PathBuf,
    file: Option<File>,
    persisted: bool,
}

impl AtomicTempFile {
    /// 在目标目录 `dir` 内以 `create_new(true)` 创建独占临时文件。
    pub fn new_in(dir: &Path) -> io::Result<Self> {
        for _ in 0..64 {
            let path = dir.join(format!(".kw_tmp_{}.tmp", next_unique_suffix()));
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create_new(true)
                .open(&path)
            {
                Ok(file) => {
                    return Ok(Self {
                        path,
                        file: Some(file),
                        persisted: false,
                    });
                }
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique atomic temp file",
        ))
    }

    pub fn file(&self) -> &File {
        self.file.as_ref().expect("temp file handle closed")
    }

    pub fn file_mut(&mut self) -> &mut File {
        self.file.as_mut().expect("temp file handle closed")
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 刷新并关闭句柄后，不覆盖既有文件地原子提交到 `dest`。
    pub fn persist_noclobber(mut self, dest: &Path) -> io::Result<()> {
        if let Some(mut f) = self.file.take() {
            f.flush()?;
        }
        // Windows 直接使用无覆盖的同卷移动。先生成硬链接再删临时名，会留下多余的删除窗口。
        #[cfg(windows)]
        let committed = move_file_noclobber(&self.path, dest);
        #[cfg(not(windows))]
        let committed = match fs::hard_link(&self.path, dest) {
            Ok(()) => {
                let _ = fs::remove_file(&self.path);
                Ok(())
            }
            Err(e) if e.kind() == io::ErrorKind::Unsupported => {
                move_file_noclobber(&self.path, dest)
            }
            Err(e) => Err(e),
        };
        committed?;
        self.persisted = true;
        Ok(())
    }

    /// 刷新并关闭句柄后，原子覆盖提交到 `dest`（Windows 下先释放句柄再 `fs::rename`）。
    pub fn persist_overwrite(mut self, dest: &Path) -> io::Result<()> {
        if let Some(mut f) = self.file.take() {
            f.flush()?;
        }
        fs::rename(&self.path, dest)?;
        self.persisted = true;
        Ok(())
    }
}

/// 不覆盖既有目标文件的原子移动回退（Windows 使用不带 `MOVEFILE_REPLACE_EXISTING` 的 `MoveFileExW`）。
fn move_file_noclobber(src: &Path, dest: &Path) -> io::Result<()> {
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn MoveFileExW(
                lp_existing_file_name: *const u16,
                lp_new_file_name: *const u16,
                dw_flags: u32,
            ) -> i32;
        }
        // canonicalize 由标准库处理长路径与 UNC 前缀；目标尚未创建，只规范化父目录。
        let wide = |path: &Path| -> io::Result<Vec<u16>> {
            let name = path.file_name().ok_or_else(|| io::Error::from(io::ErrorKind::InvalidInput))?;
            let parent = path.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
            let full = fs::canonicalize(parent)?.join(name);
            let mut result: Vec<u16> = full.as_os_str().encode_wide().collect();
            if result.contains(&0) {
                return Err(io::ErrorKind::InvalidInput.into());
            }
            result.push(0);
            Ok(result)
        };
        let s_w = wide(src)?;
        let d_w = wide(dest)?;
        // SAFETY: `s_w` / `d_w` 均为以 NUL 结尾的 UTF-16 缓冲，在调用期间保持存活且只读传入。
        let ok = unsafe { MoveFileExW(s_w.as_ptr(), d_w.as_ptr(), 0) };
        if ok != 0 {
            return Ok(());
        }
        let err = io::Error::last_os_error();
        if matches!(err.raw_os_error(), Some(80) | Some(183)) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        Err(err)
    }
    #[cfg(not(windows))]
    {
        if dest.exists() {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "destination already exists",
            ));
        }
        fs::rename(src, dest)
    }
}

/// 将字节切片原子写入 `dest`（先写同目录临时文件再覆盖重命名，杜绝半写损坏文件）。
pub fn write_bytes_atomic(dest: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = dest
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = AtomicTempFile::new_in(parent)?;
    tmp.file_mut().write_all(bytes)?;
    tmp.persist_overwrite(dest)
}

impl Drop for AtomicTempFile {
    fn drop(&mut self) {
        self.file.take();
        if !self.persisted {
            let _ = fs::remove_file(&self.path);
        }
    }
}

/// 独占临时目录：默认在 `Drop` 时递归清理；调用 `keep()` 可移交目录路径与清理权。
pub struct StagingTempDir {
    path: PathBuf,
    keep: bool,
}

impl StagingTempDir {
    pub fn with_prefix(prefix: &str) -> io::Result<Self> {
        let root = std::env::temp_dir();
        for _ in 0..64 {
            let path = root.join(format!("{}{}", prefix, next_unique_suffix()));
            match fs::create_dir(&path) {
                Ok(()) => return Ok(Self { path, keep: false }),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => continue,
                Err(e) => return Err(e),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "failed to allocate unique staging directory",
        ))
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn keep(mut self) -> PathBuf {
        self.keep = true;
        self.path.clone()
    }
}

impl Drop for StagingTempDir {
    fn drop(&mut self) {
        if !self.keep {
            let _ = fs::remove_dir_all(&self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Seek, SeekFrom};

    #[test]
    fn anonymous_temp_file_supports_roundtrip_io() {
        let mut f = anonymous_temp_file().unwrap();
        f.write_all(b"hello-spool").unwrap();
        f.flush().unwrap();
        f.seek(SeekFrom::Start(0)).unwrap();
        let mut buf = String::new();
        f.read_to_string(&mut buf).unwrap();
        assert_eq!(buf, "hello-spool");
    }

    #[test]
    fn atomic_temp_file_noclobber_and_drop_cleanup() {
        let dir = StagingTempDir::with_prefix("kw-atomic-test-").unwrap();
        let dest = dir.path().join("report.json");

        let mut first = AtomicTempFile::new_in(dir.path()).unwrap();
        let first_tmp = first.path().to_path_buf();
        first.file_mut().write_all(b"first").unwrap();
        first.persist_noclobber(&dest).unwrap();
        assert!(!first_tmp.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "first");

        let mut second = AtomicTempFile::new_in(dir.path()).unwrap();
        let second_tmp = second.path().to_path_buf();
        second.file_mut().write_all(b"second").unwrap();
        let err = second.persist_noclobber(&dest).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert!(!second_tmp.exists());
        assert_eq!(fs::read_to_string(&dest).unwrap(), "first");
    }

    #[test]
    fn atomic_write_overwrites_existing_file_cleanly() {
        let dir = StagingTempDir::with_prefix("kw-atomic-overwrite-").unwrap();
        let dest = dir.path().join("nested").join("config.json");

        write_bytes_atomic(&dest, b"{\"v\":1}").unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "{\"v\":1}");

        write_bytes_atomic(&dest, b"{\"v\":2,\"ok\":true}").unwrap();
        assert_eq!(fs::read_to_string(&dest).unwrap(), "{\"v\":2,\"ok\":true}");

        // 确认同目录不残留 .kw_tmp_* 临时文件
        let leftovers: Vec<_> = fs::read_dir(dest.parent().unwrap())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".kw_tmp_"))
            .collect();
        assert!(leftovers.is_empty(), "不应残留临时文件: {:?}", leftovers);
    }

    #[test]
    fn staging_temp_dir_drops_or_keeps_as_requested() {
        let dropped_path = {
            let d = StagingTempDir::with_prefix("kw-drop-test-").unwrap();
            let p = d.path().to_path_buf();
            assert!(p.is_dir());
            p
        };
        assert!(!dropped_path.exists());

        let kept = StagingTempDir::with_prefix("kw-keep-test-").unwrap();
        let kept_path = kept.keep();
        assert!(kept_path.is_dir());
        let _ = fs::remove_dir_all(&kept_path);
    }

    #[cfg(windows)]
    #[test]
    fn atomic_noclobber_keeps_unicode_long_paths_and_existing_bytes() {
        let root = StagingTempDir::with_prefix("kw-long-").unwrap();
        let mut folder = root.path().to_owned();
        while folder.as_os_str().len() < 270 {
            folder.push("long-export-subdirectory-abc");
        }
        fs::create_dir_all(&folder).unwrap();
        let dest = folder.join("练习报告.json");
        for bytes in [b"first", b"again"] {
            let mut next = AtomicTempFile::new_in(&folder).unwrap();
            next.file_mut().write_all(bytes).unwrap();
            let result = next.persist_noclobber(&dest);
            if bytes == b"first" {
                result.unwrap();
            } else {
                assert_eq!(result.unwrap_err().kind(), io::ErrorKind::AlreadyExists);
            }
        }
        assert_eq!(fs::read(dest).unwrap(), b"first");
    }

    #[test]
    fn move_file_noclobber_never_overwrites_existing() {
        let dir = StagingTempDir::with_prefix("kw-noclobber-mv-").unwrap();
        let dest = dir.path().join("target.json");
        fs::write(&dest, b"original").unwrap();

        let src = dir.path().join("incoming.tmp");
        fs::write(&src, b"overwrite_attempt").unwrap();
        let err = move_file_noclobber(&src, &dest).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::AlreadyExists);
        assert_eq!(fs::read_to_string(&dest).unwrap(), "original");
        assert!(src.exists());
    }
}
