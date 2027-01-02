//! What a person is told of the code a run makes as it goes: a port's compiler says it of the
//! programs it finds, and a console's devices of what they compile for the host ([`making`]). The
//! news goes through a channel to whatever shows it over the window, and nowhere while nothing
//! listens: who makes the code never waits for who shows it.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Mutex, PoisonError};

/// What a person is told of the code found.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum News {
    /// Some was found, and waits for the compiler or is with it until it is `Over`.
    Found,
    /// So many of the functions known of the program it is of are compiled, out of all: those the
    /// run had before count.
    Program { compiled: usize, all: usize },
    /// The compiler is done with one find: the run has its functions, or it had them all.
    Over,
    /// The compiler is done with one, which did not compile: the processor goes on running it.
    Failed,
}

/// Who hears of what the devices make, and the count of it since they listened: the things
/// made, and those set out to be made.
struct Heard {
    to: Sender<News>,
    made: usize,
    asked: usize,
}

impl Heard {
    fn tell(&self, news: News) {
        let _ = self.to.send(news);
    }

    fn begun(&mut self) {
        self.asked += 1;
        self.tell(News::Found);
        self.tell(News::Program { compiled: self.made, all: self.asked });
    }

    fn over(&mut self, made: bool) {
        // What was not made is asked for no longer, so the count is of what there is.
        if made {
            self.made += 1;
        } else {
            self.asked = self.asked.saturating_sub(1);
        }
        self.tell(News::Program { compiled: self.made, all: self.asked });
        self.tell(if made { News::Over } else { News::Failed });
    }
}

static LISTENED: AtomicBool = AtomicBool::new(false);
static HEARD: Mutex<Option<Heard>> = Mutex::new(None);

/// The news of what the devices make from here on. The one who asked last hears it.
pub fn listen() -> Receiver<News> {
    let (to, news) = channel();
    *HEARD.lock().unwrap_or_else(PoisonError::into_inner) = Some(Heard { to, made: 0, asked: 0 });
    LISTENED.store(true, Ordering::Relaxed);
    news
}

/// A thing a device is making for the host, from [`making`] until it is [`Making::over`].
#[must_use]
pub struct Making(bool);

/// A device starts to make something the run waits for: a shader, or what the host's graphics
/// processor compiles of one. Where nobody listens this is the read of a flag.
pub fn making() -> Making {
    let listened = LISTENED.load(Ordering::Relaxed);
    if listened {
        if let Some(heard) = &mut *HEARD.lock().unwrap_or_else(PoisonError::into_inner) {
            heard.begun();
        }
    }
    Making(listened)
}

impl Making {
    /// It is made, or it could not be.
    pub fn over(self, made: bool) {
        if self.0 {
            if let Some(heard) = &mut *HEARD.lock().unwrap_or_else(PoisonError::into_inner) {
                heard.over(made);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_thing_made_is_told_with_the_count_of_those_before_it() {
        let (to, news) = channel();
        let mut heard = Heard { to, made: 0, asked: 0 };
        heard.begun();
        assert_eq!(news.try_iter().collect::<Vec<_>>(), [News::Found, News::Program { compiled: 0, all: 1 }]);
        heard.over(true);
        assert_eq!(news.try_iter().collect::<Vec<_>>(), [News::Program { compiled: 1, all: 1 }, News::Over]);
        heard.begun();
        heard.over(false);
        let told: Vec<News> = news.try_iter().collect();
        assert_eq!(told[1..], [News::Program { compiled: 1, all: 2 }, News::Program { compiled: 1, all: 1 }, News::Failed]);
    }

    /// What a device makes while nobody listens is the read of a flag, and says nothing later.
    #[test]
    fn nothing_is_told_of_what_was_made_before_anyone_listened() {
        let before = making();
        assert!(!before.0, "no test listens");
        before.over(true);
        assert!(HEARD.lock().unwrap_or_else(PoisonError::into_inner).is_none());
    }
}
