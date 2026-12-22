use async_trait::async_trait;
use std::{
    fs::{create_dir_all, remove_file, rename, File},
    io::{self, ErrorKind, Write},
    path::{Path, PathBuf},
};
use tokio::{
    runtime::{Handle, RuntimeFlavor},
    task::{block_in_place, spawn_blocking},
};
use y_sweet_core::store::{Result, Store, StoreError};

pub struct FileSystemStore {
    base_path: PathBuf,
}

impl FileSystemStore {
    pub fn new(base_path: PathBuf) -> std::result::Result<Self, std::io::Error> {
        create_dir_all(base_path.clone())?;
        Ok(Self { base_path })
    }
}

#[async_trait]
impl Store for FileSystemStore {
    async fn init(&self) -> Result<()> {
        Ok(())
    }

    async fn check(&self) -> Result<()> {
        let path = self.base_path.join(format!(".check-{}", nanoid::nanoid!()));
        // On another thread, so that the caller can stop waiting if the disk hangs.
        spawn_blocking(move || {
            // A disk that is full or read-only can still be read, so try to save something.
            write_file(&path, &[0; 4096])?;
            remove_file(&path)
        })
        .await
        .map_err(io::Error::from)
        .flatten()
        .map_err(write_error)
    }

    async fn get(&self, key: &str) -> Result<Option<Vec<u8>>> {
        let path = self.base_path.join(key);
        let contents = std::fs::read(path);
        match contents {
            Ok(contents) => Ok(Some(contents)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(StoreError::ConnectionError(e.to_string())),
        }
    }

    async fn set(&self, key: &str, value: Vec<u8>) -> Result<()> {
        let path = self.base_path.join(key);
        let write = || {
            create_dir_all(path.parent().expect("Bad parent"))?;
            write_file(&path, &value)
        };
        // Waiting for the disk takes a while, so let other tasks continue on another thread. Only
        // the multi-threaded runtime can do that. With `spawn_blocking`, a save would go on after
        // its caller gave up, and two saves of the same document could collide.
        let result = match Handle::try_current().map(|handle| handle.runtime_flavor()) {
            Ok(RuntimeFlavor::MultiThread) => block_in_place(write),
            _ => write(),
        };
        result.map_err(write_error)
    }

    async fn remove(&self, key: &str) -> Result<()> {
        let path = self.base_path.join(key);
        remove_file(path)
            .map_err(|_| StoreError::NotAuthorized("Error removing file.".to_string()))?;
        Ok(())
    }

    async fn exists(&self, key: &str) -> Result<bool> {
        let path = self.base_path.join(key);
        path.try_exists().or_else(|e| match e.kind() {
            // No file can have this name, for example because it's too long.
            ErrorKind::InvalidFilename | ErrorKind::InvalidInput => Ok(false),
            _ => Err(StoreError::ConnectionError(e.to_string())),
        })
    }
}

fn write_error(error: io::Error) -> StoreError {
    StoreError::ConnectionError(format!("Error writing file: {error}"))
}

/// Creates or replaces a file. If that fails, for example because the disk is full, or if the
/// server is killed meanwhile, the previous version stays as it was.
fn write_file(path: &Path, contents: &[u8]) -> io::Result<()> {
    // The name is always the same, so the next save overwrites a file that a crash left behind.
    let temp_path = path.with_added_extension("tmp");
    let result = File::create(&temp_path)
        .and_then(|mut file| {
            file.write_all(contents)?;
            // Otherwise a power failure could leave an empty file, even after the rename.
            file.sync_all()
        })
        .and_then(|()| rename(&temp_path, path));
    if result.is_err() {
        // A partly written file would only take up space.
        let _ = remove_file(&temp_path);
    }
    result
}

#[cfg(test)]
mod test {
    use super::*;

    const KEY: &str = "doc/data.ysweet";

    /// A store that contains one file, and the path of the temporary file for the next save.
    async fn store_with_file(contents: &[u8]) -> (FileSystemStore, PathBuf) {
        let dir = std::env::temp_dir().join(format!("y-sweet-test-{}", nanoid::nanoid!()));
        let store = FileSystemStore::new(dir.clone()).unwrap();
        store.set(KEY, contents.to_vec()).await.unwrap();
        (store, dir.join("doc/data.ysweet.tmp"))
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn test_failed_save_keeps_the_previous_version() {
        let (store, temp_path) = store_with_file(b"old").await;

        for (device, reason) in [
            // Can't be written to.
            ("/dev/full", "No space left on device"),
            // Accepts everything, but can't be synced.
            ("/dev/null", "Invalid argument"),
        ] {
            std::os::unix::fs::symlink(device, &temp_path).unwrap();
            let error = store.set(KEY, b"new".to_vec()).await.unwrap_err();
            assert!(error.to_string().contains(reason), "{error}");
            assert_eq!(store.get(KEY).await.unwrap().unwrap(), b"old");
            assert!(!temp_path.exists());
        }
        std::fs::remove_dir_all(store.base_path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn test_check_fails_if_files_can_only_be_read() {
        // Nobody can create files here, not even root.
        let store = FileSystemStore::new("/proc".into()).unwrap();
        assert!(store.get("version").await.unwrap().is_some());
        assert!(store.check().await.is_err());
    }

    #[tokio::test]
    async fn test_file_with_an_impossible_name_does_not_exist() {
        let (store, _) = store_with_file(b"").await;
        for doc_id in ["a".repeat(1000), "\0".to_owned()] {
            let key = format!("{doc_id}/data.ysweet");
            assert!(!store.exists(&key).await.unwrap());
        }
        std::fs::remove_dir_all(store.base_path).unwrap();
    }

    #[tokio::test]
    async fn test_save_overwrites_what_a_crash_left_behind() {
        let (store, temp_path) = store_with_file(b"old").await;
        std::fs::write(&temp_path, "part of a longer version").unwrap();

        store.set(KEY, b"new".to_vec()).await.unwrap();
        assert_eq!(store.get(KEY).await.unwrap().unwrap(), b"new");
        assert!(!temp_path.exists());
        std::fs::remove_dir_all(store.base_path).unwrap();
    }

    #[cfg(target_os = "linux")]
    #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
    async fn test_slow_save_does_not_block_other_tasks() {
        use std::{process::Command, sync::mpsc, time::Duration};

        let (store, temp_path) = store_with_file(b"old").await;
        let dir = store.base_path.clone();

        // The save waits until this pipe is also open for reading, as if the disk was slow.
        let mkfifo = Command::new("mkfifo").arg(&temp_path).status().unwrap();
        assert!(mkfifo.success());
        let save = tokio::spawn(async move { store.set(KEY, b"new".to_vec()).await });

        let (sender, receiver) = mpsc::channel();
        tokio::spawn(async move { sender.send(()) });
        let other_task = receiver.recv_timeout(Duration::from_secs(5));

        // Let the save end first, because a blocked thread would keep the test from ending.
        let _pipe = File::options()
            .read(true)
            .write(true)
            .open(&temp_path)
            .unwrap();
        let _ = save.await.unwrap();
        assert!(other_task.is_ok(), "The save blocked another task");
        std::fs::remove_dir_all(dir).unwrap();
    }
}
