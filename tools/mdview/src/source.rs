//! Where the markdown comes from: files named on the command line, or standard input. Files are only
//! ever read.

use crate::sanitize;
use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

/// The argument that stands for standard input.
pub(crate) const STDIN: &str = "-";

/// One input, read whole.
pub(crate) struct Document {
    /// What to call it, safe to print.
    pub(crate) name: String,
    pub(crate) text: String,
    /// The file it was read from, unless it came from standard input.
    pub(crate) path: Option<PathBuf>,
}

/// Reads what `arg` names, or says why it can't, naming it.
pub(crate) fn load(arg: &OsStr) -> Result<Document, String> {
    let (name, path, text) = if arg == STDIN {
        let mut text = String::new();
        let read = io::stdin().read_to_string(&mut text).map(|_| text);
        ("standard input".to_string(), None, read)
    } else {
        let path = Path::new(arg);
        (sanitize::name(arg), Some(path.to_path_buf()), read_file(path))
    };
    match text {
        Ok(text) => Ok(Document { name, text, path }),
        Err(e) => Err(format!("{name}: {e}")),
    }
}

/// The text of the file at `path`, read through the one handle that was checked.
pub(crate) fn read_file(path: &Path) -> io::Result<String> {
    let mut file = File::open(path)?;
    if file.metadata()?.is_dir() {
        return Err(io::Error::new(io::ErrorKind::IsADirectory, "is a directory"));
    }
    let mut text = String::new();
    file.read_to_string(&mut text)?;
    Ok(text)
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
