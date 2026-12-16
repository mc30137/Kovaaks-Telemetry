//! 新侧车写入与历史回放加载共用的击杀对账。主报告负责全局总数，侧车只提供定位证据。
use crate::analytics::switching_analyzer::KILL_EVIDENCE_WINDOW_MS;
use crate::types::{AiCoachSessionReport, ReplayCombatEvent, SessionReplayData};

pub(crate) fn reconcile(data: &mut SessionReplayData, report: &AiCoachSessionReport) {
    let offset = data.source_start_ms.map(f64::from).unwrap_or_else(|| {
        if data.is_truncated_window {
            (report.session_meta.duration_sec * 1000.0 - data.duration_ms as f64).max(0.0)
        } else {
            0.0
        }
    });
    reconcile_events(&mut data.events, report, offset);
}

fn reconcile_events(
    events: &mut Vec<ReplayCombatEvent>,
    report: &AiCoachSessionReport,
    offset: f64,
) {
    let ic = &report.session_meta.integrity_check;
    let total = report.overall_summary.kills_total as usize;
    if (!ic.perf_file_matched && ic.official_shots_fired == 0)
        || events.iter().filter(|e| e.event_kind == 2).count() <= total
    {
        return;
    }

    // 旧版可能把死亡、重生和瞬移分别记成击杀。按时间顺序，每次命中至多支持一个后续标记。
    // 缺乏逐枪证据或仍有歧义时保留全局统计，避免用前 N 个猜测跳转位置。
    let mut hits = report
        .shot_events
        .iter()
        .filter(|s| s.is_hit && s.t_ms.is_finite() && s.t_ms >= offset)
        .map(|s| (s.t_ms - offset).round() as u32)
        .peekable();
    let mut pending = None;
    let mut kept = 0;
    events.retain(|event| {
        if event.event_kind != 2 {
            return true;
        }
        let t = event.t_offset_ms;
        while hits.peek().is_some_and(|&hit| hit <= t) {
            pending = hits.next();
        }
        if pending
            .take()
            .is_some_and(|hit| t - hit <= KILL_EVIDENCE_WINDOW_MS as u32)
        {
            kept += 1;
            true
        } else {
            false
        }
    });
    if kept > total {
        events.retain(|e| e.event_kind != 2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ShotEventRecord;

    fn event(t: u32, kind: u8) -> ReplayCombatEvent {
        ReplayCombatEvent {
            t_offset_ms: t,
            event_kind: kind,
            target_uid: 1,
            plane_du_mm: 0,
            plane_dv_mm: 0,
            pitch_centi_deg: 0,
            yaw_centi_deg: 0,
        }
    }

    #[test]
    fn duplicate_respawns_do_not_displace_late_kills() {
        let mut report = AiCoachSessionReport::default();
        report.session_meta.integrity_check.perf_file_matched = true;
        report.overall_summary.kills_total = 2;
        report.shot_events = [990., 1100., 1900.]
            .into_iter()
            .map(|t_ms| ShotEventRecord {
                t_ms,
                is_hit: true,
                ..Default::default()
            })
            .collect();
        let mut events = vec![
            event(10, 2),
            event(100, 1),
            event(117, 2),
            event(215, 2),
            event(300, 0),
            event(902, 2),
        ];
        reconcile_events(&mut events, &report, 1000.);
        assert_eq!(
            events,
            [event(100, 1), event(117, 2), event(300, 0), event(902, 2)]
        );
        reconcile_events(&mut events, &report, 1000.);
        assert_eq!(events.len(), 4);
    }

    #[test]
    fn missing_evidence_never_creates_jump_points() {
        let mut report = AiCoachSessionReport::default();
        let mut events = vec![event(100, 2), event(200, 2)];
        reconcile_events(&mut events, &report, 0.);
        assert_eq!(events.len(), 2);
        report.session_meta.integrity_check.perf_file_matched = true;
        report.overall_summary.kills_total = 1;
        reconcile_events(&mut events, &report, 0.);
        assert!(events.is_empty());
        report.overall_summary.kills_total = 0;
        events.push(event(20, 2));
        reconcile_events(&mut events, &report, 0.);
        assert!(events.is_empty());
    }
}
