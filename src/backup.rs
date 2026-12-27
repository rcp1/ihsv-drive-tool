// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Copies of the drive's parameters, made before anything is changed. Nobody
//! else has the original values, so these files are never replaced or deleted.

use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

/// Next to the settings.
pub fn folder() -> Option<PathBuf> {
    Some(eframe::storage_dir("ihsv-drive-tool")?.join("backups"))
}

/// All backups, the newest first.
pub fn list(folder: &Path) -> Vec<PathBuf> {
    let files = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let mut files: Vec<_> = files
        .map(|f| f.path())
        .filter(|p| p.extension().is_some_and(|e| e == "xml"))
        .collect();
    files.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    files
}

/// Saves under the present time and a name.
pub fn save(folder: &Path, name: &str, text: &str) -> Result<PathBuf, String> {
    let failed = |e: std::io::Error| format!("cannot save in {}: {e}", folder.display());
    std::fs::create_dir_all(folder).map_err(failed)?;
    let time = chrono::Local::now().format("%Y-%m-%d %H-%M-%S");
    for n in 1.. {
        let more = if n == 1 {
            String::new()
        } else {
            format!(" ({n})")
        };
        let path = folder.join(format!("{time} {name}{more}.xml"));
        let mut file = match std::fs::File::create_new(&path) {
            Err(e) if e.kind() == ErrorKind::AlreadyExists => continue,
            other => other.map_err(failed)?,
        };
        let written = file
            .write_all(text.as_bytes())
            .and_then(|()| file.sync_all());
        if let Err(e) = written {
            // Half a backup would be taken for a whole one.
            let _ = std::fs::remove_file(&path);
            return Err(failed(e));
        }
        return Ok(path);
    }
    unreachable!()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn never_replaces_a_backup() {
        let dir = std::env::temp_dir().join(format!("ihsv-backup-{}", std::process::id()));
        assert!(list(&dir).is_empty());
        let paths: Vec<_> = ["a", "b", "c"]
            .iter()
            .map(|t| save(&dir, "513 V6", t).unwrap())
            .collect();
        for (path, text) in paths.iter().zip(["a", "b", "c"]) {
            assert_eq!(std::fs::read_to_string(path).unwrap(), text);
        }
        assert_eq!(list(&dir).len(), 3);
        // A file where the folder should be.
        assert!(save(&paths[0], "513 V6", "d").is_err());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
