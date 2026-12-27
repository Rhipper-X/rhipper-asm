//! The thread that draws while the console runs on. It has the queues of primitives one after the
//! other, in the order they were given; whoever needs the local memory as it is after them waits.

use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use super::draw::{Memory, Pages, Queue};
use super::meters;
use crate::meter;

/// The queues that may be on their way at once: a console that is this far ahead waits.
const MOST: usize = 8;

/// A queue drawn, empty again, with the pixels and the nanoseconds that took.
type Done = (Queue, u64, u64);

struct Thread {
    give: Sender<Queue>,
    /// Never locked: it is there for others to look at the synthesizer from their threads.
    done: Mutex<Receiver<Done>>,
}

impl Thread {
    fn done(&mut self) -> &Receiver<Done> {
        self.done.get_mut().unwrap_or_else(PoisonError::into_inner)
    }
}

#[derive(Default)]
pub(super) struct Beside {
    thread: Option<Thread>,
    /// How many are on their way, and the pages they read or write.
    flying: usize,
    pages: Pages,
    /// Room of queues that are done.
    room: Vec<Queue>,
    /// The pixels drawn since they were last asked for.
    drawn: u64,
}

impl Beside {
    /// Has the thread draw `queue`, and leaves an empty one in its place.
    pub(super) fn give(&mut self, queue: &mut Queue, memory: &Arc<Memory>) {
        while let Some(done) = self.thread.as_mut().and_then(|thread| thread.done().try_recv().ok()) {
            self.take(done);
        }
        if self.flying >= MOST {
            self.wait();
        }
        let thread = self.thread.get_or_insert_with(|| start(memory.clone()));
        self.pages.join(&queue.pending);
        let queue = std::mem::replace(queue, self.room.pop().unwrap_or_default());
        self.flying += 1;
        assert!(thread.give.send(queue).is_ok(), "the thread that draws is gone");
    }

    /// Whether a queue on its way has to do with some of `pages`.
    pub(super) fn meets(&self, pages: &Pages) -> bool {
        self.flying > 0 && self.pages.meets(pages)
    }

    #[cfg(test)]
    fn holds(&self, page: usize) -> bool {
        self.flying > 0 && self.pages.holds(page)
    }

    pub(super) fn is_done(&self) -> bool {
        self.flying == 0
    }

    /// Waits until all of them are drawn.
    pub(super) fn settle(&mut self) {
        while self.flying > 0 {
            self.wait();
        }
    }

    /// The pixels drawn since the last call.
    pub(super) fn drawn(&mut self) -> u64 {
        std::mem::take(&mut self.drawn)
    }

    fn wait(&mut self) {
        let done = self.thread.as_mut().and_then(|thread| thread.done().recv().ok());
        self.take(done.expect("the thread that draws is there while a queue is on its way"));
    }

    fn take(&mut self, (queue, drawn, nanos): Done) {
        self.flying -= 1;
        if self.flying == 0 {
            self.pages = Pages::default();
        }
        self.room.push(queue);
        self.drawn += drawn;
        meter::add(meters::BESIDE_NANOS, nanos);
    }
}

fn start(memory: Arc<Memory>) -> Thread {
    let (give, queues) = channel::<Queue>();
    let (back, done) = channel();
    let work = move || {
        crate::thread::ahead();
        // The console's end of the channel closes with it.
        while let Ok(mut queue) = queues.recv() {
            let begun = Instant::now();
            let drawn = queue.flush(&memory);
            if back.send((queue, drawn, begun.elapsed().as_nanos() as u64)).is_err() {
                return;
            }
        }
    };
    std::thread::Builder::new().name("gs".into()).spawn(work).expect("a thread to draw with");
    Thread { give, done: Mutex::new(done) }
}

#[cfg(test)]
mod tests {
    use super::super::draw::PAGE;
    use super::*;

    #[test]
    fn what_was_given_is_done_once_it_settles() {
        let memory = Arc::new(Memory::new());
        let mut beside = Beside::default();
        for page in 0..3 * MOST {
            let mut queue = Queue::default();
            queue.pending.add(page);
            beside.give(&mut queue, &memory);
            assert!(beside.holds(page) && !queue.pending.holds(page), "its pages are on their way");
        }
        beside.settle();
        assert!(beside.is_done() && !beside.holds(MEMORY_PAGES - 1) && !beside.holds(0));
    }

    const MEMORY_PAGES: usize = super::super::draw::MEMORY / PAGE;
}
