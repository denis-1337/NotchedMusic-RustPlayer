// SPDX-License-Identifier: Apache-2.0
//! Lock-free single-producer / single-consumer ring buffer of interleaved
//! `f32` frames.
//!
//! The consumer is the audio callback: it must never block and never allocate.
//! The producer is the playback thread: it decodes ahead and simply gets told
//! how much room there is.  Positions are monotonically increasing frame
//! counters, so "empty" and "full" are unambiguous without a separate count.

use std::cell::UnsafeCell;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Shared internals of one ring.
struct Inner {
    /// `capacity * nch` samples.
    buf: UnsafeCell<Vec<f32>>,
    /// Capacity in frames.
    cap: usize,
    nch: usize,
    /// Frames written since creation (monotonic).
    w: AtomicUsize,
    /// Frames read since creation (monotonic).
    r: AtomicUsize,
    /// Set by the producer when there is nothing more to come (end of file or
    /// stopped) — the consumer then reports underruns as "finished", not as
    /// dropouts.
    closed: AtomicBool,
}

// SAFETY: the ring is single-producer/single-consumer.  The producer only
// touches samples in `[r, w)` after publishing `w` with Release, and the
// consumer only reads that region after acquiring `w`.  Likewise the consumer
// publishes `r` with Release before the producer overwrites those samples.
// That is the classical SPSC argument, so sharing `Inner` between exactly one
// producer thread and one consumer thread is sound.
unsafe impl Send for Inner {}
unsafe impl Sync for Inner {}

/// Producer half, used by the playback thread.
pub struct Writer {
    inner: Arc<Inner>,
    pos: usize,
}

/// Consumer half, used by the audio callback.
pub struct Reader {
    inner: Arc<Inner>,
    pos: usize,
}

/// Create a ring of `capacity_frames` frames with `nch` channels.
pub fn ring(capacity_frames: usize, nch: usize) -> (Writer, Reader) {
    let nch = nch.max(1);
    let cap = capacity_frames.max(64);
    let inner = Arc::new(Inner {
        buf: UnsafeCell::new(vec![0.0; cap * nch]),
        cap,
        nch,
        w: AtomicUsize::new(0),
        r: AtomicUsize::new(0),
        closed: AtomicBool::new(false),
    });
    (
        Writer {
            inner: Arc::clone(&inner),
            pos: 0,
        },
        Reader { inner, pos: 0 },
    )
}

impl Writer {
    pub fn capacity(&self) -> usize {
        self.inner.cap
    }

    pub fn channels(&self) -> usize {
        self.inner.nch
    }

    /// Frames that fit right now.
    pub fn free(&self) -> usize {
        let r = self.inner.r.load(Ordering::Acquire);
        self.inner.cap - (self.pos - r)
    }

    /// Frames waiting in the ring, without needing the consumer's handle.
    /// Reading this is lock-free and cheap, which is why the level bar and the
    /// status line use it instead of going through the audio mutex.
    pub fn used(&self) -> usize {
        self.inner.cap - self.free()
    }

    pub fn close(&self) {
        self.inner.closed.store(true, Ordering::Release);
    }

    pub fn reopen(&self) {
        self.inner.closed.store(false, Ordering::Release);
    }

    /// Append up to `max_frames` frames from `data`; returns frames written.
    /// Never blocks, never overwrites unread data.
    pub fn write(&mut self, data: &[f32], max_frames: usize) -> usize {
        let nch = self.inner.nch;
        let want = (data.len() / nch).min(max_frames);
        let want = want.min(self.free());
        if want == 0 {
            return 0;
        }
        let cap = self.inner.cap;
        let base = self.inner.buf.get();
        // SAFETY: only this producer writes, and only into `[pos, pos+want)`
        // which the consumer has already left (guaranteed by `free()`).
        let buf = unsafe { &mut *base };
        let mut start = self.pos % cap;
        let mut left = want;
        let mut src = 0usize;
        while left > 0 {
            if start + left > cap {
                let take = cap - start;
                buf[start * nch..cap * nch].copy_from_slice(&data[src * nch..(src + take) * nch]);
                left -= take;
                src += take;
                start = 0;
            } else {
                buf[start * nch..(start + left) * nch]
                    .copy_from_slice(&data[src * nch..(src + left) * nch]);
                left = 0;
            }
        }
        self.pos += want;
        self.inner.w.store(self.pos, Ordering::Release);
        want
    }
}

impl Reader {
    pub fn channels(&self) -> usize {
        self.inner.nch
    }

    pub fn capacity(&self) -> usize {
        self.inner.cap
    }

    /// Frames ready to be read.
    pub fn available(&self) -> usize {
        let w = self.inner.w.load(Ordering::Acquire);
        w - self.pos
    }

    /// How much the producer has ahead of the consumer, independent of this
    /// handle's own position: a spare `Reader` can watch the fill level.
    pub fn buffered(&self) -> usize {
        let w = self.inner.w.load(Ordering::Acquire);
        let r = self.inner.r.load(Ordering::Acquire);
        w.saturating_sub(r)
    }

    /// A second handle onto the same ring, for asking [`Reader::buffered`]
    /// without the audio mutex.  It must never call [`Reader::read`]: the ring
    /// has exactly one consumer, and that is the audio callback.
    pub fn watcher(&self) -> Reader {
        Reader {
            inner: Arc::clone(&self.inner),
            pos: self.pos,
        }
    }

    pub fn is_closed(&self) -> bool {
        self.inner.closed.load(Ordering::Acquire)
    }

    /// Drop everything that is buffered (used on seek / track change).
    pub fn clear(&mut self) {
        self.pos = self.inner.w.load(Ordering::Acquire);
        self.inner.r.store(self.pos, Ordering::Release);
    }

    /// Also reset the producer's view — call when the producer is idle.
    pub fn clear_both(&mut self) {
        let w = self.inner.w.load(Ordering::Acquire);
        self.pos = w;
        self.inner.r.store(w, Ordering::Release);
    }

    /// Read up to `want` frames into `out` (which must hold `want * nch`
    /// samples); returns the number of frames actually read.  Missing frames
    /// are *not* zero-filled here — the caller decides (silence on underrun).
    pub fn read(&mut self, out: &mut [f32], want: usize) -> usize {
        let nch = self.inner.nch;
        let have = self.available().min(want).min(out.len() / nch);
        if have == 0 {
            return 0;
        }
        let cap = self.inner.cap;
        let base = self.inner.buf.get();
        // SAFETY: only this consumer reads, and only samples in `[pos, pos+have)`
        // which the producer has published.
        let buf = unsafe { &*base };
        let mut start = self.pos % cap;
        let mut left = have;
        let mut dst = 0usize;
        while left > 0 {
            if start + left > cap {
                let take = cap - start;
                out[dst * nch..(dst + take) * nch].copy_from_slice(&buf[start * nch..cap * nch]);
                left -= take;
                dst += take;
                start = 0;
            } else {
                out[dst * nch..(dst + left) * nch]
                    .copy_from_slice(&buf[start * nch..(start + left) * nch]);
                left = 0;
            }
        }
        self.pos += have;
        self.inner.r.store(self.pos, Ordering::Release);
        have
    }
}
