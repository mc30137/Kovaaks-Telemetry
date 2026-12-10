//! 红队定向测试 A：`time_scale` 钳制区间收窄（`0.05..=20.0` → `0.25..=4.0`）的真实语料核查。
//!
//! 背景：`src/collector/perf_watcher.rs::parse_perf_proto` 把 `.perf` 顶层 `f5.f10`（time_scale）
//! 的可接受区间从 `0.05..=20.0` 收窄为 `0.25..=4.0`，越界即**静默回退 `1.0`**。
//! 若真实对局的 `time_scale` 落在新区间之外，其权威时长 `duration_sec` 会被静默算错，
//! 进而让 `trim_frames_to_actual_round` 把完整帧流裁短、引发对账缺帧。
//!
//! 方法（真实入口，不绕过上游校验）：
//! 1. 用**生产公开入口** `parse_perf_protobuf(path)` 解析本机全部真实 `.perf`；
//! 2. 用测试侧最小 protobuf 读取器独立解码 `f5.f1`（raw_duration）与 `f5.f10`（time_scale）；
//! 3. **交叉校验**：测试解码器按「当前生产钳制规则」推算的时长必须与生产输出逐份一致，
//!    从而证明测试解码器与生产解析器等价（否则本测试自身的结论不可信）；
//! 4. 在等价性成立后断言不变量：**任何真实 `.perf` 的 `time_scale` 都不得因为落在
//!    `0.25..=4.0` 之外而被静默回退为 `1.0`**（即真实语料中不存在被新钳制误伤的对局）。
//!
//! 红线：全程只读，不写任何磁盘文件，不触碰 `output/sessions/`。

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use kovaaks_telemetry::collector::perf_watcher::parse_perf_protobuf;

// ---------------------------------------------------------------------------
// 测试侧最小 protobuf 读取器（仅用于取 f5.f1 / f5.f10，与生产解析器交叉校验）
// ---------------------------------------------------------------------------

fn read_varint(buf: &[u8], mut i: usize) -> Option<(u64, usize)> {
    let mut result: u64 = 0;
    let mut shift = 0u32;
    loop {
        if i >= buf.len() || shift > 63 {
            return None;
        }
        let b = buf[i];
        i += 1;
        result |= u64::from(b & 0x7f) << shift;
        if b & 0x80 == 0 {
            return Some((result, i));
        }
        shift += 7;
    }
}

#[derive(Debug, Clone, Copy)]
#[allow(dead_code)] // wire type 0 / 1 的载荷本用例不消费，仅需正确跳过以保持遍历等价
enum Val<'a> {
    Varint(u64),
    Fixed32(f32),
    Fixed64(f64),
    Bytes(&'a [u8]),
}

/// 与生产 `parse_pb_fields` 同口径的字段遍历（跳过未知 wire type 时返回 None）。
fn walk(buf: &[u8]) -> Option<Vec<(u32, Val<'_>)>> {
    let mut i = 0usize;
    let mut out = Vec::new();
    while i < buf.len() {
        let (tag, ni) = read_varint(buf, i)?;
        i = ni;
        let field_num = u32::try_from(tag >> 3).ok()?;
        if !(1..=0x1fff_ffff).contains(&field_num) {
            return None;
        }
        let wire = (tag & 7) as u8;
        match wire {
            0 => {
                let (v, ni) = read_varint(buf, i)?;
                i = ni;
                out.push((field_num, Val::Varint(v)));
            }
            1 => {
                let end = i.checked_add(8)?;
                let v = f64::from_le_bytes(buf.get(i..end)?.try_into().ok()?);
                i = end;
                out.push((field_num, Val::Fixed64(v)));
            }
            2 => {
                let (len, ni) = read_varint(buf, i)?;
                i = ni;
                let end = usize::try_from(len).ok()?.checked_add(i)?;
                out.push((field_num, Val::Bytes(buf.get(i..end)?)));
                i = end;
            }
            5 => {
                let end = i.checked_add(4)?;
                let v = f32::from_le_bytes(buf.get(i..end)?.try_into().ok()?);
                i = end;
                out.push((field_num, Val::Fixed32(v)));
            }
            _ => return None,
        }
    }
    Some(out)
}

/// 独立解码 `.perf` 的 `f5.f1`（raw_duration）与 `f5.f10`（time_scale）。
fn decode_duration_and_scale(blob: &[u8]) -> Option<(Option<f32>, Option<f32>)> {
    let mut raw_duration = None;
    let mut time_scale = None;
    for (num, val) in walk(blob)? {
        if num != 1 {
            continue;
        }
        let Val::Bytes(header) = val else { continue };
        for (hnum, hval) in walk(header)? {
            if hnum != 5 {
                continue;
            }
            let Val::Bytes(params) = hval else { continue };
            for (pnum, pval) in walk(params)? {
                match (pnum, pval) {
                    (1, Val::Fixed32(d)) => raw_duration = Some(d),
                    (10, Val::Fixed32(ts)) => time_scale = Some(ts),
                    _ => {}
                }
            }
        }
    }
    Some((raw_duration, time_scale))
}

/// 当前生产钳制规则（与 `perf_watcher.rs` 一致）：区间外回退 `1.0`。
fn production_duration(raw: Option<f32>, scale: Option<f32>) -> f64 {
    let Some(dur) = raw.filter(|v| v.is_finite() && *v > 0.0) else {
        return 60.0;
    };
    let s = scale
        .filter(|v| v.is_finite() && (0.25..=4.0).contains(v))
        .unwrap_or(1.0);
    let wall = f64::from(dur) / f64::from(s);
    if wall.is_finite() && wall > 0.0 {
        wall
    } else {
        60.0
    }
}

/// 旧钳制规则（收窄前）：区间外回退 `1.0`。
fn legacy_duration(raw: Option<f32>, scale: Option<f32>) -> f64 {
    let Some(dur) = raw.filter(|v| v.is_finite() && *v > 0.0) else {
        return 60.0;
    };
    let s = scale
        .filter(|v| v.is_finite() && (0.05..=20.0).contains(v))
        .unwrap_or(1.0);
    let wall = f64::from(dur) / f64::from(s);
    if wall.is_finite() && wall > 0.0 {
        wall
    } else {
        60.0
    }
}

fn rel_close(a: f64, b: f64) -> bool {
    let tol = 1e-6 * a.abs().max(b.abs()).max(1.0);
    (a - b).abs() <= tol
}

fn locate_perf_dir() -> Option<PathBuf> {
    let candidates = [
        std::env::var("KOVAAKS_PERF_DIR").ok().map(PathBuf::from),
        kovaaks_telemetry::collector::perf_watcher::detect_kovaaks_game_dir()
            .map(|d| d.join("performances")),
        Some(PathBuf::from(
            r"D:\STEAM\steamapps\common\FPSAimTrainer\FPSAimTrainer\performances",
        )),
    ];
    candidates.into_iter().flatten().find(|p| p.is_dir())
}

fn collect_perf_files(dir: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let Ok(rd) = fs::read_dir(dir) else {
        return out;
    };
    for entry in rd.flatten() {
        let path = entry.path();
        if path.is_dir() {
            out.extend(collect_perf_files(&path));
        } else if path
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("perf"))
        {
            out.push(path);
        }
    }
    out.sort();
    out
}

// ---------------------------------------------------------------------------
// 用例 1：普查 —— 真实语料的 time_scale 分布与「收窄是否误伤真实对局」
// ---------------------------------------------------------------------------

#[test]
fn probe_real_perf_corpus_time_scale_narrowing_impact() {
    let Some(dir) = locate_perf_dir() else {
        println!("[SKIP] 未找到 KovaaK's performances 目录，跳过真实语料普查");
        return;
    };
    let files = collect_perf_files(&dir);
    println!("[语料] 目录 = {}", dir.display());
    println!("[语料] .perf 份数 = {}", files.len());
    if files.is_empty() {
        println!("[SKIP] 目录内无 .perf，跳过");
        return;
    }

    let mut scale_hist: BTreeMap<String, usize> = BTreeMap::new();
    let mut decoded = 0usize;
    let mut cross_check_failed: Vec<String> = Vec::new();
    let mut narrowing_victims: Vec<String> = Vec::new();
    let mut parse_err = 0usize;

    for path in &files {
        let Ok(blob) = fs::read(path) else { continue };
        let Some((raw, scale)) = decode_duration_and_scale(&blob) else {
            continue;
        };
        decoded += 1;

        let key = match scale {
            None => "<absent>".to_string(),
            Some(s) if !s.is_finite() => "<non-finite>".to_string(),
            Some(s) => format!("{s:.4}"),
        };
        *scale_hist.entry(key).or_insert(0) += 1;

        // 交叉校验：测试解码器 + 当前生产规则 必须等于 生产公开入口输出
        match parse_perf_protobuf(path) {
            Ok(summary) => {
                let predicted = production_duration(raw, scale);
                if !rel_close(predicted, summary.duration_sec) {
                    cross_check_failed.push(format!(
                        "{} | 生产 duration_sec={} 测试推算={} raw={:?} scale={:?}",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        summary.duration_sec,
                        predicted,
                        raw,
                        scale
                    ));
                }
            }
            Err(e) => {
                parse_err += 1;
                println!("[生产解析失败] {} -> {e}", path.display());
            }
        }

        // 收窄误伤判定：新旧规则推算时长不一致，且 time_scale 有限且 > 0
        if let Some(s) = scale {
            if s.is_finite() && s > 0.0 {
                let new_d = production_duration(raw, scale);
                let old_d = legacy_duration(raw, scale);
                if !rel_close(new_d, old_d) {
                    narrowing_victims.push(format!(
                        "{} | time_scale={s} raw_duration={:?} | 旧规则时长={old_d:.3}s 新规则时长={new_d:.3}s（被静默回退 1.0）",
                        path.file_name().unwrap_or_default().to_string_lossy(),
                        raw
                    ));
                }
            }
        }
    }

    println!("[语料] 成功独立解码 = {decoded} / {}", files.len());
    println!("[语料] 生产解析报错份数 = {parse_err}");
    println!("[语料] time_scale 取值分布（值 -> 份数）：");
    for (k, v) in &scale_hist {
        println!("    {k:<14} {v}");
    }
    println!(
        "[语料] 被 time_scale 收窄（0.05..=20.0 → 0.25..=4.0）误伤的真实对局 = {}",
        narrowing_victims.len()
    );
    for v in &narrowing_victims {
        println!("    {v}");
    }

    assert!(
        cross_check_failed.is_empty(),
        "测试解码器与生产解析器不等价（本测试自身不可信，需先修正测试）：\n{}",
        cross_check_failed.join("\n")
    );

    assert!(
        narrowing_victims.is_empty(),
        "time_scale 钳制收窄误伤了 {} 份真实 .perf 对局：真实对局的权威时长被静默回退为 1.0\n{}",
        narrowing_victims.len(),
        narrowing_victims.join("\n")
    );
}
