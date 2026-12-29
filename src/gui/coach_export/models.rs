use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::gui::i18n::{tr, UiLang};

/// 单局在 AI Coach 流程中的状态
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CoachSessionStatus {
    /// 尚未导出到 `ai coach/exported_sessions/`
    NotExported,
    /// 已导出，等待本地 AI Agent 分析
    Exported,
    /// 已被本地 AI Agent 分析并在 `coach_state.json` 中登记
    Analyzed,
}

impl CoachSessionStatus {
    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::NotExported => tr(lang, "未导出", "Not Exported"),
            Self::Exported => tr(lang, "已导出", "Exported"),
            Self::Analyzed => tr(lang, "已分析", "Analyzed"),
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ExportedRecord {
    #[serde(default)]
    pub scenario_name: String,
    #[serde(default)]
    pub date_day: String,
    #[serde(default)]
    pub exported_at: String,
    #[serde(default)]
    pub exported_rel_path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_rel_path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replay_tier: Option<String>,
    #[serde(default)]
    pub source_path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AnalyzedRecord {
    #[serde(default)]
    pub analyzed_at: String,
    #[serde(default)]
    pub summary: String,
}

/// AI 教练开出的单个处方训练场景条目（对应 `state/coach_state.json -> active_prescription.items[]`）
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct PrescribedScenarioItem {
    #[serde(default)]
    pub scenario_name: String,
    #[serde(default)]
    pub target_runs: u32,
    #[serde(default)]
    pub physics_tag: String,
    #[serde(default)]
    pub target_metric_goal: String,
    #[serde(default)]
    pub action_cue: String,
}

/// AI 教练生成的每日处方歌单与打卡跟踪结构
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct AiTrainingPrescription {
    #[serde(default)]
    pub prescription_id: String,
    #[serde(default)]
    pub created_at: String,
    #[serde(default)]
    pub created_at_epoch_ms: u64,
    #[serde(default)]
    pub playlist_name: String,
    #[serde(default)]
    pub playlist_file_path: String,
    #[serde(default)]
    pub diagnosis_focus: String,
    #[serde(default)]
    pub items: Vec<PrescribedScenarioItem>,
}

/// 单个处方场景的实时自动核销进度
#[derive(Debug, Clone, Default)]
pub struct PrescribedItemProgress {
    pub completed_runs: u32,
    pub target_runs: u32,
    pub is_done: bool,
    pub best_score: Option<f32>,
    pub avg_accuracy_pct: Option<f32>,
    pub latest_session_path: Option<PathBuf>,
}

/// `state/coach_state.json` 内存表示（由软件导出逻辑与本地 Agent 分析回写共同维护）
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CoachStateFile {
    #[serde(default = "default_schema_version")]
    pub schema_version: u32,
    #[serde(default)]
    pub updated_at: String,
    #[serde(default)]
    pub exported: BTreeMap<String, ExportedRecord>,
    #[serde(default)]
    pub analyzed: BTreeMap<String, AnalyzedRecord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub active_prescription: Option<AiTrainingPrescription>,
}

fn default_schema_version() -> u32 {
    1
}

/// 批量导出操作结果
#[derive(Debug, Clone)]
pub struct ExportBatchResult {
    pub exported_count: usize,
    #[allow(dead_code, reason = "导出结果含跳过数，供完整性回归及未来展示")]
    pub skipped_count: usize,
    pub target_dir: PathBuf,
}

/// AI 教练页面向主应用发送的导航事件
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum CoachPageAction {
    None,
    OpenSettings,
    OpenSession(PathBuf),
    SessionsDeleted,
}

#[derive(Debug, Clone, Default)]
pub struct DeleteSessionsResult {
    pub deleted_sessions: usize,
    pub deleted_files: usize,
    pub freed_bytes: u64,
}

/// 面向网页端 AI（ChatGPT / Claude / Gemini / DeepSeek 等）的自选导出文件格式
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WebAiExportFormat {
    /// 结构化 Markdown + 自带 AI 教练系统提示词（推荐直接作为对话附件或全选粘贴）
    MarkdownPrompt,
    /// 纯文本客观报告 + AI 教练指令（兼容不支持 Markdown 文件解析的网页输入框）
    TxtSummary,
    /// 多局合并后的客观 JSON 数据包（已剥离任何应用内主观评分，保留原始 3D 遥测与提示词）
    CombinedJson,
    /// 标准 UTF-8 BOM CSV 表格（适合导入电子表格或网页 AI 数据分析插件）
    CsvSummary,
}

impl WebAiExportFormat {
    /// 下拉菜单可选格式顺序
    pub const ALL: [WebAiExportFormat; 4] = [
        WebAiExportFormat::MarkdownPrompt,
        WebAiExportFormat::TxtSummary,
        WebAiExportFormat::CombinedJson,
        WebAiExportFormat::CsvSummary,
    ];

    /// 输出文件扩展名（不含点）
    pub fn extension(self) -> &'static str {
        match self {
            Self::MarkdownPrompt => "md",
            Self::TxtSummary => "txt",
            Self::CombinedJson => "json",
            Self::CsvSummary => "csv",
        }
    }

    /// 双语下拉选项显示名称
    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::MarkdownPrompt => tr(
                lang,
                "Markdown (.md · 含教练提示词)",
                "Markdown (.md · With Coach Prompt)",
            ),
            Self::TxtSummary => tr(
                lang,
                "纯文本 (.txt · 通用粘贴板友好)",
                "Plain Text (.txt · Universal Paste)",
            ),
            Self::CombinedJson => tr(
                lang,
                "合并 JSON (.json · 完整遥测字段)",
                "Bundled JSON (.json · Full Telemetry)",
            ),
            Self::CsvSummary => tr(
                lang,
                "表格 CSV (.csv · 跨局指标对照表)",
                "CSV Table (.csv · Run Comparison)",
            ),
        }
    }

    /// 简短格式说明（展示在选择器旁或悬停提示）
    pub fn short_hint_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::MarkdownPrompt => tr(
                lang,
                "推荐：自带 AI 教练分析指令、多局总表与各局 3D 力学详情，直接拖进网页对话框即可",
                "Recommended: includes coach prompt, comparison table & per-run 3D mechanics",
            ),
            Self::TxtSummary => tr(
                lang,
                "纯文本排版，适合任意网页端模型直接全选粘贴或上传 .txt 附件",
                "Clean plain text layout for any web chat box or .txt upload",
            ),
            Self::CombinedJson => tr(
                lang,
                "汇总所选对局的完整客观 JSON 与引导提示词，适合深度逐发与 8 向数据追问",
                "Single JSON bundle of full objective reports + prompt for deep analysis",
            ),
            Self::CsvSummary => tr(
                lang,
                "每局一行结构化客观指标（UTF-8 BOM），方便让网页 AI 画图做纵向趋势对比",
                "One row per run (UTF-8 BOM) for spreadsheet or web AI trend plotting",
            ),
        }
    }
}

/// 发送给 AI 教练的回放信息档位（平衡回放时序视野与用户 Token 开销）
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AiReplayDetailTier {
    /// 一档：极省流全局统计（仅聚合指标 + 八方向 + 分段疲劳，不含逐发与回放切片；支持批量导出）
    Tier1Summary,
    /// 二档【默认】：完整复盘 + 关键回放切片（紧凑表头逐发表 + 2s 节奏流 + 失误/折返前 350ms 靶面微回放；支持批量导出）
    Tier2KeyReplay,
    /// 三档：单局全程高密轨迹回放（二档全部内容 + 全程 10Hz 预投影连续靶面轨迹与目标坐标流；仅单局行按钮二次确认后导出）
    Tier3FullTrajectory,
}

impl AiReplayDetailTier {
    /// 顶栏批量导出可选的一档与二档
    pub const BATCH_TIERS: [AiReplayDetailTier; 2] = [
        AiReplayDetailTier::Tier1Summary,
        AiReplayDetailTier::Tier2KeyReplay,
    ];

    pub fn short_tag(self) -> &'static str {
        match self {
            Self::Tier1Summary => "L1",
            Self::Tier2KeyReplay => "L2",
            Self::Tier3FullTrajectory => "L3",
        }
    }

    pub fn label_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tier1Summary => tr(
                lang,
                "一档 · 省流统计（约 1,000 Token/局）",
                "Tier 1 · Compact Summary (~1,000 Tokens/run)",
            ),
            Self::Tier2KeyReplay => tr(
                lang,
                "二档 · 关键回放切片（约 4,500 Token/局 · 推荐）",
                "Tier 2 · Key Replay Slices (~4,500 Tokens/run · Recommended)",
            ),
            Self::Tier3FullTrajectory => tr(
                lang,
                "三档 · 单局全程高密轨迹（约 13,000+ Token/局）",
                "Tier 3 · Full 10Hz Trajectory (~13,000+ Tokens/run)",
            ),
        }
    }

    /// 鼠标悬停胶囊时展示：该档位具体会发送给 AI 哪些信息、省略哪些信息及适用场景
    pub fn hover_detail_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tier1Summary => tr(
                lang,
                "【一档 · 省流统计（约 1,000 Token/局）】\n• 会发送：官方成绩、命中率/TTK、3D 靶面落点质心与五环/四象限、甩枪与反应漏斗汇总、跟靶同步指标、八方向强弱与局内分段疲劳。\n• 会省略：不含逐发开火明细表、不含 24×24 密度网格、不附带 125Hz 回放轨迹。\n• 适用场景：一次让 AI 看 10~30 局的长期趋势或跨局对比，极省 API 额度。",
                "[Tier 1 · Compact Summary (~1,000 Tokens/run)]\n• Sends: Official score, accuracy/TTK, 3D target centroids/rings/quadrants, flick/reaction/tracking summaries, 8-way sectors & intra-run fatigue.\n• Omits: Shot-by-shot table, 24x24 density grid, and 125Hz replay trajectories.\n• Best for: Multi-run (10-30 runs) trend audits at minimum API token cost.",
            ),
            Self::Tier2KeyReplay => tr(
                lang,
                "【二档 · 关键回放切片（约 4,500 Token/局 · 推荐）】\n• 会发送：一档全部汇总 + 紧凑编码的「逐发开火明细表」（全部 16 项物理列）+ 整局每 2 秒节奏时间轴 + 每次空枪/脱靶前 350ms 靶面微距慢动作轨迹（-320ms → 0ms）。\n• 会省略：不复制数百 KB 原始 125Hz 帧数组，避免本地 Agent 误读爆额度。\n• 适用场景：日常主力复盘（推荐），让 AI 精准看清为什么空枪、过冲、欠冲或点击牵拉。",
                "[Tier 2 · Key Replay Slices (~4,500 Tokens/run · Recommended)]\n• Sends: All Tier 1 metrics + compact CSV shot-by-shot table (all 16 columns) + 2s pacing timeline + 350ms pre-miss micro-replays (-320ms -> 0ms).\n• Omits: Raw multi-hundred-KB 125Hz frame arrays so local Agents do not waste tokens.\n• Best for: Daily coaching (Recommended) to diagnose exact miss/overshoot/pull causes.",
            ),
            Self::Tier3FullTrajectory => tr(
                lang,
                "【三档 · 单局全程高密轨迹（约 13,000+ Token/局）】\n• 会发送：二档全部内容 + 整局 10Hz（每 100ms）连续预投影靶面轨迹流 + 125Hz 原始回放侧车（本地 Agent 模式）。\n• 适用场景：连续光束跟靶（SmoothBot / Controlsphere 等）或单局全场视野路线深度显微镜排查。",
                "[Tier 3 · Full 10Hz Trajectory (~13,000+ Tokens/run)]\n• Sends: All Tier 2 data + full-run 10Hz continuous target-plane trajectory CSV + 125Hz replay sidecar (Local Agent mode).\n• Best for: Continuous beam tracking or deep single-run camera routing audits.",
            ),
        }
    }

    pub fn hint_i18n(self, lang: UiLang) -> &'static str {
        match self {
            Self::Tier1Summary => tr(
                lang,
                "仅导出全局 3D 统计与八方向汇总，剥离逐发与回放序列，适合 10~30 局批量看长期趋势",
                "Global 3D stats & 8-way summary only; ideal for 10-30 run trend comparison",
            ),
            Self::Tier2KeyReplay => tr(
                lang,
                "高信息密度紧凑编码：含 2s 节奏时间轴、紧凑逐发表及每次空枪/脱靶前 350ms 靶面微距回放，比原始 JSON 省 73% Token 且信息量翻倍",
                "Includes 2s timeline, compact shot table & 350ms pre-miss micro-replays (saves 73% tokens vs raw JSON)",
            ),
            Self::Tier3FullTrajectory => tr(
                lang,
                "单局显微镜：在二档基础上追加整局 10Hz（每 100ms）连续预投影靶面轨迹流，适合连续光束跟靶或全场视野路线深挖",
                "Single-run microscope: adds full-run 10Hz pre-projected target-plane trajectory stream",
            ),
        }
    }
}

/// 单局三档（全程高密回放）导出前的 Token 预估与适用范围确认快照
#[derive(Debug, Clone)]
pub struct Tier3ConfirmState {
    pub session_key: String,
    pub scenario_name: String,
    pub date_label: String,
    pub duration_sec: f64,
    pub is_beam_or_tracking: bool,
    pub has_replay_sidecar: bool,
    pub replay_frame_count: usize,
    pub target_count: usize,
    pub shot_event_count: Option<usize>,
    pub est_tier1_tokens: usize,
    pub est_tier2_tokens: usize,
    pub est_tier3_tokens: usize,
    pub est_raw_125hz_tokens: usize,
}

/// 网页端 AI 单文件汇总导出结果
#[derive(Debug, Clone)]
pub struct WebAiExportResult {
    pub exported_count: usize,
    #[allow(dead_code, reason = "导出结果含跳过数，供完整性回归及未来展示")]
    pub skipped_count: usize,
    pub output_file: PathBuf,
}
