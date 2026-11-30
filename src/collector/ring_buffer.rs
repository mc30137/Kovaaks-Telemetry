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
}

impl RoundHistory {
    fn append(&mut self, frame: &WorldFrameSnapshot) -> io::Result<()> {
        // 限制单局临时存储上限约 256 MiB，防止忘记结束对局时磁盘无限膨胀
        const MAX_SPOOL_BYTES: usize = 256 * 1024 * 1024;
        if self.count >= MAX_SPOOL_BYTES / std::mem::size_of::<WorldFrameSnapshot>() {
            return Err(io::Error::other("round history reached its storage limit"));
        }
        if self.file.is_none() {
            self.file = Some(BufWriter::new(crate::temp_util::anonymous_temp_file()?));
        }
        bincode::serialize_into(self.file.as_mut().unwrap(), frame).map_err(io::Error::other)?;
        self.count += 1;
        Ok(())
    }

    fn drain(self, out: &mut Vec<WorldFrameSnapshot>) -> io::Result<()> {
        if let Some(mut writer) = self.file {
            writer.flush()?;
            writer.seek(SeekFrom::Start(0))?;
            let mut reader = BufReader::new(writer.get_ref());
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
        self.history = Some(RoundHistory::default());
    }

    #[inline]
    pub fn push(&mut self, frame: WorldFrameSnapshot) {
        let write_idx = (self.head + self.len) % self.capacity;
        if self.len == self.capacity {
            if let Some(history) = &mut self.history {
                // 尚未开火的菜单/预览阶段正常滚动覆写，仅在开火后保留溢出历史
                if !history.failed && (frame.shots_fired_total > 0 || history.count > 0) {
                    if let Err(err) = history.append(&self.storage[write_idx]) {
                        eprintln!("Unable to spool round history: {err}");
                        history.failed = true;
                    }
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
            if let Some(f) = out.last_mut() {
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
}
