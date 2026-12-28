//! Fixed-capacity ring buffer used for bounded traces and event logs.

use std::collections::VecDeque;

#[derive(Clone, Debug)]
pub struct RingBuffer<T> {
    items: VecDeque<T>,
    capacity: usize,
    /// Everything ever appended, whether or not it's still here.
    pub total_appended: u64,
}

impl<T> RingBuffer<T> {
    pub fn new(capacity: usize) -> Self {
        RingBuffer { items: VecDeque::new(), capacity: capacity.max(1), total_appended: 0 }
    }

    pub fn capacity(&self) -> usize {
        self.capacity
    }

    pub fn append(&mut self, item: T) {
        self.total_appended = self.total_appended.wrapping_add(1);
        if self.items.len() == self.capacity {
            self.items.pop_front();
        }
        self.items.push_back(item);
    }

    pub fn clear(&mut self) {
        self.items.clear();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    /// Elements oldest-first.
    pub fn iter(&self) -> impl DoubleEndedIterator<Item = &T> + ExactSizeIterator {
        self.items.iter()
    }

    /// The most recent `n` elements, oldest-first.
    pub fn last(&self, n: usize) -> impl Iterator<Item = &T> {
        self.items.iter().skip(self.items.len().saturating_sub(n))
    }
}

#[cfg(test)]
mod tests {
    use super::RingBuffer;

    #[test]
    fn keeps_the_latest() {
        let mut r = RingBuffer::new(3);
        for i in 0..5 {
            r.append(i);
        }
        assert_eq!(r.iter().copied().collect::<Vec<_>>(), [2, 3, 4]);
        assert_eq!(r.last(2).copied().collect::<Vec<_>>(), [3, 4]);
        assert_eq!((r.len(), r.total_appended), (3, 5));
    }
}
