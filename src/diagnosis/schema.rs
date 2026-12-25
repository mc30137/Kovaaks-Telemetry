//! 第一版本局自动诊断引擎 —— 结构化输入输出契约与二期概览趋势预留类型。
//!
//! 本模块不依赖 `egui`，不修改任何 `src/types.rs` 冻结契约，也不写入导出 JSON；
//! 所有文本同时携带中英文（`BilingualText::new(中文, English)`，固定中文在前）。

use serde::{Deserialize, Serialize};

use crate::collector::perf_watcher::PerfDecodedRun;
use crate::types::AiCoachSessionReport;

/// 诊断报告结构体版本（独立于主遥测报告 schema_version）
pub const DIAGNOSIS_SCHEMA_VERSION: &str = "1.0.0";

/// 诊断文案输出语言
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum DiagnosisLang {
    #[default]
    Zh,
    En,
}

/// 固定中文在前的双语文案（与 `gui::i18n::tr` 参数顺序一致）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BilingualText {
    pub zh: String,
    pub en: String,
}

impl BilingualText {
    #[inline]
    pub fn new(zh: impl Into<String>, en: impl Into<String>) -> Self {
        Self {
            zh: zh.into(),
            en: en.into(),
        }
    }

    #[inline]
    pub fn get(&self, lang: DiagnosisLang) -> &str {
        match lang {
            DiagnosisLang::Zh => &self.zh,
            DiagnosisLang::En => &self.en,
        }
    }
}

/// 认识论证据等级：严格区分直接观测、统计推断与无法判断
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EpistemicLevel {
    /// 可由直接计数、落点或时间戳观测确认
    DirectObservation,
    /// 通过统计检验、分层比较或历史基线推断，可能存在未测量混杂因素
    StatisticalInference,
    /// 数据不足、缺字段或存在矛盾证据，无法下结论
    CannotDetermine,
}

/// 结论极性：问题 / 真实优点 / 客观上下文
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum FindingPolarity {
    Issue,
    Strength,
    Context,
}

/// 问题重要程度（仅表示对分数/稳定性的相对影响幅度）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum FindingSeverity {
    Low,
    Medium,
    High,
}

/// 场景训练机制画像（决定允许启用哪些诊断规则）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum MechanismProfile {
    StaticClick,
    DynamicClick,
    TargetSwitching,
    ContinuousTracking,
    BeamSwitching,
    OfficialScoreOnly,
}

/// 稳定诊断码（覆盖 10 大研究方向与正反馈）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DiagnosisCode {
    // 1. 开局状态
    OpeningDip,
    // 2. 后半程下降与稳定性
    SecondHalfAccuracyDrop,
    SecondHalfCadenceDrop,
    SecondHalfPaceMismatch,
    // 3. 速度与命中率权衡
    SpeedAccuracyTradeoffIntraRun,
    SpeedAccuracyTradeoffCrossRun,
    AccuracyUpCadenceDown,
    // 4. 过冲 / 欠冲 / 二次修正 / 方向性
    LandingErrorImpact,
    TtfsStageBottleneck,
    DirectionalWeakness,
    // 5. 目标切换效率与无效移动
    SwitchingPathInefficiency,
    SwitchingOverkillDelay,
    // 6. 开火时机与瞄准稳定性
    EarlyClickDominance,
    LateClickDominance,
    MixedClickTimingInstability,
    ClickMomentSlip,
    // 7. 跟枪丢失、快慢与重捕
    TrackingVelocityBias,
    TrackingSlowReacquisition,
    TrackingSlowReversal,
    TrackingRecoveryOvershoot,
    TrackingUnpromptedReversal,
    TrackingEdgeHugging,
    // 8. 局部高表现区间与正反馈
    PeakPerformanceStretch,
    HistoricalStrength,
    StrongTrackingControl,
    SectorRecordHighlight,
    // 9. 历史同期比较
    HistoryPaceDelta,
    // 10. 分数变化主要贡献因素与赛段抵消
    ScoreChangeContributors,
    SectorOffsetScoreLoss,
}

/// 局内相对时间区间（秒）
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimeRangeSec {
    pub start_sec: f64,
    pub end_sec: f64,
}

/// 可追溯至原始指标与具体时间区间的证据条
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MetricTrace {
    pub metric_key: String,
    pub label: BilingualText,
    pub observed_value: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub baseline_value: Option<f64>,
    pub unit: String,
    pub sample_size: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub time_range: Option<TimeRangeSec>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub example_shot_ids: Vec<u32>,
}

/// 训练建议与可验证方法（禁止无验证手段的空泛建议）
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSuggestion {
    pub drill_action: BilingualText,
    pub verification_method: BilingualText,
}

/// 单条结构化诊断结论
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosisFinding {
    pub code: DiagnosisCode,
    pub polarity: FindingPolarity,
    pub severity: FindingSeverity,
    pub epistemic: EpistemicLevel,
    pub priority_score: f32,
    pub headline: BilingualText,
    pub observation: BilingualText,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub possible_factors: Vec<BilingualText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggestion: Option<ActionSuggestion>,
    pub evidence: Vec<MetricTrace>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub time_ranges: Vec<TimeRangeSec>,
}

/// 全局可信度门禁状态
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum GateStatus {
    /// 证据完整，核心规则可正常工作
    Trusted,
    /// 通过全局门槛，但存在旧版缺失字段或受限证据，相关子规则会主动弃权
    LimitedEvidence,
    /// 未通过可信度门槛，引擎主动弃权且不输出问题诊断
    Abstained,
}

/// 单个被弃权的诊断维度说明
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbstentionNotice {
    pub topic: String,
    pub reason: BilingualText,
}

/// 全局可信度门禁结果与能力标签
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QualityGateResult {
    pub status: GateStatus,
    pub reasons: Vec<BilingualText>,
    pub available_signals: Vec<String>,
    pub missing_signals: Vec<String>,
}

/// 与个人历史同期可比局的汇总对比
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct HistoryComparisonSummary {
    pub comparable_runs: usize,
    pub baseline_ready: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_median: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_iqr: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_delta_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_percentile_rank: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub accuracy_delta_pp: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fire_rate_delta_pct: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tracking_tot_delta_pp: Option<f64>,
}

/// 分数变化的单项一阶量化贡献
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreContributorItem {
    pub factor_key: String,
    pub label: BilingualText,
    pub estimated_impact: f64,
    pub unit: String,
}

/// 分数变化拆解汇总（量化统计拆解，不包装成因果关系）
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ScoreAttribution {
    pub score_delta: f64,
    pub baseline_score: f64,
    pub contributors: Vec<ScoreContributorItem>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub weakest_range: Option<TimeRangeSec>,
}

/// 单局诊断最终结构化报告
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct DiagnosisReport {
    pub schema_version: String,
    pub scenario_name: String,
    pub mechanism: MechanismProfile,
    pub gate: QualityGateResult,
    /// 最有价值的 1–3 条核心结论（仅当证据充足时非空）
    pub primary_findings: Vec<DiagnosisFinding>,
    /// 基于真实数据的正反馈亮点（最多 2 条）
    pub strengths: Vec<DiagnosisFinding>,
    /// 其余次要观察（默认折叠展示）
    pub secondary_findings: Vec<DiagnosisFinding>,
    /// 因样本不足或字段缺失主动弃权的维度
    pub abstentions: Vec<AbstentionNotice>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub history_comparison: Option<HistoryComparisonSummary>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub score_attribution: Option<ScoreAttribution>,
    pub summary_line: BilingualText,
}

/// 诊断引擎输入集合（纯借用，不修改原件、不做磁盘 I/O）
pub struct DiagnosisInput<'a> {
    pub report: &'a AiCoachSessionReport,
    /// 候选历史报告（引擎内部会自动过滤当前局与不可比局）
    pub history_reports: &'a [&'a AiCoachSessionReport],
    /// 可选：本局匹配的官方 `.perf` 解码逐秒曲线（用于 S04 / 无逐发事件时的真实前后半聚合）
    pub perf_run: Option<&'a PerfDecodedRun>,
    /// 可选：历史同预算 `.perf` 解码曲线（用于 S04 赛段抵消分析）
    pub prior_perf_runs: &'a [&'a PerfDecodedRun],
}

/// 可配置诊断参数（全部为统计护栏与产品可调默认值，严禁宣称为科学常数）
#[derive(Debug, Clone)]
pub struct DiagnosisConfig {
    pub min_duration_sec: f64,
    pub min_click_shots: usize,
    pub min_baseline_runs: usize,
    pub duration_rel_tol: f64,
    pub duration_abs_tol_sec: f64,
    pub cm360_tol: f32,
    pub fov_tol_deg: f32,
    pub opening_window_max_sec: f64,
    pub opening_min_shots: usize,
    pub opening_min_rest_shots: usize,
    pub half_min_shots: usize,
    pub half_min_active_sec: f64,
    pub z_threshold: f64,
    pub opening_drop_strong_pp: f64,
    pub opening_drop_history_pp: f64,
    pub half_drop_pp: f64,
    pub half_rate_rise_ratio: f64,
    pub half_rate_drop_ratio: f64,
    pub speed_tradeoff_min_shots: usize,
    pub speed_tradeoff_drop_pp: f64,
    pub landing_min_bucket_shots: usize,
    pub landing_miss_diff_pp: f64,
    pub sector_min_count: u32,
    pub sector_drop_pp: f64,
    pub miss_timing_min_analyzed: u32,
    pub tracking_min_observed_ms: f32,
    pub tracking_min_exit_count: u32,
    pub tracking_min_reacq_count: u32,
    pub tracking_min_reversal_count: u32,
    pub tracking_min_steady_sec: f32,
    pub max_primary_findings: usize,
    pub max_strengths: usize,
    pub min_prior_perf_runs: usize,
}

impl Default for DiagnosisConfig {
    fn default() -> Self {
        Self {
            min_duration_sec: 15.0,
            min_click_shots: 20,
            min_baseline_runs: 5,
            duration_rel_tol: 0.05,
            duration_abs_tol_sec: 2.0,
            cm360_tol: 0.5,
            fov_tol_deg: 1.0,
            opening_window_max_sec: 10.0,
            opening_min_shots: 8,
            opening_min_rest_shots: 25,
            half_min_shots: 20,
            half_min_active_sec: 15.0,
            z_threshold: 2.0,
            opening_drop_strong_pp: 12.0,
            opening_drop_history_pp: 8.0,
            half_drop_pp: 6.0,
            half_rate_rise_ratio: 1.08,
            half_rate_drop_ratio: 0.88,
            speed_tradeoff_min_shots: 24,
            speed_tradeoff_drop_pp: 8.0,
            landing_min_bucket_shots: 10,
            landing_miss_diff_pp: 12.0,
            sector_min_count: 10,
            sector_drop_pp: 12.0,
            miss_timing_min_analyzed: 8,
            tracking_min_observed_ms: 15_000.0,
            tracking_min_exit_count: 10,
            tracking_min_reacq_count: 5,
            tracking_min_reversal_count: 5,
            tracking_min_steady_sec: 6.0,
            max_primary_findings: 3,
            max_strengths: 2,
            min_prior_perf_runs: 3,
        }
    }
}

/// 概览页二期趋势诊断预留类型（M01–M08，本轮仅定义接口契约，不接入概览页）
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum OverviewTrendKind {
    /// M01: 多日成绩停滞但稳定性提高
    PlateauWithHigherStability,
    /// M02: 固定赛段瓶颈持续丢分
    PersistentSectorBottleneck,
    /// M03: 巅峰可打出但难以复现
    PeakHardToRepeat,
    /// M04: 训练中断后成绩回落
    ReturnFromBreakDip,
    /// M05: 灵敏度或 FOV 变更后成绩变化
    ConfigChangeShift,
    /// M06: 局内衰退跨日重复出现
    RecurringIntraRunDrop,
    /// M07: 命中率与 TTK 背离
    AccuracyTtkDivergence,
    /// M08: 当天越练越低（局序效应）
    DailyRunOrderDrift,
}

/// 概览页二期趋势诊断预留槽位结构体
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OverviewTrendSlot {
    pub kind: OverviewTrendKind,
    pub epistemic: EpistemicLevel,
    pub window_days: u32,
    pub comparable_runs: usize,
    pub headline: BilingualText,
    pub observation: BilingualText,
    pub reserved_only: bool,
}
