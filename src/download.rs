// SPDX-FileCopyrightText: 2026 Robin Petereit
// SPDX-License-Identifier: Apache-2.0

//! Gets the drive definitions out of JMC's own program, which a dealer offers
//! as a zip file. Only the English definition files are kept, no program.

use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};
use std::time::Duration;

pub const URL: &str =
    "https://www.rocketronics.de/download/datasheet/iHSV/JmcServoStepperPcControl.zip";
/// Name of the dealer, for buttons.
pub const SOURCE: &str = "rocketronics.de";

/// Far above the real sizes: 38 MB for the zip, 1 MB for the largest file.
const MAX_ZIP: u64 = 200 << 20;
const MAX_FILE: u64 = 20 << 20;
const MAX_FILES: usize = 2000;

/// Where downloaded definitions are kept, next to the settings.
pub fn folder() -> Option<PathBuf> {
    Some(eframe::storage_dir("ihsv-drive-tool")?.join("jmc-files"))
}

/// Definitions that can be used without asking: those in the folder named by
/// the variable `JMC_FILES`, else downloaded ones.
pub fn available() -> Option<PathBuf> {
    [std::env::var_os("JMC_FILES").map(Into::into), folder()]
        .into_iter()
        .flatten()
        .find_map(|dir| crate::model::find_file_dir(&dir))
}

/// Name of the file that holds the server's mark of the downloaded version.
const VERSION: &str = "version.txt";

/// Downloads and unpacks into `target`, replacing what an earlier download left
/// there. To spare the dealer's server, nothing is transferred if that is still
/// the current version. Returns the folder with the definitions.
pub fn fetch(target: &Path, progress: impl FnMut(u64, Option<u64>)) -> Result<PathBuf, String> {
    let have = crate::model::find_file_dir(target)
        .and_then(|_| std::fs::read_to_string(target.join(VERSION)).ok());
    if let Some((zip, version)) = download(have.as_deref(), progress)? {
        unpack(&zip, target)?;
        if let Some(version) = version {
            // Without it the next download is only a full one again.
            let _ = std::fs::write(target.join(VERSION), version);
        }
    }
    Ok(target.to_owned())
}

/// The file and its version, or nothing if it is still the version `have`.
#[allow(clippy::type_complexity)]
fn download(
    have: Option<&str>,
    mut progress: impl FnMut(u64, Option<u64>),
) -> Result<Option<(Vec<u8>, Option<String>)>, String> {
    let agent: ureq::Agent = ureq::Agent::config_builder()
        .https_only(true)
        .user_agent(concat!("ihsv-drive-tool/", env!("CARGO_PKG_VERSION")))
        .timeout_connect(Some(Duration::from_secs(15)))
        .timeout_global(Some(Duration::from_secs(600)))
        .build()
        .into();
    let failed = |e: &dyn std::fmt::Display| format!("Download from {SOURCE} failed: {e}");
    let mut request = agent.get(URL);
    if let Some(have) = have {
        request = request.header("If-None-Match", have);
    }
    let answer = request.call().map_err(|e| failed(&e))?;
    if answer.status() == 304 {
        return Ok(None);
    }
    let version = answer.headers().get("etag");
    let version = version.and_then(|v| Some(v.to_str().ok()?.to_owned()));
    let body = answer.into_body();
    let size = body.content_length();
    let mut reader = body.into_with_config().limit(MAX_ZIP).reader();
    let mut data = Vec::new();
    let mut part = vec![0; 256 << 10];
    loop {
        let n = reader.read(&mut part).map_err(|e| failed(&e))?;
        if n == 0 {
            return Ok(Some((data, version)));
        }
        data.extend_from_slice(&part[..n]);
        progress(data.len() as u64, size);
    }
}

/// `_513/English/Some.xml` of a definition file, nothing for all others. Built
/// from checked parts, so no entry can point outside the target folder.
fn wanted(entry: &str) -> Option<PathBuf> {
    let entry = entry.replace('\\', "/");
    let mut parts = entry.rsplit('/');
    let (file, language, family, parent) =
        (parts.next()?, parts.next()?, parts.next()?, parts.next()?);
    let plain = |s: &str| {
        s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "_-. ()".contains(c))
    };
    let number = family.strip_prefix('_')?;
    let ok = parent == "File"
        && language == "English"
        && !number.is_empty()
        && number.chars().all(|c| c.is_ascii_digit())
        && file.len() > 4
        && file.ends_with(".xml")
        && plain(file);
    ok.then(|| Path::new(family).join(language).join(file))
}

fn unpack(zip: &[u8], target: &Path) -> Result<PathBuf, String> {
    let bad = |e: zip::result::ZipError| format!("The downloaded file is not usable: {e}");
    let mut zip = zip::ZipArchive::new(Cursor::new(zip)).map_err(bad)?;
    // Complete before the old files go.
    let fresh = target.with_extension("new");
    let disk = |e: std::io::Error| format!("Cannot save to {}: {e}", target.display());
    if fresh.exists() {
        std::fs::remove_dir_all(&fresh).map_err(disk)?;
    }
    let mut count = 0;
    for i in 0..zip.len() {
        let entry = zip.by_index(i).map_err(bad)?;
        let Some(path) = wanted(&entry.name().map_err(bad)?) else {
            continue;
        };
        count += 1;
        if entry.size() > MAX_FILE || count > MAX_FILES {
            return Err("The downloaded file is unexpectedly large".into());
        }
        let mut data = Vec::new();
        entry
            .take(MAX_FILE)
            .read_to_end(&mut data)
            .map_err(|e| format!("The downloaded file is damaged: {e}"))?;
        let path = fresh.join(path);
        std::fs::create_dir_all(path.parent().expect("has a folder")).map_err(disk)?;
        std::fs::write(path, data).map_err(disk)?;
    }
    if crate::model::find_file_dir(&fresh).is_none() {
        let _ = std::fs::remove_dir_all(&fresh);
        return Err("The downloaded file contains no drive definitions".into());
    }
    if target.exists() {
        std::fs::remove_dir_all(target).map_err(disk)?;
    }
    std::fs::rename(&fresh, target).map_err(disk)?;
    Ok(target.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make(entries: &[(&str, &str)]) -> Vec<u8> {
        let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
        for (name, text) in entries {
            w.start_file(*name, zip::write::SimpleFileOptions::default())
                .unwrap();
            w.write_all(text.as_bytes()).unwrap();
        }
        w.finish().unwrap().into_inner()
    }

    #[test]
    fn takes_only_definitions() {
        let good = "Tool(1)/File/_513/English/ParameterConfig_513_V6_English.xml";
        assert_eq!(
            wanted(good),
            Some("_513/English/ParameterConfig_513_V6_English.xml".into())
        );
        assert!(wanted(&good.replace('/', "\\")).is_some());
        for bad in [
            "Tool(1)/JmcServoStepperPcControl.exe",
            "Tool(1)/File/_513/Chinese/a.xml",
            "Tool(1)/File/_513/English/a.exe",
            "Tool(1)/File/_../English/a.xml",
            "Tool(1)/File/../English/a.xml",
            "File/_513/English/../../../../a.xml",
            "File/_513/English/",
            "a.xml",
        ] {
            assert_eq!(wanted(bad), None, "{bad}");
        }
    }

    #[test]
    fn replaces_old_files_only_with_good_ones() {
        let dir = std::env::temp_dir().join(format!("jmc-unpack-{}", std::process::id()));
        let target = dir.join("jmc-files");
        let name = "T/File/_513/English/ParameterConfig_513_V6_English.xml";
        let saved = target.join("_513/English/ParameterConfig_513_V6_English.xml");
        unpack(&make(&[(name, "one"), ("T/x.exe", "no")]), &target).unwrap();
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "one");
        assert_eq!(std::fs::read_dir(&target).unwrap().count(), 1);
        // Neither a wrong nor a broken file destroys what is there.
        assert!(unpack(&make(&[("T/x.exe", "no")]), &target).is_err());
        assert!(unpack(b"<html>not found</html>", &target).is_err());
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "one");
        unpack(&make(&[(name, "two")]), &target).unwrap();
        assert_eq!(std::fs::read_to_string(&saved).unwrap(), "two");
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// Uses the internet, so only on request: `JMC_DOWNLOAD=1 cargo test`.
    #[test]
    fn real_download() {
        if std::env::var_os("JMC_DOWNLOAD").is_none() {
            return;
        }
        let dir = std::env::temp_dir().join(format!("jmc-download-{}", std::process::id()));
        let mut last = (0, None);
        let files = fetch(&dir.join("jmc-files"), |n, all| last = (n, all)).unwrap();
        assert_eq!(Some(last.0), last.1);
        // Again: the server only confirms that nothing changed.
        let mut transferred = 0;
        fetch(&dir.join("jmc-files"), |n, _| transferred = n).unwrap();
        assert_eq!(transferred, 0);
        let types = crate::model::list_drive_types(&files);
        println!("{} bytes, {} drive types", last.0, types.len());
        let v6 = types.iter().find(|t| t.label == "513 V6").unwrap();
        assert!(crate::model::ParamFile::load_template(&v6.params).is_ok());
        assert_eq!(crate::model::load_channels(&v6.monitor).unwrap().len(), 29);
        assert!(!crate::model::load_alarms(&v6.alarms).unwrap().is_empty());
        assert!(
            !crate::model::load_fast_signals(&v6.fast)
                .unwrap()
                .is_empty()
        );
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
