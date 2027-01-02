//! Where the markdown comes from: files named on the command line, or standard input. Files are only
//! ever read.

use crate::sanitize;
use std::ffi::OsStr;
use std::fs::{File, Metadata};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The argument that stands for standard input.
pub(crate) const STDIN: &str = "-";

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
        // Looked at by name first: opening what has become a pipe would wait for a writer.
        let metadata = std::fs::metadata(path)?;
        if !metadata.is_file() {
            return Err(io::Error::other("not a regular file"));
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

/// Reads what `arg` names, or says why it can't, naming it.
pub(crate) fn load(arg: &OsStr) -> Result<Document, String> {
    let (name, path, read) = if arg == STDIN {
        let mut text = String::new();
        let read = io::stdin().read_to_string(&mut text).map(|_| (text, None));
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
    let mut file = File::open(path)?;
    let metadata = file.metadata()?;
    if metadata.is_dir() {
        return Err(io::Error::new(io::ErrorKind::IsADirectory, "is a directory"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok((text, Stamp::of(&metadata)))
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
}
