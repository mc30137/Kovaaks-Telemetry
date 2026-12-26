//! 仅托管表内的程序与文档可更新。玩家档案、偏好和账本永远只初始化缺失项。
use std::{
    fs,
    path::{Path, PathBuf},
    time::{SystemTime, UNIX_EPOCH},
};

use crate::collector::perf_watcher::format_epoch_ms_iso8601;

// 清单首行是宏名，其余是 PowerShell 可直接读取的标准 JSON 二元组数组。
// 清单行序 = 发布次序；数字 = 设置页排序，0 = 不展示。无需构建脚本或运行时扫描。
macro_rules! managed_templates {
    ($( [$name:literal, $order:literal] ),*) => {
        &[$(($name, include_str!(concat!("../../../assets/ai_coach_template/", $name)), $order)),*]
    };
}

const MANAGED: &[(&str, &str, u16)] = include!("managed_templates.in");

// 这些是用户文件，只检查存在性，不得走托管升级或备份覆盖路径。
const USER_CHECKS: &[(u16, &str)] = &[
    (50, "memory/preferences.md"),
    (60, "memory/research_index.md"),
    (90, "state/training_goals.json"),
    (180, "state/coach_state.json"),
    (190, "exported_sessions/manifest.json"),
    (200, "memory/player_profile.md"),
    (210, "memory/coaching_log.md"),
];

pub(in crate::gui) fn inspect(dir: &Path) -> Vec<(&'static str, bool)> {
    let mut checks: Vec<_> = MANAGED
        .iter()
        .filter_map(|&(name, _, order)| (order != 0).then_some((order, name)))
        .chain(USER_CHECKS.iter().copied())
        .collect();
    checks.sort_unstable_by_key(|&(order, _)| order);
    checks
        .into_iter()
        .map(|(_, name)| (name, dir.join(name).is_file()))
        .collect()
}

/// 生成 `AI Coach` 工作区文件的结果明细
#[derive(Debug, Clone, Default)]
pub struct ScaffoldReport {
    pub ai_coach_dir: PathBuf,
    pub created_files: Vec<String>,
    pub updated_files: Vec<String>,
    pub preserved_files: Vec<String>,
}

fn current_iso8601_utc() -> String {
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0);
    format_epoch_ms_iso8601(ms)
}

fn write_if_missing(
    path: &Path,
    label: &str,
    content: &str,
    report: &mut ScaffoldReport,
) -> Result<(), String> {
    if super::create_missing(path, content.as_bytes())
        .map_err(|e| format!("初始化 {label} 失败: {e}"))?
    {
        report.created_files.push(label.to_string());
    } else {
        report.preserved_files.push(label.to_string());
    }
    Ok(())
}

pub(in crate::gui) fn scaffold(
    sessions_dir: PathBuf,
    ai_coach_dir: PathBuf,
) -> Result<ScaffoldReport, String> {
    let exported_dir = ai_coach_dir.join("exported_sessions");
    let state_dir = ai_coach_dir.join("state");
    let memory_dir = ai_coach_dir.join("memory");
    let data_runs_dir = ai_coach_dir.join("data").join("runs");
    let research_dir = ai_coach_dir.join("research");

    for dir in [
        &sessions_dir,
        &ai_coach_dir,
        &exported_dir,
        &state_dir,
        &memory_dir,
        &data_runs_dir,
        &research_dir.join("findings"),
        &research_dir.join("hypotheses"),
        &research_dir.join("scripts"),
        &research_dir.join("archive"),
    ] {
        fs::create_dir_all(dir).map_err(|e| format!("创建目录失败 ({}): {}", dir.display(), e))?;
    }

    let _upgrade_lock = super::lock_document(&ai_coach_dir.join(".template_upgrade"))?;
    let mut report = ScaffoldReport {
        ai_coach_dir: ai_coach_dir.clone(),
        ..Default::default()
    };

    for &(name, content, _) in MANAGED {
        let (created, updated) = super::refresh_managed(
            &ai_coach_dir.join(name),
            content.as_bytes(),
            &ai_coach_dir.join("template_backups"),
        )
        .map_err(|e| format!("{name}: {e}"))?;
        if created {
            report.created_files.push(name.into());
        } else if updated {
            report.updated_files.push(name.into());
        } else {
            report.preserved_files.push(name.into());
        }
    }

    let empty_state = format!(
        "{{\n  \"schema_version\": 1,\n  \"updated_at\": \"{}\",\n  \"exported\": {{}},\n  \"analyzed\": {{}}\n}}\n",
        current_iso8601_utc()
    );
    write_if_missing(
        &state_dir.join("coach_state.json"),
        "state/coach_state.json",
        &empty_state,
        &mut report,
    )?;

    write_if_missing(
        &state_dir.join("training_goals.json"),
        "state/training_goals.json",
        "{\"schema_version\":1,\"goals\":[]}\n",
        &mut report,
    )?;
    let empty_manifest = format!(
        "{{\n  \"schema_version\": 1,\n  \"updated_at\": \"{}\",\n  \"sessions\": []\n}}\n",
        current_iso8601_utc()
    );
    write_if_missing(
        &exported_dir.join("manifest.json"),
        "exported_sessions/manifest.json",
        &empty_manifest,
        &mut report,
    )?;

    write_if_missing(
        &memory_dir.join("player_profile.md"),
        "memory/player_profile.md",
        PLAYER_PROFILE_MD_TEMPLATE,
        &mut report,
    )?;
    write_if_missing(
        &memory_dir.join("coaching_log.md"),
        "memory/coaching_log.md",
        COACHING_LOG_MD_TEMPLATE,
        &mut report,
    )?;

    write_if_missing(&memory_dir.join("preferences.md"), "memory/preferences.md",
        "# 玩家长期偏好\n\n仅记录用户明确表达的复盘、训练和沟通偏好，可手动编辑。临时情绪与猜测不要长期固化。\n", &mut report)?;
    write_if_missing(&memory_dir.join("research_index.md"), "memory/research_index.md",
        "# 研究索引\n\n按场景/问题/主题记录已有研究、日期、结论状态和相对路径。原始证据留在原处；失效记录注明原因。\n", &mut report)?;
    Ok(report)
}

pub(in crate::gui) const PLAYER_PROFILE_MD_TEMPLATE: &str = r#"# 玩家档案与长期训练基线（`player_profile.md`）

> 本文件保存玩家的设备配置、全 4 题型历史定量基线与长期稳定特征。
> - `AUTO-BASELINES` 区块由 `py ac_brief.py --sync-memory` 自动维护，请勿手改标记内表格。
> - `AUTO-ROUTE3` 区块由 `--sync-memory` 从 Route 3 实机 3D 遥测会话自动聚合（RawInput 回填与合成演示会话不计入）。
> - 下方「长期稳定特征与当前训练焦点」由本地 AI Coach Agent 在多次复盘后增量沉淀。

## 1. 设备与灵敏度配置

- 鼠标 DPI / 游戏内灵敏度 / 视野 FOV / 分辨率：*（首次复盘时由教练结合遥测元数据或向用户确认补充）*

## 2. 长期稳定特征与近期焦点

- **稳定特征**：*（与个人基线偏差 `< 5%` 的习惯特征记录在此，避免单局误报）*
- **当前训练焦点**：*（由教练 Agent 每次布置后更新）*
"#;

const COACHING_LOG_MD_TEMPLATE: &str = r#"# 跨对话教练复盘日志（`coaching_log.md`）

> **Agent 规则**：
> - 每次复盘前先读取本文件最近 3–5 条，核对上一条布置的「下次任务与指标」是否落实。
> - 每次完成正式分析后，请按统一格式追加一条 4–6 行记录，并同步更新 `state/coach_state.json`。

---
"#;
