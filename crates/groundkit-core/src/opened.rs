//! Whether a path still leads to the file that was opened there.

use std::path::{Path, PathBuf};

/// The file that was at a path when it was opened. Removed, renamed or replaced (itself or a directory
/// above it), the open file still takes what is written, and no one finds it at the path: `check` says so.
/// The one place that decides it, for the database and the raw log.
///
/// Where a file has no device and file number (not Unix), only a path with no file at it is noticed.
#[derive(Debug)]
pub struct OpenedFile {
    path: PathBuf,
    #[cfg(unix)]
    file: (u64, u64),
}

impl OpenedFile {
    /// Of the file at `path` now: call it once the file is open.
    pub fn at(path: &Path) -> std::io::Result<OpenedFile> {
        let metadata = std::fs::metadata(path)?;
        Ok(OpenedFile {
            path: path.to_path_buf(),
            #[cfg(unix)]
            file: Self::file(&metadata),
        })
    }

    #[cfg(unix)]
    fn file(metadata: &std::fs::Metadata) -> (u64, u64) {
        use std::os::unix::fs::MetadataExt;
        (metadata.dev(), metadata.ino())
    }

    /// An error that names the path when it no longer leads to the file.
    pub fn check(&self) -> std::io::Result<()> {
        let gone = |what: &str| {
            let text = format!("{}: {what}; what is written is not kept there", self.path.display());
            Err(std::io::Error::new(std::io::ErrorKind::NotFound, text))
        };
        match std::fs::metadata(&self.path) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => gone("the file was removed or renamed"),
            Err(e) => Err(std::io::Error::new(e.kind(), format!("{}: {e}", self.path.display()))),
            #[cfg(unix)]
            Ok(metadata) if Self::file(&metadata) != self.file => gone("the file was replaced by another"),
            Ok(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::OpenedFile;

    #[test]
    fn a_file_removed_renamed_or_replaced_is_no_longer_the_file_opened() {
        let top = tempfile::tempdir().unwrap();
        let (dir, moved) = (top.path().join("run"), top.path().join("moved"));
        std::fs::create_dir(&dir).unwrap();
        let path = dir.join("raw.log");
        std::fs::write(&path, "").unwrap();
        let opened = OpenedFile::at(&path).unwrap();
        opened.check().unwrap();

        // The directory renamed, then back: the same file again.
        std::fs::rename(&dir, &moved).unwrap();
        let said = opened.check().unwrap_err().to_string();
        assert!(said.contains(path.to_str().unwrap()) && said.contains("removed or renamed"), "{said}");
        std::fs::rename(&moved, &dir).unwrap();
        opened.check().unwrap();

        // Another file under its name, the first one kept under another name so its number is not reused.
        std::fs::rename(&path, dir.join("kept")).unwrap();
        std::fs::write(&path, "").unwrap();
        let said = opened.check().unwrap_err().to_string();
        assert!(said.contains("replaced"), "{said}");

        std::fs::remove_dir_all(&dir).unwrap();
        assert!(opened.check().unwrap_err().to_string().contains("removed or renamed"));
    }
}
