use std::sync::{Arc, Mutex};

struct FramePoolInner {
    free: Vec<Vec<u8>>,
    allocated: usize,
}

pub struct FramePool {
    len: usize,
    max_buffers: usize,
    inner: Mutex<FramePoolInner>,
}

impl FramePool {
    pub fn new(len: usize, max_buffers: usize) -> Arc<Self> {
        Arc::new(Self {
            len,
            max_buffers: max_buffers.max(1),
            inner: Mutex::new(FramePoolInner {
                free: Vec::new(),
                allocated: 0,
            }),
        })
    }

    pub fn take_buffer(&self) -> Option<Vec<u8>> {
        let mut inner = self.inner.lock().unwrap();
        if let Some(mut buf) = inner.free.pop() {
            if buf.len() != self.len {
                buf.resize(self.len, 0);
            }
            return Some(buf);
        }
        if inner.allocated < self.max_buffers {
            inner.allocated += 1;
            drop(inner);
            return Some(vec![0u8; self.len]);
        }
        None
    }

    fn give(&self, buf: Vec<u8>) {
        let mut inner = self.inner.lock().unwrap();
        if inner.free.len() < self.max_buffers {
            inner.free.push(buf);
        }
    }

    pub fn wrap(self: &Arc<Self>, data: Vec<u8>) -> Arc<VideoFrame> {
        Arc::new(VideoFrame {
            data,
            pool: Some(Arc::clone(self)),
        })
    }
}

pub struct VideoFrame {
    data: Vec<u8>,
    pool: Option<Arc<FramePool>>,
}

impl VideoFrame {
    #[cfg(test)]
    pub fn new(data: Vec<u8>) -> Arc<Self> {
        Arc::new(Self { data, pool: None })
    }

    pub fn data(&self) -> &[u8] {
        &self.data
    }
}

impl Drop for VideoFrame {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            let data = std::mem::take(&mut self.data);
            pool.give(data);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pool_reuses_buffers_and_caps_allocations() {
        let pool = FramePool::new(16, 2);
        let a = pool.take_buffer().unwrap();
        let b = pool.take_buffer().unwrap();
        assert!(pool.take_buffer().is_none());
        assert!(a.capacity() >= 16);
        assert_eq!(b.len(), 16);
        let frame = pool.wrap(a);
        let ptr = frame.data().as_ptr();
        drop(frame);
        let reused = pool.take_buffer().unwrap();
        assert_eq!(reused.as_ptr(), ptr);
        assert_eq!(reused.len(), 16);
        drop(pool.wrap(b));
        drop(pool.wrap(reused));
        assert!(pool.take_buffer().is_some());
        assert!(pool.take_buffer().is_some());
        assert!(pool.take_buffer().is_none());
    }
}
