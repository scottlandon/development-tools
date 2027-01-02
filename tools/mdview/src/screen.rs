//! How large the terminal is.

use rustix::termios::tcgetwinsize;
use std::fs::File;
use std::io;

/// The terminal's width and height in cells, if there is a terminal and it says.
///
/// The terminal that started mdview is asked first, so that output piped into something else is
/// still laid out for the screen it ends up on, and then standard output. crossterm's own
/// `size()` asks the same two and then runs whichever `tput` is first on `PATH`, which is not
/// something to do on behalf of a document that may not be trusted, and no better a guess than
/// eighty columns.
///
/// Some pseudo-terminals report a size of zero, which is as good as not knowing it.
pub(crate) fn size() -> Option<(u16, u16)> {
    let asked = match File::open("/dev/tty") {
        Ok(tty) => tcgetwinsize(&tty),
        Err(_) => tcgetwinsize(io::stdout()),
    };
    let size = asked.ok()?;
    (size.ws_col > 0).then_some((size.ws_col, size.ws_row))
}
