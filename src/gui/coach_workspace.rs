//! AI Coach 工作区文件级事务原语；不处理报告内容，不触碰原始对局。
pub(super) mod templates;

use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, Write},
    path::Path,
};

/// Python 使用同名临时独占文件（Windows）或目录锁（Unix）。
/// 进程退出释放锁，冲突时调用方明确报错/下次重试，不在 GUI 阻塞等待。
pub(crate) fn lock_document(path: &Path) -> Result<fs::File, String> {
    let parent = path.parent().ok_or("教练文档缺少父目录")?;
    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        let mut name = path.as_os_str().to_os_string();
        name.push(".lock.tmp");
        fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .share_mode(0)
            .custom_flags(0x0400_0000)
            .open(name)
            .map_err(|e| format!("文档正在写入，请稍后重试: {e}"))
    }
    #[cfg(not(windows))]
    {
        let file = fs::File::open(parent).map_err(|e| e.to_string())?;
        file.try_lock()
            .map_err(|e| format!("文档正在写入，请稍后重试: {e}"))?;
        Ok(file)
    }
}

/// 无覆盖原子初始化；其他写入者先创建时保留其版本。
pub(crate) fn create_missing(path: &Path, data: &[u8]) -> io::Result<bool> {
    if path.try_exists()? {
        return Ok(false);
    }
    let parent = path
        .parent()
        .ok_or_else(|| io::Error::other("missing parent"))?;
    fs::create_dir_all(parent)?;
    let mut tmp = crate::temp_util::AtomicTempFile::new_in(parent)?;
    tmp.file_mut().write_all(data)?;
    match tmp.persist_noclobber(path) {
        Ok(()) => Ok(true),
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => Ok(false),
        Err(e) => Err(e),
    }
}

/// 更新托管文件前按旧内容SHA去重保存原始字节（含非UTF-8）。旧版没有清单也能保护手改。
/// 备份失败或并发内容变化则停止，不丢弃旧文件。
pub(crate) fn refresh_managed(
    path: &Path,
    data: &[u8],
    backups: &Path,
) -> Result<(bool, bool), String> {
    let old = match fs::read(path) {
        Ok(old) => old,
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            if create_missing(path, data).map_err(|e| e.to_string())? {
                return Ok((true, false));
            }
            fs::read(path).map_err(|e| e.to_string())?
        }
        Err(e) => return Err(e.to_string()),
    };
    if old == data {
        return Ok((false, false));
    }
    let name = path
        .file_name()
        .ok_or("托管文件缺少名称")?
        .to_string_lossy();
    let digest = format!("{:x}", Sha256::digest(&old));
    let backup = backups.join(format!("{name}.{digest}.bak"));
    if !create_missing(&backup, &old).map_err(|e| format!("模板备份失败: {e}"))?
        && fs::read(&backup).map_err(|e| e.to_string())? != old
    {
        return Err("模板备份内容冲突，停止升级".into());
    }
    if fs::read(path).map_err(|e| e.to_string())? != old {
        return Err("托管文件在升级期间发生变化，旧内容已备份，请重试".into());
    }
    crate::temp_util::write_bytes_atomic(path, data).map_err(|e| e.to_string())?;
    Ok((false, true))
}

/// 只替换唯一且顺序正确的负责区块；异常标记禁止覆盖，区块外字节保持原样。
pub(crate) fn replace_block(
    existing: &str,
    start: &str,
    end: &str,
    block: &str,
) -> Result<String, String> {
    let starts: Vec<_> = existing.match_indices(start).map(|(i, _)| i).collect();
    let ends: Vec<_> = existing.match_indices(end).map(|(i, _)| i).collect();
    match (starts.as_slice(), ends.as_slice()) {
        ([], []) => Ok(format!("{existing}\n\n{block}\n")),
        ([a], [b]) if a < b => Ok(format!(
            "{}{block}{}",
            &existing[..*a],
            &existing[*b + end.len()..]
        )),
        _ => Err("自动档案区块标记缺失、重复或乱序，原文件未改动".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn managed_upgrade_backup_bytes_and_idempotent() {
        let dir = crate::temp_util::StagingTempDir::with_prefix("coach-safe-").unwrap();
        let p = dir.path().join("tool.py");
        let backups = dir.path().join("backups");
        assert_eq!(refresh_managed(&p, b"v1", &backups).unwrap(), (true, false));
        fs::write(&p, b"custom\xff\r\n").unwrap();
        assert_eq!(refresh_managed(&p, b"v2", &backups).unwrap(), (false, true));
        assert_eq!(
            refresh_managed(&p, b"v2", &backups).unwrap(),
            (false, false)
        );
        let files: Vec<_> = fs::read_dir(backups).unwrap().collect();
        assert_eq!(files.len(), 1);
        assert_eq!(
            fs::read(files[0].as_ref().unwrap().path()).unwrap(),
            b"custom\xff\r\n"
        );
        assert!(!create_missing(&p, b"bad").unwrap());
        assert_eq!(fs::read(p).unwrap(), b"v2");
    }
    #[test]
    fn profile_block_never_trims_or_duplicates_manual_content() {
        assert_eq!(
            replace_block("头\r\n<A>旧</A>尾  \r\n", "<A>", "</A>", "<A>新</A>").unwrap(),
            "头\r\n<A>新</A>尾  \r\n"
        );
        assert!(replace_block("</A>坏<A>", "<A>", "</A>", "<A>新</A>").is_err());
        assert!(replace_block("<A>未闭合", "<A>", "</A>", "<A>新</A>").is_err());
        let dir = crate::temp_util::StagingTempDir::with_prefix("coach-lock-").unwrap();
        let p = dir.path().join("profile.md");
        let guard = lock_document(&p).unwrap();
        assert!(lock_document(&p).is_err());
        drop(guard);
        assert!(lock_document(&p).is_ok());
    }
}
