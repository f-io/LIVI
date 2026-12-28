// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::fs;
use std::path::Path;
use std::process::ExitCode;

use livi_base::fs::{PRIVATE, write_atomic};
use livi_core_proto::config::ColorProfile;
use livi_core_proto::state::{PerScreen, Screen};

use crate::files::paths::user_data;

#[cfg(all(target_os = "linux", feature = "icc"))]
mod bake;

pub const SUPPORTED: bool = cfg!(all(target_os = "linux", feature = "icc"));

pub const DIR: &str = "color-profiles";
const MAX_BYTES: u64 = 32 * 1024 * 1024;

pub fn run(args: &[String]) -> ExitCode {
    let profile = match args {
        [source] => imported(Path::new(source)),
        _ => Err("usage: livi-core color-profile <file.icc>".into()),
    };
    match profile {
        Ok(profile) => {
            println!("{profile}");
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("livi-core color-profile: {e}");
            ExitCode::FAILURE
        }
    }
}

fn imported(source: &Path) -> Result<String, String> {
    let profile = import(&user_data()?.join(DIR), source)?;
    serde_json::to_string(&profile).map_err(|e| e.to_string())
}

pub fn import(dir: &Path, source: &Path) -> Result<ColorProfile, String> {
    let failed = |e: std::io::Error| format!("{}: {e}", source.display());
    if fs::metadata(source).map_err(failed)?.len() > MAX_BYTES {
        return Err("the file is too large for a color profile".into());
    }
    let table = table(&fs::read(source).map_err(failed)?)?;
    let id = livi_base::hex::encode(&livi_crypto::sha256(&[&table])[..8]);
    let profile = ColorProfile {
        name: source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default(),
        table: format!("{id}.lut"),
    };
    fs::create_dir_all(dir)
        .and_then(|()| write_atomic(&dir.join(&profile.table), &table, PRIVATE))
        .map_err(|e| format!("{}: {e}", dir.display()))?;
    Ok(profile)
}

pub fn tidy(dir: &Path, used: &PerScreen<ColorProfile>) {
    let Ok(files) = fs::read_dir(dir) else {
        return;
    };
    for file in files.flatten() {
        let name = file.file_name();
        let kept = Screen::ALL
            .iter()
            .any(|&s| name.to_str() == Some(used.get(s).table.as_str()));
        if !kept && Path::new(&name).extension().is_some_and(|e| e == "lut") {
            let _ = fs::remove_file(file.path());
        }
    }
}

#[cfg(not(all(target_os = "linux", feature = "icc")))]
fn table(_icc: &[u8]) -> Result<Vec<u8>, String> {
    Err("color profiles are not supported here".into())
}

#[cfg(all(target_os = "linux", feature = "icc"))]
fn table(icc: &[u8]) -> Result<Vec<u8>, String> {
    Ok(bake::baked(icc)?.bytes())
}

#[cfg(all(test, target_os = "linux", feature = "icc"))]
mod tests {
    use super::*;
    use livi_output_proto::profile::BYTES;

    #[test]
    fn only_used_tables_are_kept_and_other_files_are_refused() {
        let dir = std::env::temp_dir().join(format!("livi-core-icc-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let source = dir.join("My Panel.icc");
        fs::write(&source, bake::tests::display(3.0).icc().unwrap()).unwrap();
        let store = dir.join("store");
        let profile = import(&store, &source).unwrap();
        assert_eq!(profile.name, "My Panel.icc");
        let stored = store.join(&profile.table);
        assert_eq!(fs::read(&stored).unwrap().len(), BYTES);
        let mut used = PerScreen::<ColorProfile>::default();
        *used.get_mut(Screen::Cluster) = profile;
        tidy(&store, &used);
        assert!(stored.exists());
        tidy(&store, &PerScreen::default());
        assert!(!stored.exists());
        fs::write(&source, b"no profile").unwrap();
        assert!(import(&store, &source).is_err());
        fs::remove_dir_all(&dir).unwrap();
    }
}
