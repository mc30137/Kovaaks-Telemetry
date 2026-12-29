use crate::types::WorldFrameSnapshot;
use std::fs::File;
use std::io::{self, BufReader, BufWriter, Seek, SeekFrom, Write};

/// 实机采集启用「已开火回合历史保留」：被环形缓冲覆盖的早期帧溢写到私有临时文件，
/// 避免长暂停或超过 60,000 帧（120s）的连续挑战丢失开局。诊断滑窗保持原覆盖行为。
#[derive(Default)]
struct RoundHistory {
    file: Option<BufWriter<File>>,
    count: usize,
    failed: bool,
    started: bool,
}

impl RoundHistory {
    fn append(&mut self, frame: &WorldFrameSnapshot) -> io::Result<()> {
        // 限制单局临时存储上限约 256 MiB，防止忘记结束对局时磁盘无限膨胀
        const MAX_SPOOL_BYTES: usize = 256 * 1024 * 1024;
        if self.count >= MAX_SPOOL_BYTES / std::mem::size_of::<WorldFrameSnapshot>() {
            return Err(io::Error::other("round history reached its storage limit"));
        }
        if self.file.is_none() {
            // 64 KiB 块缓冲：把逐帧 8 KiB 默认缓冲产生的系统调用放大压下去，
            // 减少 `drain` 时 240,000+ 次反序列化读盘对 500Hz 采样线程的 I/O 拖累。
            self.file = Some(BufWriter::with_capacity(
                64 * 1024,
                crate::temp_util::anonymous_temp_file()?,
            ));
        }
        bincode::serialize_into(self.file.as_mut().unwrap(), frame).map_err(io::Error::other)?;
        self.count += 1;
        Ok(())
    }

    fn drain(self, out: &mut Vec<WorldFrameSnapshot>) -> io::Result<()> {
        if let Some(mut writer) = self.file {
            writer.flush()?;
            writer.seek(SeekFrom::Start(0))?;
            let mut reader = BufReader::with_capacity(64 * 1024, writer.get_ref());
            for _ in 0..self.count {
                out.push(bincode::deserialize_from(&mut reader).map_err(io::Error::other)?);
            }
        }
        Ok(())
    }
}

pub const DEFAULT_RING_CAPACITY: usize = 60_000; // 120s @ 500Hz

pub struct FrameRingBuffer {
    history: Option<RoundHistory>,
    storage: Vec<WorldFrameSnapshot>,
    capacity: usize,
    head: usize,
    len: usize,
}

impl FrameRingBuffer {
    /// 容量为零时禁用采集，push 不保留帧，也不创建溢写文件。
    pub fn with_capacity(capacity: usize) -> Self {
        let mut storage = Vec::with_capacity(capacity);
        storage.resize(capacity, WorldFrameSnapshot::default());
        Self {
            history: None,
            storage,
            capacity,
            head: 0,
            len: 0,
        }
    }

    /// 启用已开火回合的溢出临时文件保留（用于 500Hz 实机采集主循环）
    pub fn retain_started_rounds(&mut self) {
        self.history.get_or_insert_with(RoundHistory::default);
    }

    #[inline]
    pub fn push(&mut self, frame: WorldFrameSnapshot) {
        if self.capacity == 0 {
            return;
        }
        let write_idx = (self.head + self.len) % self.capacity;
        if let Some(history) = &mut self.history {
            // 首次溢出可能正好遇到重置确认窗。开火状态保持到 drain / clear。
            history.started |= frame.shots_fired_total > 0;
            if self.len == self.capacity && history.started && !history.failed {
                if let Err(err) = history.append(&self.storage[write_idx]) {
                    eprintln!("Unable to spool round history: {err}");
                    history.failed = true;
                }
            }
        }
        self.storage[write_idx] = frame;
        if self.len < self.capacity {
            self.len += 1;
        } else {
            self.head = (self.head + 1) % self.capacity;
        }
    }

    #[inline]
    pub fn len(&self) -> usize {
        self.len
    }

    #[inline]
    pub fn is_empty(&self) -> bool {
        self.len == 0
    }

    #[inline]
    pub fn clear(&mut self) {
        if self.history.is_some() {
            self.history = Some(RoundHistory::default());
        }
        self.head = 0;
        self.len = 0;
    }

    /// Export all frames in chronological order and clear the ring buffer immediately.
    pub fn drain_to_vec(&mut self) -> Vec<WorldFrameSnapshot> {
        let mut out = Vec::new();
        let mut missing = false;
        if let Some(history) = self.history.as_mut().map(std::mem::take) {
            missing = history.failed;
            out.reserve(self.len + history.count);
            if let Err(err) = history.drain(&mut out) {
                eprintln!("Unable to read round history: {err}");
                missing = true;
            }
        }
        out.reserve(self.len);
        for i in 0..self.len {
            let idx = (self.head + i) % self.capacity;
            out.push(self.storage[idx]);
        }
        if missing {
            // 溢写丢的是最早被环形缓冲淘汰的头部帧；而 `out` 的末尾可能已混入
            // CounterDropGuard 确认窗内（reset 之后）的下一回合开局帧。
            // 因此缺帧只能标在首帧上：`split_frames_at_reset` 会把首帧留在 completed（上一局），
            // 不会把 `capture_gap` 带回下一回合造成无辜污染。
            if let Some(f) = out.first_mut() {
                f.capture_gap = true;
            }
        }
        self.clear();
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::collector::perf_watcher::split_frames_at_reset;

    #[test]
    fn live_capacity_keeps_opening_of_a_125_second_round_at_500hz() {
        let mut ring = FrameRingBuffer::with_capacity(DEFAULT_RING_CAPACITY);
        ring.retain_started_rounds();
        for i in 0..62_500 {
            ring.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                shots_fired_total: i / 500,
                ..Default::default()
            });
        }
        let frames = ring.drain_to_vec();
        assert_eq!(frames.len(), 62_500);
        assert_eq!(frames[0].timestamp_ms, 0.0);
        assert_eq!(frames[62_499].shots_fired_total, 124);
    }

    #[test]
    fn long_pause_and_long_continuous_round_preserve_shot_transitions() {
        for paused in [true, false] {
            let mut ring = FrameRingBuffer::with_capacity(8);
            ring.retain_started_rounds();
            for i in 0..200 {
                let shots = if paused {
                    (i >= 2) as u32 + (i >= 197) as u32
                } else {
                    i / 2
                };
                ring.push(WorldFrameSnapshot {
                    timestamp_ms: i as f64 * 2000.0,
                    shots_fired_total: shots,
                    ..Default::default()
                });
            }
            let frames = ring.drain_to_vec();
            assert_eq!(frames.len(), 200);
            assert_eq!(frames[2].shots_fired_total, 1);
            assert_eq!(frames[199].shots_fired_total, if paused { 2 } else { 99 });
            assert!(ring.drain_to_vec().is_empty());
        }
    }

    /// 溢写失败（临时文件写满 / 读盘错误）时必须把 `capture_gap` 标在**首帧**：
    /// 溢出丢的是最早的头部帧，且 `out` 末尾可能已含 CounterDropGuard 确认窗内的
    /// 下一回合开局帧；若标在末帧，`split_frames_at_reset` 会把缺帧标志带进新回合。
    #[test]
    fn spool_failure_marks_first_frame_so_next_round_stays_clean() {
        let mut ring = FrameRingBuffer::with_capacity(4);
        ring.retain_started_rounds();
        // Round 1 前 8 帧：开火数递增，溢出部分（最早的 4 帧）写入临时文件
        for i in 0..8 {
            ring.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                shots_fired_total: i as u32 + 1,
                ..Default::default()
            });
        }
        // 模拟后续溢写失败：`append` 全部走 `history.failed` 分支
        ring.history.as_mut().unwrap().failed = true;
        // Round 2 确认窗内的 4 帧（计数器已归零，时间戳 >= reset 时刻 16ms）
        for i in 8..12 {
            ring.push(WorldFrameSnapshot {
                timestamp_ms: i as f64 * 2.0,
                shots_fired_total: 0,
                ..Default::default()
            });
        }

        let frames = ring.drain_to_vec();
        assert_eq!(frames.len(), 8);
        assert_eq!(frames[0].timestamp_ms, 0.0, "首帧应是溢写文件里最早的头部帧");
        assert!(frames[0].capture_gap, "缺帧必须标在上一回合的首帧");
        assert!(
            !frames.last().unwrap().capture_gap,
            "末帧属于下一回合开局，不能被污染"
        );
        assert_eq!(frames.iter().filter(|f| f.capture_gap).count(), 1);

        // 按 reset 时刻切分：缺帧标志必须 100% 留在 completed（上一局）
        let (completed, next_round) = split_frames_at_reset(frames, 16.0);
        assert_eq!(completed.len(), 4);
        assert!(completed.iter().any(|f| f.capture_gap));
        assert!(
            next_round.iter().all(|f| !f.capture_gap),
            "新回合不得继承上一回合的溢写缺帧标志"
        );
    }
}
