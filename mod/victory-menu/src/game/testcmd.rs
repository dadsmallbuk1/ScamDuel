//! Test hook (ScamDuel, not upstream; only with `SCAMDUEL_TEST_COMMANDS=1`): every 250 ms reads
//! `command.txt` in the trainer's folder, deletes it and runs its lines:
//! `where` (the player's place), `warp x y z`, `ahead metres` (a hop along
//! the way the player faces). Each answer is appended to `replies.txt`.

use std::time::Duration;

fn run(line: &str) -> String {
    super::actions::TEST_WORLD.store(true, std::sync::atomic::Ordering::Relaxed);
    let words: Vec<&str> = line.split_whitespace().collect();
    let num = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok());
    let answer = match words.first().copied() {
        Some("where") => match super::actions::position() {
            Some(p) => Ok(format!("{:.1} {:.1} {:.1}", p[0], p[1], p[2])),
            None => Err("no position".to_owned()),
        },
        Some("warp") => match (num(1), num(2), num(3)) {
            (Some(x), Some(y), Some(z)) => {
                super::actions::warp([x, y, z], 500).unwrap_or(Err("no teleport".to_owned()))
            }
            _ => Err("warp x y z".to_owned()),
        },
        Some("ahead") => match (num(1), super::actions::position(), super::actions::heading()) {
            (Some(d), Some(p), Some(h)) => {
                super::actions::warp([p[0] + h[0] * d, p[1] + h[1] * d, p[2]], 500)
                    .unwrap_or(Err("no teleport".to_owned()))
            }
            _ => Err("ahead metres (needs position and heading)".to_owned()),
        },
        // `god 1` / `god 0`: the menu's God mode (kept up by the trainer while on).
        Some("god") => match num(1) {
            Some(v) => match super::actions::apply("player.god", crate::model::Value::Bool(v != 0.0)) {
                Some(Ok(m)) => Ok(m.unwrap_or_default()),
                Some(Err(e)) => Err(e),
                None => Err("no game yet".to_owned()),
            },
            None => Err("god 0|1".to_owned()),
        },
        // `hour 22`: the menu's time of day; `clock 0|1`: the clock stands still (0) or runs.
        Some(w @ ("hour" | "clock")) => match num(1) {
            Some(v) => {
                let done = if w == "hour" {
                    super::actions::apply("time.hour", crate::model::Value::Number(f64::from(v)))
                } else {
                    super::actions::apply("time.paused", crate::model::Value::Bool(v == 0.0))
                };
                match done {
                    Some(Ok(m)) => Ok(m.unwrap_or_default()),
                    Some(Err(e)) => Err(e),
                    None => Err("no game yet".to_owned()),
                }
            }
            None => Err("hour 0-23 | clock 0|1".to_owned()),
        },
        // `casino add|spin [anywhere]|status|reload`: the slot machine proof of concept.
        Some("casino") => super::casino::command(&words[1..]),
        // `phone status|press <button>|dump <png>`: the casino app on the game's phone (LarpCity's phone hook).
        Some("phone") => super::casino_phone::command(&words[1..]),
        _ => Err("unknown".to_owned()),
    };
    match answer {
        Ok(a) => format!("ok {line}: {a}"),
        Err(e) => format!("err {line}: {e}"),
    }
}

pub(crate) fn start() {
    // Off in normal play: only the automated tests turn it on.
    if std::env::var("SCAMDUEL_TEST_COMMANDS").as_deref() != Ok("1") {
        return;
    }
    let _ = std::thread::Builder::new().name("cptn-testcmd".into()).spawn(|| {
        loop {
            std::thread::sleep(Duration::from_millis(250));
            let dir = crate::settings::dir();
            let cmd = dir.join("command.txt");
            let Ok(text) = std::fs::read_to_string(&cmd) else { continue };
            let _ = std::fs::remove_file(&cmd);
            let mut out = String::new();
            for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
                out.push_str(&run(line));
                out.push('\n');
            }
            use std::io::Write as _;
            if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(dir.join("replies.txt")) {
                let _ = f.write_all(out.as_bytes());
            }
        }
    });
}
