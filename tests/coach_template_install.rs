//! 在干净的临时目录部署程序内嵌的教练模板，再调用发布时的逐文件校验脚本。
//! 两份清单或其中任何一个文件不一致时，真实 Windows 门禁应失败。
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
    let result = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
        .arg(script)
        .arg("-RuntimeDir")
        .arg(deployed.ai_coach_dir)
        .output();
    fs::remove_dir_all(&root).unwrap();
    let out = result.expect("Windows 应提供 PowerShell");
    assert!(
        out.status.success(),
        "模板实际部署不同步：{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
}
