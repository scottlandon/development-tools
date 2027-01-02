//! Where the markdown comes from: files named on the command line, or standard input. Files are only
//! ever read.

use crate::sanitize;
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The argument that stands for standard input.
pub(crate) const STDIN: &str = "-";

/// The most that is read of one input, in bytes. A document is held in memory whole, along with its
/// lines laid out, so something without an end, or as good as, must be turned away rather than read.
const LONGEST: u64 = 64 * 1024 * 1024;

/// `O_NONBLOCK`, for opening what may turn out to be a pipe without waiting for its other end. Kept
/// here because the crates that name it are not otherwise needed. Zero where it is not known, which
/// leaves only the look at the name before opening.
#[cfg(any(target_os = "linux", target_os = "android"))]
const NONBLOCK: i32 = if cfg!(any(
    target_arch = "mips",
    target_arch = "mips32r6",
    target_arch = "mips64",
    target_arch = "mips64r6"
)) {
    0x80
} else if cfg!(any(target_arch = "sparc", target_arch = "sparc64")) {
    0x4000
} else {
    0x800
};
#[cfg(any(
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
))]
const NONBLOCK: i32 = 0x4;
#[cfg(not(any(
    target_os = "linux",
    target_os = "android",
    target_vendor = "apple",
    target_os = "freebsd",
    target_os = "dragonfly",
    target_os = "netbsd",
    target_os = "openbsd"
)))]
const NONBLOCK: i32 = 0;

/// One input, read whole.
pub(crate) struct Document {
    /// What to call it, safe to print.
    pub(crate) name: String,
    pub(crate) text: String,
    /// The file it was read from, unless it came from standard input.
    pub(crate) path: Option<PathBuf>,
    /// How the file was when it was read.
    pub(crate) stamp: Option<Stamp>,
}

/// Enough about a file to tell whether it has been written to.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) struct Stamp {
    modified: Option<SystemTime>,
    len: u64,
}

impl Stamp {
    fn of(metadata: &Metadata) -> Self {
        Stamp {
            modified: metadata.modified().ok(),
            len: metadata.len(),
        }
    }
}

impl Document {
    /// Reads the file again if it has been written to since it was last read, and says whether
    /// that changed the text. On an error the old text is kept.
    pub(crate) fn refresh(&mut self) -> io::Result<bool> {
        let Some(path) = &self.path else { return Ok(false) };
        // By name, so that a file nobody has written to need not be opened. `read_file` looks
        // again at what it opens: the name may be given to something else in between.
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(io::Error::other(NOT_A_FILE));
        }
        if self.stamp == Some(Stamp::of(&metadata)) {
            return Ok(false);
        }
        let (text, stamp) = read_file(path)?;
        self.stamp = Some(stamp);
        let changed = text != self.text;
        self.text = text;
        Ok(changed)
    }
}

const NOT_A_FILE: &str = "not a regular file";

/// Reads what `arg` names, or says why it can't, naming it.
pub(crate) fn load(arg: &OsStr) -> Result<Document, String> {
    let (name, path, read) = if arg == STDIN {
        let read = read_all(io::stdin().lock(), LONGEST).map(|text| (text, None));
        ("standard input".to_string(), None, read)
    } else {
        let path = Path::new(arg);
        let read = read_file(path).map(|(text, stamp)| (text, Some(stamp)));
        (sanitize::name(arg), Some(path.to_path_buf()), read)
    };
    match read {
        Ok((text, stamp)) => Ok(Document {
            name,
            text,
            path,
            stamp,
        }),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

/// The text of the file at `path`, read through the one handle that was checked, and how it was
/// just before: a write during the read then shows as a change later.
fn read_file(path: &Path) -> io::Result<(String, Stamp)> {
    let (file, metadata) = open(path)?;
    Ok((read_all(file, LONGEST)?, Stamp::of(&metadata)))
}

/// Opens the file at `path` for reading, if it is one that can be read to its end: a pipe would be
/// waited on for as long as nobody wrote to it, and a device like `/dev/zero` has no end. Such
/// things turn up under the names of documents, as links, in a directory somebody else made.
///
/// What the shell passes for `<(command)`, or the user for standard input by its other name, is a
/// pipe that was asked for, with somebody at the other end, and is read like standard input. No
/// name found in a directory looks like that.
fn open(path: &Path) -> io::Result<(File, Metadata)> {
    if path.starts_with("/dev/fd") || path == Path::new("/dev/stdin") {
        let file = File::open(path)?;
        let metadata = file.metadata()?;
        return Ok((file, metadata));
    }
    // Where `NONBLOCK` is unknown this is all that keeps a pipe from being opened.
    check(&std::fs::metadata(path)?)?;
    let file = File::options().read(true).custom_flags(NONBLOCK).open(path)?;
    // The name could have been given to something else since; what was opened cannot change.
    let metadata = file.metadata()?;
    check(&metadata)?;
    // A regular file is read the same either way on most systems, but not to be relied on.
    let _ = rustix::io::ioctl_fionbio(&file, false);
    Ok((file, metadata))
}

/// Whether what `metadata` describes is a file of a size to be read whole.
fn check(metadata: &Metadata) -> io::Result<()> {
    if metadata.is_dir() {
        return Err(io::Error::new(io::ErrorKind::IsADirectory, "is a directory"));
    }
    if !metadata.is_file() {
        return Err(io::Error::other(NOT_A_FILE));
    }
    if metadata.len() > LONGEST {
        return Err(too_long(LONGEST));
    }
    Ok(())
}

fn too_long(most: u64) -> io::Error {
    let size = if most.is_multiple_of(1024 * 1024) {
        format!("{} MiB", most / (1024 * 1024))
    } else {
        format!("{most} bytes")
    };
    io::Error::other(format!("is longer than {size}, the most mdview reads"))
}

/// All of `input` as text, unless there are more than `most` bytes of it: a file can grow while
/// it is read, and standard input has no length to ask for beforehand.
fn read_all(input: impl Read, most: u64) -> io::Result<String> {
    let mut bytes = Vec::new();
    // One byte more than is allowed, to tell too much from just enough.
    input.take(most.saturating_add(1)).read_to_end(&mut bytes)?;
    if u64::try_from(bytes.len()).is_ok_and(|len| len > most) {
        return Err(too_long(most));
    }
    // In the words `read_to_string` has for it.
    String::from_utf8(bytes)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "stream did not contain valid UTF-8"))
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// A new empty directory for a test's files, removed when dropped.
    pub(crate) struct Scratch(PathBuf);

    impl Scratch {
        pub(crate) fn new() -> Self {
            static COUNT: AtomicUsize = AtomicUsize::new(0);
            let n = COUNT.fetch_add(1, Ordering::Relaxed);
            let dir = std::env::temp_dir().join(format!("mdview-test-{}-{n}", std::process::id()));
            std::fs::create_dir_all(&dir).unwrap();
            Scratch(dir)
        }

        pub(crate) fn path(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn a_change_is_noticed_by_length_or_time() {
        let dir = Scratch::new();
        let path = dir.path("a.md");
        std::fs::write(&path, "one\n").unwrap();
        let mut document = load(path.as_os_str()).unwrap();
        assert!(!document.refresh().unwrap());

        std::fs::write(&path, "one\ntwo\n").unwrap();
        assert!(document.refresh().unwrap());
        assert_eq!(document.text, "one\ntwo\n");
        assert!(!document.refresh().unwrap());

        // The same length, written later.
        std::fs::write(&path, "one\n2wo\n").unwrap();
        let later = SystemTime::now() + std::time::Duration::from_secs(5);
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert!(document.refresh().unwrap());
        assert_eq!(document.text, "one\n2wo\n");

        // Touched, but the same.
        File::options()
            .write(true)
            .open(&path)
            .unwrap()
            .set_modified(later + std::time::Duration::from_secs(5))
            .unwrap();
        assert!(!document.refresh().unwrap());
    }

    #[test]
    fn a_file_that_cannot_be_read_again_keeps_its_old_text() {
        let dir = Scratch::new();
        let path = dir.path("a.md");
        std::fs::write(&path, "old\n").unwrap();
        let mut document = load(path.as_os_str()).unwrap();

        std::fs::remove_file(&path).unwrap();
        assert!(document.refresh().is_err());
        std::fs::create_dir(&path).unwrap();
        assert!(document.refresh().is_err());
        std::fs::remove_dir(&path).unwrap();
        std::fs::write(&path, [0xff; 9]).unwrap();
        assert!(document.refresh().is_err());
        assert_eq!(document.text, "old\n");

        // Put back by an editor that saves by renaming.
        std::fs::write(dir.path("new"), "new\n").unwrap();
        std::fs::rename(dir.path("new"), &path).unwrap();
        assert!(document.refresh().unwrap());
        assert_eq!(document.text, "new\n");
    }

    #[test]
    fn a_file_is_read_and_named() {
        let dir = Scratch::new();
        let path = dir.path("a.md");
        std::fs::write(&path, "# A\n").unwrap();
        let document = load(path.as_os_str()).unwrap();
        assert_eq!(document.text, "# A\n");
        assert_eq!(document.path.as_deref(), Some(path.as_path()));
        assert!(document.name.ends_with("a.md"), "{}", document.name);
    }

    #[test]
    fn what_cannot_be_read_is_named_in_the_error() {
        let dir = Scratch::new();
        std::fs::write(dir.path("binary"), [0xff, 0xfe]).unwrap();
        for (name, reason) in [
            ("missing.md", "No such file"),
            ("", "is a directory"),
            ("binary", "UTF-8"),
        ] {
            let path = dir.path(name);
            let error = load(path.as_os_str()).err().unwrap();
            assert!(error.starts_with(&*path.to_string_lossy()), "{error}");
            assert!(error.contains(reason), "{error}");
        }
    }

    #[test]
    fn a_name_cannot_send_anything_to_the_terminal() {
        let error = load(OsStr::new("no\x1b[2Jsuch")).err().unwrap();
        assert!(error.starts_with("no^[[2Jsuch: "), "{error:?}");
    }

    /// Runs `read` aside, so that one that waits for ever fails the test instead of hanging it.
    fn within_seconds<T: Send + 'static>(read: impl FnOnce() -> T + Send + 'static) -> T {
        let (done, result) = std::sync::mpsc::channel();
        std::thread::spawn(move || done.send(read()));
        result
            .recv_timeout(std::time::Duration::from_secs(10))
            .expect("the read came back")
    }

    fn fifo(path: &Path) {
        let made = std::process::Command::new("mkfifo").arg(path).status().unwrap();
        assert!(made.success());
    }

    /// Nobody ever writes to it, so reading it, or just opening it the usual way, would wait for ever.
    #[test]
    fn a_pipe_with_a_name_is_turned_away_rather_than_waited_on() {
        let dir = Scratch::new();
        let path = dir.path("pipe.md");
        fifo(&path);
        let named = path.clone();
        let error = within_seconds(move || load(named.as_os_str()).err().unwrap());
        assert!(error.ends_with("pipe.md: not a regular file"), "{error}");

        // Even when it takes the place of a file after its name was looked at.
        let opened = within_seconds(move || open(&path).map(drop));
        assert_eq!(opened.unwrap_err().to_string(), NOT_A_FILE);
    }

    #[test]
    fn opening_without_waiting_is_known_how_to_here() {
        use std::os::unix::fs::FileTypeExt;
        assert_ne!(NONBLOCK, 0);
        let dir = Scratch::new();
        let path = dir.path("pipe");
        fifo(&path);
        // The flag is the right one if a pipe with no writer opens at once.
        let opened = within_seconds(move || File::options().read(true).custom_flags(NONBLOCK).open(path));
        assert!(opened.unwrap().metadata().unwrap().file_type().is_fifo());
    }

    /// `/dev/zero` never ends: read whole, it would take all the memory there is.
    #[test]
    fn a_link_to_a_device_is_turned_away() {
        let dir = Scratch::new();
        let path = dir.path("zero.md");
        std::os::unix::fs::symlink("/dev/zero", &path).unwrap();
        let error = within_seconds(move || load(path.as_os_str()).err().unwrap());
        assert!(error.ends_with("zero.md: not a regular file"), "{error}");
    }

    #[test]
    fn a_file_too_long_to_hold_is_turned_away_by_its_size() {
        let dir = Scratch::new();
        let path = dir.path("big.md");
        // Sparse: it takes no room on the disk.
        let file = File::create(&path).unwrap();
        file.set_len(LONGEST + 1).unwrap();
        let error = load(path.as_os_str()).err().unwrap();
        assert!(
            error.ends_with("big.md: is longer than 64 MiB, the most mdview reads"),
            "{error}"
        );

        file.set_len(LONGEST).unwrap();
        assert!(check(&file.metadata().unwrap()).is_ok());
    }

    #[test]
    fn input_is_read_up_to_a_limit_and_no_further() {
        assert_eq!(read_all(&b"12345678"[..], 8).unwrap(), "12345678");
        let error = read_all(&b"123456789"[..], 8).unwrap_err();
        assert_eq!(error.to_string(), "is longer than 8 bytes, the most mdview reads");
        // One that never ends, as a file that is being written to faster than it is read.
        let error = read_all(io::repeat(b'a'), 1024).unwrap_err();
        assert!(error.to_string().contains("longer than 1024 bytes"), "{error}");
        // Not mistaken for bad text when the limit falls inside a character.
        let error = read_all("ééééé".as_bytes(), 7).unwrap_err();
        assert!(error.to_string().contains("longer than"), "{error}");
        let error = read_all(&[b'a', 0xff][..], 8).unwrap_err();
        assert!(error.to_string().contains("UTF-8"), "{error}");
    }

    #[test]
    fn a_followed_file_that_becomes_a_pipe_keeps_its_old_text() {
        let dir = Scratch::new();
        let path = dir.path("a.md");
        std::fs::write(&path, "old\n").unwrap();
        let mut document = load(path.as_os_str()).unwrap();
        std::fs::remove_file(&path).unwrap();
        fifo(&path);
        let (document, refreshed) = within_seconds(move || {
            let refreshed = document.refresh().map_err(|e| e.to_string());
            (document, refreshed)
        });
        assert_eq!(refreshed, Err(NOT_A_FILE.to_string()));
        assert_eq!(document.text, "old\n");
    }
}
