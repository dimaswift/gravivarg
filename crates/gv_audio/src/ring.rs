//! Lock-free single-producer/single-consumer ring buffer (main thread ⇄ audio thread).
//!
//! Bounded, allocation-free after creation, wait-free `push`/`pop`. Ownership enforces the
//! SPSC contract: [`Producer`] and [`Consumer`] are not `Clone` and take `&mut self`.
use std::{
    cell::UnsafeCell,
    mem::MaybeUninit,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

struct Ring<T> {
    slots: Box<[UnsafeCell<MaybeUninit<T>>]>,
    mask: usize,
    /// Next slot to read (owned by the consumer).
    head: AtomicUsize,
    /// Next slot to write (owned by the producer).
    tail: AtomicUsize,
}

// SAFETY: slots are only accessed by one producer (writes at tail) and one consumer (reads at
// head); the acquire/release pairs on head/tail order those accesses. T moves across threads.
unsafe impl<T: Send> Send for Ring<T> {}
unsafe impl<T: Send> Sync for Ring<T> {}

impl<T> Drop for Ring<T> {
    fn drop(&mut self) {
        let mut h = *self.head.get_mut();
        let t = *self.tail.get_mut();
        while h != t {
            // SAFETY: slots in [head, tail) are initialized and not yet consumed.
            unsafe { (*self.slots[h & self.mask].get()).assume_init_drop() };
            h = h.wrapping_add(1);
        }
    }
}

/// Sending end. `push` never blocks or allocates.
pub struct Producer<T> {
    ring: Arc<Ring<T>>,
}
/// Receiving end. `pop` never blocks or allocates.
pub struct Consumer<T> {
    ring: Arc<Ring<T>>,
}

/// A ring holding up to `capacity` items (rounded up to a power of two, min 2).
pub fn spsc<T: Send>(capacity: usize) -> (Producer<T>, Consumer<T>) {
    let cap = capacity.max(2).next_power_of_two();
    let slots = (0..cap).map(|_| UnsafeCell::new(MaybeUninit::uninit())).collect::<Vec<_>>().into_boxed_slice();
    let ring = Arc::new(Ring { slots, mask: cap - 1, head: AtomicUsize::new(0), tail: AtomicUsize::new(0) });
    (Producer { ring: ring.clone() }, Consumer { ring })
}

impl<T> Producer<T> {
    /// Enqueue `v`, or give it back if the ring is full.
    pub fn push(&mut self, v: T) -> Result<(), T> {
        let r = &*self.ring;
        let t = r.tail.load(Ordering::Relaxed);
        let h = r.head.load(Ordering::Acquire);
        if t.wrapping_sub(h) > r.mask {
            return Err(v);
        }
        // SAFETY: slot t is free (not between head and tail) and only the producer writes it.
        unsafe { (*r.slots[t & r.mask].get()).write(v) };
        r.tail.store(t.wrapping_add(1), Ordering::Release);
        Ok(())
    }
    /// Items currently queued (approximate while the consumer runs).
    pub fn len(&self) -> usize {
        let r = &*self.ring;
        r.tail.load(Ordering::Relaxed).wrapping_sub(r.head.load(Ordering::Acquire))
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn capacity(&self) -> usize {
        self.ring.mask + 1
    }
}

impl<T> Consumer<T> {
    /// Dequeue the oldest item.
    pub fn pop(&mut self) -> Option<T> {
        let r = &*self.ring;
        let h = r.head.load(Ordering::Relaxed);
        let t = r.tail.load(Ordering::Acquire);
        if h == t {
            return None;
        }
        // SAFETY: slot h was initialized by the producer (h < tail) and only the consumer reads it.
        let v = unsafe { (*r.slots[h & r.mask].get()).assume_init_read() };
        r.head.store(h.wrapping_add(1), Ordering::Release);
        Some(v)
    }
    pub fn len(&self) -> usize {
        let r = &*self.ring;
        r.tail.load(Ordering::Acquire).wrapping_sub(r.head.load(Ordering::Relaxed))
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fifo_and_full() {
        let (mut p, mut c) = spsc::<u32>(3);
        assert_eq!(p.capacity(), 4);
        for i in 0..4 {
            p.push(i).unwrap();
        }
        assert_eq!(p.push(9), Err(9));
        assert_eq!(c.len(), 4);
        assert_eq!(c.pop(), Some(0));
        p.push(4).unwrap();
        let v: Vec<u32> = std::iter::from_fn(|| c.pop()).collect();
        assert_eq!(v, vec![1, 2, 3, 4]);
        assert!(c.is_empty());
    }

    #[test]
    fn drops_unconsumed_items() {
        let a = Arc::new(());
        {
            let (mut p, _c) = spsc::<Arc<()>>(8);
            p.push(a.clone()).unwrap();
            p.push(a.clone()).unwrap();
            assert_eq!(Arc::strong_count(&a), 3);
        }
        assert_eq!(Arc::strong_count(&a), 1);
    }

    #[cfg(not(target_os = "emscripten"))] // no threads in single-threaded wasm
    #[test]
    fn cross_thread_order_preserved() {
        let (mut p, mut c) = spsc::<u64>(64);
        let n = 200_000u64;
        let t = std::thread::spawn(move || {
            let mut next = 0;
            while next < n {
                if let Some(v) = c.pop() {
                    assert_eq!(v, next);
                    next += 1;
                } else {
                    std::hint::spin_loop();
                }
            }
        });
        let mut i = 0;
        while i < n {
            if p.push(i).is_ok() {
                i += 1;
            } else {
                std::hint::spin_loop();
            }
        }
        t.join().unwrap();
    }
}
