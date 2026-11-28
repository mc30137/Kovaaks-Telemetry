use crate::types::WorldFrameSnapshot;

pub const DEFAULT_RING_CAPACITY: usize = 60_000; // 120s @ 500Hz

pub struct FrameRingBuffer {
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
            storage,
            capacity,
            head: 0,
            len: 0,
        }
    }

    #[inline]
    pub fn push(&mut self, frame: WorldFrameSnapshot) {
        let write_idx = (self.head + self.len) % self.capacity;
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
        self.head = 0;
        self.len = 0;
    }

    /// Export all frames in chronological order and clear the ring buffer immediately.
    pub fn drain_to_vec(&mut self) -> Vec<WorldFrameSnapshot> {
        let mut out = Vec::with_capacity(self.len);
        for i in 0..self.len {
            let idx = (self.head + i) % self.capacity;
            out.push(self.storage[idx]);
        }
        self.clear();
        out
    }
}
