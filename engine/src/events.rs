//! The queue of timed battle events (`BattleArena.pending` in `battle_runtime.py`).
//!
//! The Python server keeps `(due, order, callback, args)` tuples in a list and uses
//! `heapq`. Skills also read that list directly, and some remove events and call
//! `heapq.heapify`. Thus the position of each event in the list is visible to gameplay
//! code. This queue uses the algorithms of `heapq`, so that the positions are the same.

/// One timed event. `order` is the serial number of the event and is never equal for
/// two events of one arena.
#[derive(Clone, Debug, PartialEq)]
pub struct Event<T> {
    pub due: f64,
    pub order: u64,
    pub payload: T,
}

impl<T> Event<T> {
    /// The comparison of the Python tuples `(due, order, ...)`.
    fn before(&self, other: &Self) -> bool {
        if self.due != other.due {
            self.due < other.due
        } else {
            self.order < other.order
        }
    }
}

#[derive(Clone, Debug)]
pub struct EventQueue<T> {
    heap: Vec<Event<T>>,
}

impl<T> Default for EventQueue<T> {
    fn default() -> Self {
        EventQueue { heap: Vec::new() }
    }
}

impl<T> EventQueue<T> {
    pub fn new() -> Self {
        Self::default()
    }

    /// `heapq.heapify(events)`.
    pub fn from_events(events: Vec<Event<T>>) -> Self {
        let mut queue = EventQueue { heap: events };
        queue.heapify();
        queue
    }

    pub fn len(&self) -> usize {
        self.heap.len()
    }

    pub fn is_empty(&self) -> bool {
        self.heap.is_empty()
    }

    /// The next event, which is the first item of the Python list.
    pub fn peek(&self) -> Option<&Event<T>> {
        self.heap.first()
    }

    /// The events in the order of the Python list.
    pub fn events(&self) -> &[Event<T>] {
        &self.heap
    }

    /// `heapq.heappush`.
    pub fn push(&mut self, due: f64, order: u64, payload: T) {
        self.heap.push(Event { due, order, payload });
        self.sift_down(0, self.heap.len() - 1);
    }

    /// `heapq.heappop`.
    pub fn pop(&mut self) -> Option<Event<T>> {
        let last = self.heap.pop()?;
        if self.heap.is_empty() {
            return Some(last);
        }
        let first = std::mem::replace(&mut self.heap[0], last);
        self.sift_up(0);
        Some(first)
    }

    /// Keeps the events for which `keep` is true, then does `heapq.heapify`. This is
    /// the Python pattern `pending = [e for e in pending if keep(e)]; heapify(pending)`.
    pub fn retain(&mut self, mut keep: impl FnMut(&Event<T>) -> bool) {
        self.heap.retain(|event| keep(event));
        self.heapify();
    }

    pub fn clear(&mut self) {
        self.heap.clear();
    }

    /// The events in the order in which `pop` gives them (`sorted(pending)`).
    pub fn sorted(&self) -> Vec<&Event<T>> {
        let mut events: Vec<&Event<T>> = self.heap.iter().collect();
        events.sort_by(|a, b| {
            if a.before(b) {
                std::cmp::Ordering::Less
            } else if b.before(a) {
                std::cmp::Ordering::Greater
            } else {
                std::cmp::Ordering::Equal
            }
        });
        events
    }

    fn heapify(&mut self) {
        for position in (0..self.heap.len() / 2).rev() {
            self.sift_up(position);
        }
    }

    /// `heapq._siftdown`: moves the item at `position` toward the root.
    fn sift_down(&mut self, start: usize, mut position: usize) {
        while position > start {
            let parent = (position - 1) >> 1;
            if !self.heap[position].before(&self.heap[parent]) {
                break;
            }
            self.heap.swap(position, parent);
            position = parent;
        }
    }

    /// `heapq._siftup`: moves the smaller child up until a leaf is free, puts the item
    /// there, then moves it toward the root.
    fn sift_up(&mut self, start: usize) {
        let end = self.heap.len();
        let mut position = start;
        let mut child = 2 * position + 1;
        while child < end {
            let right = child + 1;
            if right < end && !self.heap[child].before(&self.heap[right]) {
                child = right;
            }
            self.heap.swap(position, child);
            position = child;
            child = 2 * position + 1;
        }
        self.sift_down(start, position);
    }
}

#[cfg(feature = "python")]
pub mod py {
    use super::Event;
    use pyo3::prelude::*;

    type Item = (f64, u64, Py<PyAny>);

    /// An event queue with Python payloads, for the checks.
    #[pyclass(name = "EventQueue", module = "bb_engine")]
    pub struct PyEventQueue {
        inner: super::EventQueue<Py<PyAny>>,
    }

    fn item(py: Python<'_>, event: &Event<Py<PyAny>>) -> Item {
        (event.due, event.order, event.payload.clone_ref(py))
    }

    #[pymethods]
    impl PyEventQueue {
        #[new]
        #[pyo3(signature = (events=None))]
        fn new(events: Option<Vec<Item>>) -> Self {
            let events = events
                .unwrap_or_default()
                .into_iter()
                .map(|(due, order, payload)| Event { due, order, payload })
                .collect();
            PyEventQueue {
                inner: super::EventQueue::from_events(events),
            }
        }

        fn __len__(&self) -> usize {
            self.inner.len()
        }

        fn push(&mut self, due: f64, order: u64, payload: Py<PyAny>) {
            self.inner.push(due, order, payload);
        }

        fn pop(&mut self) -> Option<Item> {
            self.inner.pop().map(|event| (event.due, event.order, event.payload))
        }

        fn peek(&self, py: Python<'_>) -> Option<Item> {
            self.inner.peek().map(|event| item(py, event))
        }

        /// The events in the order of the Python list.
        fn events(&self, py: Python<'_>) -> Vec<Item> {
            self.inner.events().iter().map(|event| item(py, event)).collect()
        }

        fn sorted(&self, py: Python<'_>) -> Vec<Item> {
            self.inner.sorted().into_iter().map(|event| item(py, event)).collect()
        }

        /// Keeps the events whose order number is in `orders`, then heapifies.
        fn retain_orders(&mut self, orders: std::collections::HashSet<u64>) {
            self.inner.retain(|event| orders.contains(&event.order));
        }

        fn clear(&mut self) {
            self.inner.clear();
        }
    }

    pub fn register(m: &Bound<'_, PyModule>) -> PyResult<()> {
        m.add_class::<PyEventQueue>()
    }
}
