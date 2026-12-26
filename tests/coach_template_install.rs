//! 在干净的临时目录部署程序内嵌的教练模板，再调用发布时的逐文件校验脚本。
//! 两侧的文件缺失、漂移必须失败；玩家自有文件不属于同步范围。
#[cfg(windows)]
#[test]
fn deployed_coach_files_match_sync_script() {
    use std::{
        fs,
        path::Path,
        process::Command,
        time::{SystemTime, UNIX_EPOCH},
    };
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let root =
        std::env::temp_dir().join(format!("kvk-template-test-{}-{stamp}", std::process::id()));
    let deployed = kovaaks_telemetry::gui::settings::scaffold_ai_coach_workspace(&root).unwrap();
    let script =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("scripts/check_coach_template_sync.ps1");
    let check = || {
        Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-RuntimeDir")
            .arg(&deployed.ai_coach_dir)
            .output()
            .expect("Windows 应提供 PowerShell")
    };
    let runtime = &deployed.ai_coach_dir;
    fs::write(runtime.join("my_notes.py"), b"# personal").unwrap();
    let out = check();
    assert!(
        out.status.success(),
        "模板实际部署不同步：{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    // 仅 CRLF 与 LF 等价；尾部额外空格不等价。缺文件必须失败且脚本不得自行修复。
    let entry = runtime.join("ac_brief.py");
    let bytes = fs::read_to_string(&entry)
        .unwrap()
        .replace("\r\n", "\n")
        .replace('\n', "\r\n");
    fs::write(&entry, &bytes).unwrap();
    assert!(check().status.success());
    fs::write(&entry, format!("{bytes} ")).unwrap();
    assert!(!check().status.success());
    fs::remove_file(&entry).unwrap();
    assert!(!check().status.success());
    assert!(!entry.exists());
    fs::remove_dir_all(&root).unwrap();
}
