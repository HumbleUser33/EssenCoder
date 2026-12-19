//! Shared test-only fixture (one copy for every module's tests): a unique
//! temp folder that deletes itself when the test ends - test fixtures,
//! never user files.

#![cfg(test)]

use std::path::PathBuf;

/// A unique temp folder per test. `name` is the test's own label. The path
/// field is crate-visible because the tests build their fixtures from it.
pub(crate) struct TmpDir(pub(crate) PathBuf);

impl TmpDir {
    pub(crate) fn new(name: &str) -> Self {
        let p = std::env::temp_dir().join(format!(
            "essencoder-test-{name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir_all(&p).unwrap();
        Self(p)
    }

    /// Write a file inside the folder and return its path.
    pub(crate) fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        std::fs::write(&path, bytes).unwrap();
        path
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
