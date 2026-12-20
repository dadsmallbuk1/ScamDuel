//! The ScamDuel installer: puts ScamDuel into a LarpCity, VIctory Bogdy or VODKA install, and takes it out again.
//!
//! Installing does two things in the install's `bin` folder:
//! 1. Swaps the runtime (`larp.exe`, `victory-amd.exe` or `vodka.exe`) for the same release built with the ScamDuel
//!    phone hook (the patches in this repository). The original is kept beside it as `<name>.before-scamduel`.
//! 2. Copies `ScamDuel.dll` into `bin\mods`, which all three runtimes load by themselves at start.
//!
//! Uninstalling deletes `bin\mods\ScamDuel.dll` and puts the original runtime back. Nothing else is touched: no saves,
//! settings, registry or anything outside the install folder.
//!
//! The files it installs come from the `files` folder beside it, and each is checked against `files\SHA256SUMS.txt`
//! first. Run it with no arguments for the menu, or: `ScamDuel-Setup.exe (--install | --uninstall) [--yes] <folder>`.

use std::fs;
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BACKUP_SUFFIX: &str = ".before-scamduel";
const DLL: &str = "ScamDuel.dll";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Port {
    LarpCity,
    Bogdy,
    Vodka,
}

impl Port {
    fn name(self) -> &'static str {
        match self {
            Port::LarpCity => "LarpCity",
            Port::Bogdy => "VIctory Bogdy",
            Port::Vodka => "VODKA",
        }
    }
    fn version(self) -> &'static str {
        match self {
            Port::LarpCity => "1.3.1",
            Port::Bogdy => "2.5.0",
            Port::Vodka => "0.7.6",
        }
    }
    fn exe(self) -> &'static str {
        match self {
            Port::LarpCity => "larp.exe",
            Port::Bogdy => "victory-amd.exe",
            Port::Vodka => "vodka.exe",
        }
    }
    /// The patched runtime in the `files` folder.
    fn payload(self) -> String {
        match self {
            Port::LarpCity => "larpcity-1.3.1/larp.exe".into(),
            Port::Bogdy => "victory-bogdy-2.5.0/victory-amd.exe".into(),
            Port::Vodka => "vodka-0.7.6/vodka.exe".into(),
        }
    }
}

/// An install: its `bin` folder and which runtime it is.
struct Install {
    bin: PathBuf,
    port: Port,
}

impl Install {
    fn exe(&self) -> PathBuf {
        self.bin.join(self.port.exe())
    }
    fn backup(&self) -> PathBuf {
        self.bin.join(format!("{}{}", self.port.exe(), BACKUP_SUFFIX))
    }
    fn dll(&self) -> PathBuf {
        self.bin.join("mods").join(DLL)
    }
}

/// Finds the install from a folder the user gave: the install itself, its `bin` folder, or the runtime's exe.
fn find_install(given: &Path) -> Result<Install, String> {
    let given = if given.is_file() { given.parent().unwrap_or(given).to_path_buf() } else { given.to_path_buf() };
    if !given.is_dir() {
        return Err(format!("{} isn't a folder that exists.", given.display()));
    }
    let bin = if given.join("bin").is_dir() { given.join("bin") } else { given.clone() };
    for port in [Port::Vodka, Port::Bogdy, Port::LarpCity] {
        let exe = bin.join(port.exe());
        if !exe.is_file() && !bin.join(format!("{}{}", port.exe(), BACKUP_SUFFIX)).is_file() {
            continue;
        }
        if port == Port::LarpCity && exe.is_file() && !is_larpcity(&exe) {
            return Err("This looks like a larp install, but not LarpCity. ScamDuel needs LarpCity 1.3.1, VIctory Bogdy \
                        2.5.0 or VODKA 0.7.6: other runtimes don't have the phone hook it draws on."
                .into());
        }
        return Ok(Install { bin, port });
    }
    Err(format!(
        "No LarpCity (bin\\larp.exe), VIctory Bogdy (bin\\victory-amd.exe) or VODKA (bin\\vodka.exe) found in {}.",
        given.display()
    ))
}

/// LarpCity's `larp.exe` names LarpCity; the base larp and its other forks don't.
fn is_larpcity(exe: &Path) -> bool {
    let Ok(bytes) = fs::read(exe) else { return false };
    let needle = b"larpcity";
    bytes.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// The `files` folder beside this program.
fn files_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("Can't find where this program is: {e}"))?;
    let dir = exe.parent().map(|d| d.join("files")).unwrap_or_default();
    if dir.join("SHA256SUMS.txt").is_file() {
        Ok(dir)
    } else {
        Err(format!(
            "The files folder isn't beside this program ({}). Unzip the whole download, then run the installer from there.",
            dir.display()
        ))
    }
}

/// Checks a file in `files` against `SHA256SUMS.txt`, and returns its path.
fn checked(files: &Path, name: &str) -> Result<PathBuf, String> {
    let sums = fs::read_to_string(files.join("SHA256SUMS.txt")).map_err(|e| format!("Can't read SHA256SUMS.txt: {e}"))?;
    let want = sums
        .lines()
        .find_map(|l| {
            let (hash, file) = l.split_once(char::is_whitespace)?;
            (file.trim().trim_start_matches('*') == name).then(|| hash.to_ascii_lowercase())
        })
        .ok_or_else(|| format!("{name} isn't listed in SHA256SUMS.txt."))?;
    let path = files.join(name.replace('/', "\\"));
    let got = sha256_file(&path).map_err(|e| format!("Can't read {}: {e}", path.display()))?;
    if got != want {
        return Err(format!("{name} doesn't match its checksum: the download is damaged. Download it again."));
    }
    Ok(path)
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (fs::metadata(a), fs::metadata(b)) {
        (Ok(x), Ok(y)) if x.len() == y.len() => sha256_file(a).ok() == sha256_file(b).ok(),
        _ => false,
    }
}

fn in_use(e: &io::Error) -> bool {
    matches!(e.raw_os_error(), Some(5) | Some(32) | Some(33))
}

fn explain(what: &str, path: &Path, e: io::Error) -> String {
    if in_use(&e) {
        format!("Couldn't {what} {}: it's in use. Close the game (and its launcher), then try again.", path.display())
    } else {
        format!("Couldn't {what} {}: {e}", path.display())
    }
}

fn install(i: &Install, files: &Path) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let runtime = checked(files, &i.port.payload())?;
    let dll = checked(files, DLL)?;
    let exe = i.exe();
    if exe.is_file() && same_file(&exe, &runtime) {
        done.push(format!("{} already has the ScamDuel phone hook.", i.port.exe()));
    } else {
        if exe.is_file() {
            if i.backup().exists() {
                // A backup from an earlier install is the user's original: keep it, replace the current file.
                fs::remove_file(&exe).map_err(|e| explain("replace", &exe, e))?;
            } else {
                fs::rename(&exe, i.backup()).map_err(|e| explain("back up", &exe, e))?;
                done.push(format!("Your original {} is kept as {}.", i.port.exe(), i.backup().display()));
            }
        }
        fs::copy(&runtime, &exe).map_err(|e| explain("copy the runtime to", &exe, e))?;
        done.push(format!("{} {} with the ScamDuel phone hook is installed.", i.port.name(), i.port.version()));
    }
    let target = i.dll();
    fs::create_dir_all(target.parent().unwrap()).map_err(|e| explain("make", &i.bin.join("mods"), e))?;
    fs::copy(&dll, &target).map_err(|e| explain("copy ScamDuel to", &target, e))?;
    done.push(format!("ScamDuel {VERSION} is in {}.", target.display()));
    Ok(done)
}

fn uninstall(i: &Install) -> Result<Vec<String>, String> {
    let mut done = Vec::new();
    let dll = i.dll();
    if dll.exists() {
        fs::remove_file(&dll).map_err(|e| explain("delete", &dll, e))?;
        done.push(format!("Deleted {}.", dll.display()));
        // The mods folder goes too if ScamDuel was all that was in it (installing made it).
        let _ = fs::remove_dir(i.bin.join("mods"));
    }
    let exe = i.exe();
    if i.backup().is_file() {
        if exe.exists() {
            fs::remove_file(&exe).map_err(|e| explain("replace", &exe, e))?;
        }
        fs::rename(i.backup(), &exe).map_err(|e| explain("restore", &exe, e))?;
        done.push(format!("Your original {} is back.", i.port.exe()));
    } else {
        done.push(format!(
            "No {}{} backup found, so {} was left as it is.",
            i.port.exe(),
            BACKUP_SUFFIX,
            i.port.exe()
        ));
    }
    Ok(done)
}

fn status(i: &Install, files: Option<&Path>) -> &'static str {
    let hooked = files
        .and_then(|f| checked(f, &i.port.payload()).ok())
        .is_some_and(|runtime| same_file(&i.exe(), &runtime));
    match (i.dll().is_file(), hooked) {
        (true, true) => "ScamDuel is installed.",
        (true, false) => "ScamDuel.dll is there, but the runtime isn't this version's: installing again fixes it.",
        (false, true) => "The runtime has the phone hook, but ScamDuel.dll is missing: installing again fixes it.",
        (false, false) => "ScamDuel isn't installed.",
    }
}

fn ask(prompt: &str) -> String {
    print!("{prompt}");
    let _ = io::stdout().flush();
    let mut line = String::new();
    let _ = io::stdin().lock().read_line(&mut line);
    line.trim().trim_matches('"').trim().to_string()
}

fn yes(prompt: &str) -> bool {
    matches!(ask(prompt).to_ascii_lowercase().as_str(), "y" | "yes")
}

fn print_lines(r: Result<Vec<String>, String>) -> bool {
    match r {
        Ok(lines) => {
            for l in lines {
                println!("  {l}");
            }
            true
        }
        Err(e) => {
            println!("  Stopped: {e}");
            false
        }
    }
}

fn interactive() -> bool {
    println!("ScamDuel {VERSION} installer");
    println!("An online casino app for your character's phone. Free and open source: github.com/dadsmallbuk1/ScamDuel");
    println!();
    println!("Works with LarpCity 1.3.1, VIctory Bogdy 2.5.0 and VODKA 0.7.6.");
    println!("Only files in your install's bin folder are changed, and uninstalling puts them back.");
    println!();
    let files = match files_dir() {
        Ok(f) => f,
        Err(e) => {
            println!("{e}");
            return false;
        }
    };
    let i = loop {
        let given = ask("Drag your install folder onto this window (or paste its path), then press Enter:\n> ");
        if given.is_empty() {
            return true;
        }
        match find_install(Path::new(&given)) {
            Ok(i) => break i,
            Err(e) => println!("  {e}\n"),
        }
    };
    println!();
    println!("Found {} in {}", i.port.name(), i.bin.display());
    println!("{}", status(&i, Some(&files)));
    println!();
    println!("  1  Install or update ScamDuel");
    println!("  2  Uninstall ScamDuel");
    println!("  3  Quit");
    match ask("> ").as_str() {
        "1" => {
            println!();
            println!(
                "This puts {} {} with the ScamDuel phone hook in place of your {}.",
                i.port.name(),
                i.port.version(),
                i.port.exe()
            );
            println!(
                "If your install is a different version of {}, it may not start: uninstalling puts your own back.",
                i.port.name()
            );
            if !yes("Go ahead? (y/n) ") {
                return true;
            }
            let ok = print_lines(install(&i, &files));
            if ok {
                println!();
                println!("Done. Start the game as usual and open the phone: ScamDuel is on the home screen.");
            }
            ok
        }
        "2" => print_lines(uninstall(&i)),
        _ => true,
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let ok = if args.is_empty() {
        let ok = interactive();
        println!();
        let _ = ask("Press Enter to close.");
        ok
    } else {
        let mode = args.iter().find(|a| a.starts_with("--") && *a != "--yes").cloned().unwrap_or_default();
        let Some(path) = args.iter().find(|a| !a.starts_with("--")) else {
            eprintln!("Usage: ScamDuel-Setup.exe (--install | --uninstall | --status) [--yes] <install folder>");
            std::process::exit(2);
        };
        match find_install(Path::new(path)) {
            Err(e) => {
                println!("{e}");
                false
            }
            Ok(i) => {
                println!("Found {} in {}", i.port.name(), i.bin.display());
                match mode.as_str() {
                    "--install" => files_dir().and_then(|f| install(&i, &f)).map_or_else(
                        |e| {
                            println!("  Stopped: {e}");
                            false
                        },
                        |l| print_lines(Ok(l)),
                    ),
                    "--uninstall" => print_lines(uninstall(&i)),
                    "--status" => {
                        println!("{}", status(&i, files_dir().ok().as_deref()));
                        true
                    }
                    _ => {
                        eprintln!("Unknown option {mode}");
                        false
                    }
                }
            }
        }
    };
    std::process::exit(if ok { 0 } else { 1 });
}

// ---------------------------------------------------------------- SHA-256 (FIPS 180-4), for the checksums

const K: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5, 0xd807aa98,
    0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786,
    0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8,
    0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13,
    0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819,
    0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a,
    0x5b9cca4f, 0x682e6ff3, 0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
    0xc67178f2,
];

struct Sha256 {
    h: [u32; 8],
    buf: Vec<u8>,
    len: u64,
}

impl Sha256 {
    fn new() -> Self {
        Sha256 {
            h: [0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19],
            buf: Vec::with_capacity(64),
            len: 0,
        }
    }
    fn block(&mut self, b: &[u8]) {
        let mut w = [0u32; 64];
        for (i, c) in b.chunks(4).enumerate() {
            w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = self.h;
        for i in 0..64 {
            let t1 = h
                .wrapping_add(e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25))
                .wrapping_add((e & f) ^ (!e & g))
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let t2 = (a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22)).wrapping_add((a & b) ^ (a & c) ^ (b & c));
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (x, y) in self.h.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *x = x.wrapping_add(y);
        }
    }
    fn update(&mut self, mut data: &[u8]) {
        self.len += data.len() as u64;
        if !self.buf.is_empty() {
            let take = (64 - self.buf.len()).min(data.len());
            self.buf.extend_from_slice(&data[..take]);
            data = &data[take..];
            if self.buf.len() == 64 {
                let b = std::mem::take(&mut self.buf);
                self.block(&b);
            }
        }
        while data.len() >= 64 {
            self.block(&data[..64]);
            data = &data[64..];
        }
        self.buf.extend_from_slice(data);
    }
    fn hex(mut self) -> String {
        let bits = self.len * 8;
        self.update(&[0x80]);
        while self.buf.len() != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        self.h.iter().map(|x| format!("{x:08x}")).collect()
    }
}

fn sha256_file(path: &Path) -> io::Result<String> {
    let mut f = fs::File::open(path)?;
    let mut s = Sha256::new();
    let mut buf = vec![0u8; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            break;
        }
        s.update(&buf[..n]);
    }
    Ok(s.hex())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hash(b: &[u8]) -> String {
        let mut s = Sha256::new();
        s.update(b);
        s.hex()
    }

    #[test]
    fn sha256_matches_the_standard_vectors() {
        assert_eq!(hash(b""), "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855");
        assert_eq!(hash(b"abc"), "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad");
        let long = vec![b'a'; 1_000_000];
        assert_eq!(hash(&long), "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0");
    }

    #[test]
    fn install_and_uninstall_round_trip() {
        let root = std::env::temp_dir().join(format!("scamduel-installer-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        let bin = root.join("game").join("bin");
        let files = root.join("files");
        fs::create_dir_all(&bin).unwrap();
        fs::create_dir_all(files.join("vodka-0.7.6")).unwrap();
        fs::write(bin.join("vodka.exe"), b"original").unwrap();
        fs::write(files.join("vodka-0.7.6").join("vodka.exe"), b"patched").unwrap();
        fs::write(files.join(DLL), b"dll").unwrap();
        fs::write(
            files.join("SHA256SUMS.txt"),
            format!("{}  vodka-0.7.6/vodka.exe\n{}  {DLL}\n", hash(b"patched"), hash(b"dll")),
        )
        .unwrap();
        let i = find_install(&root.join("game")).unwrap();
        assert_eq!(i.port, Port::Vodka);
        install(&i, &files).unwrap();
        assert_eq!(fs::read(bin.join("vodka.exe")).unwrap(), b"patched");
        assert_eq!(fs::read(bin.join("vodka.exe.before-scamduel")).unwrap(), b"original");
        assert_eq!(fs::read(bin.join("mods").join(DLL)).unwrap(), b"dll");
        // Installing again keeps the original backup.
        install(&i, &files).unwrap();
        assert_eq!(fs::read(bin.join("vodka.exe.before-scamduel")).unwrap(), b"original");
        uninstall(&i).unwrap();
        assert_eq!(fs::read(bin.join("vodka.exe")).unwrap(), b"original");
        assert!(!bin.join("vodka.exe.before-scamduel").exists());
        assert!(!bin.join("mods").exists());
        // A damaged download is refused before anything changes.
        fs::write(files.join(DLL), b"damaged").unwrap();
        assert!(install(&i, &files).is_err());
        assert_eq!(fs::read(bin.join("vodka.exe")).unwrap(), b"original");
        let _ = fs::remove_dir_all(&root);
    }
}
