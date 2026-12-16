//! Thin wrapper around the `adb` binary plus parsers for its output.

use anyhow::{Context, Result, anyhow, bail};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

#[derive(Clone, Debug)]
pub struct Adb {
    pub path: PathBuf,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Device {
    pub serial: String,
    pub state: String,
    pub model: String,
}

impl Device {
    pub fn is_online(&self) -> bool {
        self.state == "device"
    }
    pub fn name(&self) -> &str {
        if self.model.is_empty() {
            &self.serial
        } else {
            &self.model
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EntryKind {
    Dir,
    Link,
    File,
    Other,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: EntryKind,
    pub size: u64,
    pub modified: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogLine {
    pub seq: u64,
    pub time: String,
    pub pid: u32,
    /// V D I W E F, or '-' for lines that are not log records (e.g. buffer markers).
    pub level: char,
    pub tag: String,
    pub msg: String,
}

pub const LEVELS: [char; 5] = ['V', 'D', 'I', 'W', 'E'];

pub fn level_rank(level: char) -> u8 {
    match level {
        'V' => 0,
        'D' => 1,
        'I' => 2,
        'W' => 3,
        'E' => 4,
        'F' | 'A' => 5,
        _ => 6, // markers: always shown
    }
}

/// Finds an executable on PATH.
pub fn find_in_path(name: &str) -> Option<PathBuf> {
    let exe = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_string()
    };
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).map(|d| d.join(&exe)).find(|p| p.is_file())
}

/// Quotes a string for the device's POSIX shell.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

impl Adb {
    /// Looks for adb in $ADB, PATH, $ANDROID_HOME, $ANDROID_SDK_ROOT and the default SDK locations.
    pub fn locate() -> Result<Self> {
        let exe = if cfg!(windows) { "adb.exe" } else { "adb" };
        let mut candidates: Vec<PathBuf> = Vec::new();
        if let Some(p) = std::env::var_os("ADB") {
            candidates.push(PathBuf::from(p));
        }
        if let Some(p) = find_in_path("adb") {
            candidates.push(p);
        }
        for var in ["ANDROID_HOME", "ANDROID_SDK_ROOT"] {
            if let Some(p) = std::env::var_os(var) {
                candidates.push(PathBuf::from(p).join("platform-tools").join(exe));
            }
        }
        if let Some(p) = std::env::var_os("LOCALAPPDATA") {
            candidates.push(
                PathBuf::from(p)
                    .join("Android")
                    .join("Sdk")
                    .join("platform-tools")
                    .join(exe),
            );
        }
        if let Some(h) = std::env::var_os("HOME") {
            let h = PathBuf::from(h);
            candidates.push(h.join("Android/Sdk/platform-tools").join(exe));
            candidates.push(h.join("Library/Android/sdk/platform-tools").join(exe));
        }
        candidates
            .into_iter()
            .find(|p| p.is_file())
            .map(|path| Adb { path })
            .ok_or_else(|| {
                anyhow!(
                    "adb not found.\nInstall Android SDK platform-tools and put adb on PATH, \
                     or set the ADB environment variable to the adb executable."
                )
            })
    }

    fn command(&self, serial: Option<&str>) -> Command {
        let mut c = Command::new(&self.path);
        if let Some(s) = serial {
            c.args(["-s", s]);
        }
        c.stdin(Stdio::null());
        c
    }

    fn output(&self, serial: Option<&str>, args: &[&str]) -> Result<Output> {
        self.command(serial)
            .args(args)
            .output()
            .with_context(|| format!("could not run adb {}", args.join(" ")))
    }

    /// Runs adb and returns stdout; a non-zero exit becomes an error carrying adb's message.
    pub fn run(&self, serial: Option<&str>, args: &[&str]) -> Result<String> {
        let out = self.output(serial, args)?;
        let stdout = text(&out.stdout);
        if !out.status.success() {
            let stderr = text(&out.stderr);
            let msg = if stderr.trim().is_empty() { stdout } else { stderr };
            bail!("{}", one_line(&msg));
        }
        Ok(stdout)
    }

    pub fn shell(&self, serial: &str, script: &str) -> Result<String> {
        self.run(Some(serial), &["shell", script])
    }

    pub fn devices(&self) -> Result<Vec<Device>> {
        Ok(parse_devices(&self.run(None, &["devices", "-l"])?))
    }

    pub fn device_info(&self, serial: &str) -> Result<Vec<(String, String)>> {
        let script = "getprop ro.product.manufacturer; getprop ro.product.model; \
                      getprop ro.build.version.release; getprop ro.build.version.sdk; \
                      getprop ro.product.cpu.abi; wm size 2>/dev/null; \
                      dumpsys battery 2>/dev/null | grep -m1 level; \
                      df -h /data 2>/dev/null | tail -n1; true";
        Ok(parse_info(&self.shell(serial, script)?))
    }

    pub fn packages(&self, serial: &str, third_party: bool) -> Result<Vec<String>> {
        let cmd = if third_party {
            "pm list packages -3"
        } else {
            "pm list packages"
        };
        Ok(parse_packages(&self.shell(serial, cmd)?))
    }

    /// Lists a directory. `ls` exits non-zero when some entries are unreadable,
    /// so partial output is still accepted.
    pub fn list_dir(&self, serial: &str, dir: &str) -> Result<Vec<Entry>> {
        let out = self.output(Some(serial), &["shell", &format!("ls -lA {}", sh_quote(dir))])?;
        let stdout = text(&out.stdout);
        let entries = parse_ls(&stdout);
        if out.status.success() || !entries.is_empty() {
            return Ok(entries);
        }
        let stderr = text(&out.stderr);
        let msg = if stderr.trim().is_empty() { stdout } else { stderr };
        bail!("{}", one_line(&msg))
    }

    pub fn spawn_logcat(&self, serial: &str) -> Result<Child> {
        self.command(Some(serial))
            .args(["logcat", "-v", "threadtime", "-T", "500"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("could not start adb logcat")
    }

    pub fn pidof(&self, serial: &str, pkg: &str) -> Result<Option<u32>> {
        let out = self.output(Some(serial), &["shell", &format!("pidof {}", sh_quote(pkg))])?;
        Ok(text(&out.stdout).split_whitespace().next().and_then(|p| p.parse().ok()))
    }

    pub fn install(&self, serial: &str, apk: &Path) -> Result<String> {
        let apk = apk.to_string_lossy();
        let out = self.run(Some(serial), &["install", "-r", &apk])?;
        Ok(last_line(&out))
    }

    pub fn uninstall(&self, serial: &str, pkg: &str) -> Result<String> {
        let out = self.run(Some(serial), &["uninstall", pkg])?;
        if !out.contains("Success") {
            bail!("{}", one_line(&out));
        }
        Ok(last_line(&out))
    }

    pub fn launch(&self, serial: &str, pkg: &str) -> Result<()> {
        let out = self.output(
            Some(serial),
            &[
                "shell",
                &format!("monkey -p {} -c android.intent.category.LAUNCHER 1", sh_quote(pkg)),
            ],
        )?;
        let all = text(&out.stdout) + &text(&out.stderr);
        if all.contains("No activities found") {
            bail!("{pkg} has no launcher activity");
        }
        if !out.status.success() {
            bail!("{}", one_line(&all));
        }
        Ok(())
    }

    pub fn force_stop(&self, serial: &str, pkg: &str) -> Result<()> {
        self.shell(serial, &format!("am force-stop {}", sh_quote(pkg)))
            .map(|_| ())
    }

    pub fn clear_data(&self, serial: &str, pkg: &str) -> Result<()> {
        let out = self.shell(serial, &format!("pm clear {}", sh_quote(pkg)))?;
        if !out.contains("Success") {
            bail!("{}", one_line(&out));
        }
        Ok(())
    }

    pub fn pull(&self, serial: &str, remote: &str, local: &Path) -> Result<String> {
        let local = local.to_string_lossy();
        Ok(last_line(&self.run(Some(serial), &["pull", remote, &local])?))
    }

    pub fn push(&self, serial: &str, local: &Path, remote_dir: &str) -> Result<String> {
        let local = local.to_string_lossy();
        Ok(last_line(&self.run(Some(serial), &["push", &local, remote_dir])?))
    }

    pub fn delete(&self, serial: &str, remote: &str) -> Result<()> {
        self.shell(serial, &format!("rm -rf {}", sh_quote(remote))).map(|_| ())
    }

    pub fn screenshot(&self, serial: &str, dest: &Path) -> Result<()> {
        let out = self.output(Some(serial), &["exec-out", "screencap", "-p"])?;
        if !out.status.success() || !out.stdout.starts_with(b"\x89PNG") {
            bail!("screencap failed: {}", one_line(&text(&out.stderr)));
        }
        std::fs::write(dest, &out.stdout).with_context(|| format!("could not write {}", dest.display()))
    }

    pub fn connect(&self, addr: &str) -> Result<String> {
        let out = self.run(None, &["connect", addr])?;
        if out.contains("connected to") {
            Ok(one_line(&out))
        } else {
            bail!("{}", one_line(&out))
        }
    }

    pub fn disconnect(&self, serial: &str) -> Result<String> {
        Ok(one_line(&self.run(None, &["disconnect", serial])?))
    }
}

fn text(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).replace("\r\n", "\n")
}

fn one_line(s: &str) -> String {
    let joined = s
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        .collect::<Vec<_>>()
        .join(" | ");
    if joined.chars().count() > 200 {
        joined.chars().take(200).collect::<String>() + "…"
    } else {
        joined
    }
}

fn last_line(s: &str) -> String {
    s.lines()
        .map(str::trim)
        .rfind(|l| !l.is_empty())
        .unwrap_or("")
        .to_string()
}

pub fn parse_devices(out: &str) -> Vec<Device> {
    out.lines()
        .skip_while(|l| !l.starts_with("List of devices"))
        .skip(1)
        .filter_map(|l| {
            let mut it = l.split_whitespace();
            let serial = it.next()?.to_string();
            let mut state = it.next()?.to_string();
            let mut model = String::new();
            for tok in it {
                match tok.split_once(':') {
                    Some(("model", v)) => model = v.replace('_', " "),
                    Some(_) => {}
                    // "no permissions (...)" spans several tokens
                    None if model.is_empty() && state == "no" => state = format!("no {tok}"),
                    None => {}
                }
            }
            Some(Device { serial, state, model })
        })
        .collect()
}

pub fn parse_info(out: &str) -> Vec<(String, String)> {
    let lines: Vec<&str> = out.lines().map(str::trim).collect();
    let mut info = Vec::new();
    for (i, label) in ["Manufacturer", "Model", "Android", "SDK", "CPU ABI"]
        .iter()
        .enumerate()
    {
        info.push((label.to_string(), lines.get(i).copied().unwrap_or("").to_string()));
    }
    for l in lines.iter().skip(5) {
        if let Some(v) = l.strip_prefix("Physical size:") {
            info.push(("Screen".into(), v.trim().into()));
        } else if let Some(v) = l.strip_prefix("level:") {
            info.push(("Battery".into(), format!("{}%", v.trim())));
        } else if l.starts_with('/') {
            // df -h: Filesystem Size Used Avail Use% Mounted
            let f: Vec<&str> = l.split_whitespace().collect();
            if f.len() >= 4 {
                info.push(("Storage".into(), format!("{} free of {}", f[3], f[1])));
            }
        }
    }
    info
}

pub fn parse_packages(out: &str) -> Vec<String> {
    let mut v: Vec<String> = out
        .lines()
        .filter_map(|l| l.trim().strip_prefix("package:").map(str::to_string))
        .collect();
    v.sort();
    v
}

/// Whitespace-separated tokens with their byte offsets.
fn tokens(line: &str) -> Vec<(usize, &str)> {
    let mut v = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        if c.is_whitespace() {
            if let Some(s) = start.take() {
                v.push((s, &line[s..i]));
            }
        } else if start.is_none() {
            start = Some(i);
        }
    }
    if let Some(s) = start {
        v.push((s, &line[s..]));
    }
    v
}

fn is_date(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 10 && b[4] == b'-' && b[7] == b'-' && t.chars().filter(char::is_ascii_digit).count() == 8
}

/// Parses toybox `ls -lA` output:
/// `drwxrwx--x 4 root sdcard_rw 4096 2024-01-01 12:00 Android`
pub fn parse_ls(out: &str) -> Vec<Entry> {
    let mut entries: Vec<Entry> = out
        .lines()
        .filter_map(|line| {
            let toks = tokens(line);
            let perms = toks.first()?.1;
            let kind = match perms.chars().next()? {
                'd' => EntryKind::Dir,
                'l' => EntryKind::Link,
                '-' => EntryKind::File,
                'c' | 'b' | 'p' | 's' => EntryKind::Other,
                _ => return None, // "total 12" and error lines
            };
            let di = toks.iter().position(|(_, t)| is_date(t))?;
            let (time_off, time) = *toks.get(di + 1)?;
            let mut name = line[time_off + time.len()..].trim_start().to_string();
            if kind == EntryKind::Link
                && let Some((n, _target)) = name.split_once(" -> ")
            {
                name = n.to_string();
            }
            if name.is_empty() || name == "." || name == ".." {
                return None;
            }
            let size = toks[di - 1].1.parse().unwrap_or(0);
            Some(Entry {
                name,
                kind,
                size,
                modified: format!("{} {}", toks[di].1, time),
            })
        })
        .collect();
    entries.sort_by(|a, b| {
        let rank = |e: &Entry| matches!(e.kind, EntryKind::Dir | EntryKind::Link) as u8;
        rank(b)
            .cmp(&rank(a))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    entries
}

/// Parses `logcat -v threadtime`:
/// `12-16 18:24:01.123  1234  5678 I Tag     : message`
pub fn parse_log_line(raw: &str, seq: u64) -> LogLine {
    let raw = raw.replace('\t', "    ");
    let marker = |msg: String| LogLine {
        seq,
        time: String::new(),
        pid: 0,
        level: '-',
        tag: String::new(),
        msg,
    };
    let toks = tokens(&raw);
    if toks.len() < 6 {
        return marker(raw.trim_end().to_string());
    }
    let level = toks[4].1;
    let pid = toks[2].1.parse::<u32>();
    if level.len() != 1 || pid.is_err() || toks[3].1.parse::<u32>().is_err() {
        return marker(raw.trim_end().to_string());
    }
    let rest = &raw[toks[5].0..];
    let (tag, msg) = match rest.find(": ") {
        Some(i) => (rest[..i].trim_end(), &rest[i + 2..]),
        None => match rest.strip_suffix(':') {
            Some(t) => (t.trim_end(), ""),
            None => ("", rest),
        },
    };
    LogLine {
        seq,
        time: toks[1].1.to_string(),
        pid: pid.unwrap_or(0),
        level: level.chars().next().unwrap_or('I'),
        tag: tag.to_string(),
        msg: msg.trim_end().to_string(),
    }
}

/// Case-insensitive substring test without allocating. `needle` must be lowercase ASCII-folded.
pub fn contains_ci(hay: &str, needle: &str) -> bool {
    let (h, n) = (hay.as_bytes(), needle.as_bytes());
    n.is_empty() || h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn devices() {
        let out = "* daemon not running; starting now at tcp:5037\n* daemon started successfully\n\
                   List of devices attached\n\
                   emulator-5554          device product:sdk_gphone64_x86_64 model:sdk_gphone64_x86_64 device:emu64xa transport_id:1\n\
                   R58M123ABC             unauthorized usb:1-1 transport_id:2\n\n";
        let d = parse_devices(out);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].serial, "emulator-5554");
        assert_eq!(d[0].model, "sdk gphone64 x86 64");
        assert!(d[0].is_online());
        assert_eq!(d[1].state, "unauthorized");
        assert_eq!(d[1].name(), "R58M123ABC");
    }

    #[test]
    fn ls() {
        let out = "total 48\n\
            drwxrws--- 4 u0_a1 media_rw 3452 2024-01-05 10:11 Android\n\
            -rw-rw---- 1 u0_a1 media_rw 12345 2024-01-06 09:00 my file (1).txt\n\
            lrwxrwxrwx 1 root root 21 2009-01-01 00:00 sdcard -> /storage/self/primary\n\
            crw-rw-rw- 1 root root 1,   3 2024-01-01 00:00 null\n\
            drwxrwx--x 2 root root 4096 2024-01-05 10:11 DCIM\n";
        let e = parse_ls(out);
        let names: Vec<&str> = e.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["Android", "DCIM", "sdcard", "my file (1).txt", "null"]);
        assert_eq!(e[3].size, 12345);
        assert_eq!(e[2].kind, EntryKind::Link);
        assert_eq!(e[4].kind, EntryKind::Other);
        assert_eq!(e[0].modified, "2024-01-05 10:11");
    }

    #[test]
    fn logcat() {
        let l = parse_log_line(
            "12-16 18:24:01.123  1234  5678 I ActivityManager: Start proc com.foo",
            7,
        );
        assert_eq!(
            (l.pid, l.level, l.tag.as_str(), l.msg.as_str()),
            (1234, 'I', "ActivityManager", "Start proc com.foo")
        );
        assert_eq!(l.time, "18:24:01.123");
        let l = parse_log_line("12-16 18:24:01.123  1234  5678 E chatty  : uid=1000 a: b", 8);
        assert_eq!((l.tag.as_str(), l.msg.as_str()), ("chatty", "uid=1000 a: b"));
        let m = parse_log_line("--------- beginning of main", 9);
        assert_eq!(m.level, '-');
        assert_eq!(level_rank(m.level), 6);
    }

    #[test]
    fn info() {
        let out = "Google\nPixel 7\n14\n34\narm64-v8a\nPhysical size: 1080x2400\n  level: 87\n/dev/block/dm-5  110G  20G  90G  19% /data\n";
        let i = parse_info(out);
        assert_eq!(i[1], ("Model".to_string(), "Pixel 7".to_string()));
        assert!(i.contains(&("Battery".to_string(), "87%".to_string())));
        assert!(i.contains(&("Screen".to_string(), "1080x2400".to_string())));
        assert!(i.contains(&("Storage".to_string(), "90G free of 110G".to_string())));
    }

    #[test]
    fn quoting_and_search() {
        assert_eq!(sh_quote("it's"), r"'it'\''s'");
        assert!(contains_ci("ActivityManager", "activity"));
        assert!(!contains_ci("abc", "abd"));
        assert_eq!(parse_packages("package:b.app\npackage:a.app\n"), ["a.app", "b.app"]);
    }

    /// Runs against a real device: `cargo test -- --ignored live`
    #[test]
    #[ignore]
    fn live() {
        let adb = Adb::locate().unwrap();
        let devs = adb.devices().unwrap();
        let d = devs.iter().find(|d| d.is_online()).expect("no online device");
        let info = adb.device_info(&d.serial).unwrap();
        println!("{info:?}");
        assert!(!info[3].1.is_empty(), "SDK missing");
        let pkgs = adb.packages(&d.serial, false).unwrap();
        assert!(pkgs.iter().any(|p| p == "com.android.settings"));
        let files = adb.list_dir(&d.serial, "/sdcard/").unwrap();
        println!("{files:?}");
        assert!(files.iter().any(|e| e.name == "Download"));
        let root = adb.list_dir(&d.serial, "/").unwrap();
        assert!(root.iter().any(|e| e.name == "system"));

        // push -> list -> pull -> delete, with a name that needs quoting
        let tmp = std::env::temp_dir().join("lazyadb test's file.txt");
        std::fs::write(&tmp, "hello from lazyadb").unwrap();
        adb.push(&d.serial, &tmp, "/sdcard/Download/").unwrap();
        let dl = adb.list_dir(&d.serial, "/sdcard/Download/").unwrap();
        assert!(
            dl.iter().any(|e| e.name == "lazyadb test's file.txt" && e.size == 18),
            "{dl:?}"
        );
        let back = std::env::temp_dir().join("lazyadb-pulled");
        let _ = std::fs::create_dir(&back);
        adb.pull(&d.serial, "/sdcard/Download/lazyadb test's file.txt", &back)
            .unwrap();
        assert_eq!(
            std::fs::read_to_string(back.join("lazyadb test's file.txt")).unwrap(),
            "hello from lazyadb"
        );
        adb.delete(&d.serial, "/sdcard/Download/lazyadb test's file.txt")
            .unwrap();
        let dl = adb.list_dir(&d.serial, "/sdcard/Download/").unwrap();
        assert!(!dl.iter().any(|e| e.name.starts_with("lazyadb")));

        // launch -> pidof -> force stop
        adb.launch(&d.serial, "com.android.settings").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(1500));
        assert!(adb.pidof(&d.serial, "com.android.settings").unwrap().is_some());
        adb.force_stop(&d.serial, "com.android.settings").unwrap();
        assert!(adb.launch(&d.serial, "com.android.providers.settings").is_err());

        let shot = std::env::temp_dir().join("lazyadb-shot.png");
        adb.screenshot(&d.serial, &shot).unwrap();
        assert!(std::fs::metadata(&shot).unwrap().len() > 1000);
    }
}
