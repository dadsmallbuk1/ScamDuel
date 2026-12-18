//! The trainer's own folder and its settings file. Everything the trainer
//! writes lives in `%LOCALAPPDATA%\victory\CptnTrainer\`:
//!
//! - `CptnTrainer-Setting.txt` — the menu position and the panel/log
//!   toggles, kept between runs (`key=value` lines);
//! - `CptnTrainer.log` — the trainer's log, written only while the
//!   Logs toggle is on;
//! - whatever else the trainer stages there (the injected DLL copy, the
//!   teleport spot files).
//!
//! Both the exe and the injected DLL link this crate, so each keeps its
//! own settings file — they are different menus.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

/// `%LOCALAPPDATA%\victory\CptnTrainer\` — the trainer's whole folder.
pub fn dir() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(|d| PathBuf::from(d).join("victory").join("CptnTrainer"))
        .unwrap_or_else(|| std::env::temp_dir().join("victory-actions"))
}

/// `CptnTrainer-Setting.txt` inside [`dir`].
pub fn settings_file() -> PathBuf {
    dir().join("CptnTrainer-Setting.txt")
}

/// `CptnTrainer.log` inside [`dir`].
pub fn log_file() -> PathBuf {
    dir().join("CptnTrainer.log")
}

/// Whether the trainer writes its log at all (the Logs toggle; on until
/// the settings file says otherwise).
static LOGS: AtomicBool = AtomicBool::new(true);

/// The Logs toggle's state.
pub fn logs_on() -> bool {
    LOGS.load(Ordering::Relaxed)
}

/// Sets the Logs toggle (the caller saves).
pub fn set_logs(on: bool) {
    LOGS.store(on, Ordering::Relaxed);
}

/// The settings file's `key=value` pairs, or none while unreadable.
/// Comment lines (`# …`, including commented-out `key=value` examples)
/// are skipped.
pub fn load() -> Vec<(String, String)> {
    let Ok(text) = std::fs::read_to_string(settings_file()) else {
        return Vec::new();
    };
    text.lines()
        .filter(|line| !line.trim_start().starts_with('#'))
        .filter_map(|line| {
            let (key, value) = line.split_once('=')?;
            Some((key.trim().to_owned(), value.trim().to_owned()))
        })
        .collect()
}

/// One setting's value, if the file has it.
pub fn get<'a>(pairs: &'a [(String, String)], key: &str) -> Option<&'a str> {
    pairs.iter().find(|(k, _)| k == key).map(|(_, v)| v.as_str())
}

/// A boolean setting's value: "1", "true" or "on" are on; anything else
/// (or nothing) is off — except `logs`, whose absent value stays on
/// ([`logs_on`]'s default).
pub fn flag(pairs: &[(String, String)], key: &str) -> bool {
    get(pairs, key).is_some_and(|v| matches!(v, "1" | "true" | "on"))
}

/// Writes the whole settings file from the live values: the menu's
/// position and the three toggles. Called whenever one of them changes.
pub fn save_current() {
    let (top, side) = crate::knobs::menu_pos();
    let on = |b: bool| if b { "1".to_owned() } else { "0".to_owned() };
    save(&[
        ("menu_top".into(), format!("{top}")),
        ("menu_side".into(), format!("{side}")),
        (
            "fps_panel".into(),
            on(crate::knobs::FPS_HUD.get().unwrap_or(false)),
        ),
        (
            "details_panel".into(),
            on(crate::knobs::DETAILS_HUD.get().unwrap_or(false)),
        ),
        ("logs".into(), on(logs_on())),
    ]);
}

/// Writes the settings file whole: the caller gathers the current values
/// (the menu position, the toggles) — a missing key keeps its default.
/// The file's own comment lines are kept, ahead of the values.
pub fn save(lines: &[(String, String)]) {
    use std::io::Write as _;
    let path = settings_file();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let mut comments: Vec<String> = Vec::new();
    if let Ok(old) = std::fs::read_to_string(&path) {
        comments = old
            .lines()
            .filter(|line| line.trim_start().starts_with('#'))
            .map(|line| line.trim_end().to_owned())
            .collect();
    }
    let mut text = String::new();
    if comments.is_empty() {
        text.push_str("# CptnTrainer settings\n");
    } else {
        for comment in &comments {
            text.push_str(comment);
            text.push('\n');
        }
    }
    for (key, value) in lines {
        text.push_str(&format!("{key}={value}\n"));
    }
    if let Ok(mut file) = std::fs::File::create(&path) {
        let _ = file.write_all(text.as_bytes());
    }
}
