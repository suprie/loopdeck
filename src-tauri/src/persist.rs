use std::fs::{self, File};
use std::io::{self, Write};
use std::path::Path;

fn temp_suffix() -> String {
    format!(".{}.tmp", std::process::id())
}

pub fn atomic_write(path: &Path, contents: &str) -> io::Result<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let temp_path = path.with_extension(
        path.extension()
            .map(|e| {
                let mut s = e.to_os_string();
                s.push(temp_suffix());
                s
            })
            .unwrap_or_else(|| temp_suffix().into()),
    );

    let write_result = (|| -> io::Result<()> {
        let mut file = File::create(&temp_path)?;
        file.write_all(contents.as_bytes())?;
        file.flush()?;
        file.sync_all()?;
        drop(file);
        Ok(())
    })();

    if let Err(e) = write_result {
        let _ = fs::remove_file(&temp_path);
        return Err(e);
    }

    fs::rename(&temp_path, path)?;

    Ok(())
}

#[allow(dead_code)]
pub fn read_if_exists(path: &Path) -> io::Result<Option<String>> {
    match fs::read_to_string(path) {
        Ok(contents) => Ok(Some(contents)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(test_name: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "loopdeck-persist-{test_name}-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn atomic_write_creates_new_file() {
        let dir = temp_dir("creates_new");
        let target = dir.join("newfile.yaml");
        atomic_write(&target, "hello").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "hello");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_overwrites_existing() {
        let dir = temp_dir("overwrites");
        let target = dir.join("existing.yaml");
        fs::write(&target, "old").unwrap();
        atomic_write(&target, "new").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "new");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_creates_parent_dirs() {
        let dir = temp_dir("parent_dirs");
        let target = dir.join("nested/deep/file.yaml");
        atomic_write(&target, "x").unwrap();
        assert_eq!(fs::read_to_string(&target).unwrap(), "x");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_leaves_no_temp_on_success() {
        let dir = temp_dir("no_temp");
        let target = dir.join("clean.yaml");
        atomic_write(&target, "data").unwrap();
        let entries: Vec<_> = fs::read_dir(&dir).unwrap().collect();
        assert_eq!(entries.len(), 1, "expected only the target file to remain");
        assert_eq!(
            entries[0].as_ref().unwrap().file_name().to_str().unwrap(),
            "clean.yaml",
            "the one remaining file must be the target, not a temp"
        );
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn atomic_write_leaves_original_untouched_on_failure() {
        let dir = temp_dir("untouched_on_fail");
        let blocker = dir.join("blocker");
        fs::write(&blocker, "block").unwrap();
        let target = blocker.join("underneath.yaml");
        let result = atomic_write(&target, "new");
        assert!(result.is_err(), "should fail when parent is a file");
        assert_eq!(fs::read_to_string(&blocker).unwrap(), "block");
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_if_exists_returns_none_for_missing() {
        let dir = temp_dir("missing");
        let missing = dir.join("nope.yaml");
        assert!(read_if_exists(&missing).unwrap().is_none());
        fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn read_if_exists_returns_contents_for_present() {
        let dir = temp_dir("present");
        let present = dir.join("here.yaml");
        fs::write(&present, "data").unwrap();
        assert_eq!(read_if_exists(&present).unwrap().as_deref(), Some("data"));
        fs::remove_dir_all(&dir).unwrap();
    }
}
