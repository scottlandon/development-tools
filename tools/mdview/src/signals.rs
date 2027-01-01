//! The signals the pager answers to, so that none of them leaves the terminal in raw mode.

use rustix::process::{self, Signal};
use signal_hook::consts::{SIGCONT, SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::flag;
use signal_hook::iterator::Signals;
use signal_hook::low_level::emulate_default_handler;
use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::thread;
use std::time::Duration;

/// The signals that end the pager. SIGINT only comes from outside: in raw mode Ctrl-C is a key.
const ENDING: [i32; 4] = [SIGHUP, SIGINT, SIGQUIT, SIGTERM];

/// How long the pager has to put the terminal back and exit before it is killed anyway.
const GRACE: Duration = Duration::from_secs(2);

/// What has arrived since the pager started.
#[derive(Default)]
pub(crate) struct Received {
    /// The signal to end on, or 0.
    ending: Arc<AtomicUsize>,
    /// Whether the process was continued after being stopped.
    continued: Arc<AtomicBool>,
}

impl Received {
    /// Catches the signals from now until the process exits; there is no giving them back their
    /// default actions. So only the pager does this, and printing is left to die as usual.
    ///
    /// A signal that ends the pager is only noted, however often it is repeated: closing a
    /// terminal can send SIGHUP twice, and the second must not cut the restoring short. Should the
    /// pager be stuck, say writing to a terminal that takes no more, it is killed after [`GRACE`].
    pub(crate) fn listen() -> io::Result<Self> {
        let received = Received::default();
        for signal in ENDING {
            let number = usize::try_from(signal).map_err(io::Error::other)?;
            flag::register_usize(signal, Arc::clone(&received.ending), number)?;
        }
        flag::register(SIGCONT, Arc::clone(&received.continued))?;

        let mut signals = Signals::new(ENDING)?;
        thread::Builder::new().name("signals".to_string()).spawn(move || {
            if let Some(signal) = signals.forever().next() {
                thread::sleep(GRACE);
                // Failing would leave nothing else to try.
                let _ = emulate_default_handler(signal);
            }
        })?;
        Ok(received)
    }

    /// The signal that says to stop, if one has come.
    pub(crate) fn ending(&self) -> Option<i32> {
        let signal = self.ending.load(Ordering::SeqCst);
        i32::try_from(signal).ok().filter(|&signal| signal != 0)
    }

    /// Whether the process has been continued since this was last asked.
    pub(crate) fn take_continued(&self) -> bool {
        self.continued.swap(false, Ordering::SeqCst)
    }

    /// What catching `signal` would have noted.
    #[cfg(test)]
    pub(crate) fn note(&self, signal: i32) {
        if signal == SIGCONT {
            self.continued.store(true, Ordering::SeqCst);
        } else {
            self.ending
                .store(usize::try_from(signal).unwrap_or_default(), Ordering::SeqCst);
        }
    }
}

/// The exit status that says a process ended on `signal`, as a shell reports it.
pub(crate) fn exit_status(signal: i32) -> u8 {
    u8::try_from(signal.saturating_add(128)).unwrap_or(u8::MAX)
}

/// Stops the job, as Ctrl-Z would if raw mode did not make a key of it: the whole process group,
/// so that a pipeline or a script around mdview stops with it. Returns once continued, or at once
/// where there is no job control to continue it, as the signal is then ignored or discarded.
pub(crate) fn suspend() -> io::Result<()> {
    process::kill_current_process_group(Signal::TSTP)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_exit_status_is_128_more_than_the_signal() {
        for (signal, status) in [(SIGHUP, 129), (SIGINT, 130), (SIGQUIT, 131), (SIGTERM, 143)] {
            assert_eq!(exit_status(signal), status);
        }
    }

    #[test]
    fn nothing_has_been_received_to_begin_with() {
        let received = Received::default();
        assert_eq!(received.ending(), None);
        assert!(!received.take_continued());
        received.note(SIGCONT);
        assert!(received.take_continued());
        assert!(!received.take_continued());
    }
}
