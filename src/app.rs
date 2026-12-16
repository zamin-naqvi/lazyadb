//! App state, background jobs and key handling.

use crate::adb::{self, Adb, Device, Entry, EntryKind, LogLine};
use crate::ui;
use anyhow::Result;
use ratatui::DefaultTerminal;
use ratatui::crossterm::event::{self, Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers};
use ratatui::widgets::{ListState, TableState};
use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const LOG_CAP: usize = 20_000;
const DEVICE_POLL: Duration = Duration::from_secs(2);
pub const STATUS_TTL: Duration = Duration::from_secs(6);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tab {
    Devices,
    Logcat,
    Apps,
    Files,
}

impl Tab {
    pub const ALL: [Tab; 4] = [Tab::Devices, Tab::Logcat, Tab::Apps, Tab::Files];
    pub fn title(self) -> &'static str {
        match self {
            Tab::Devices => "Devices",
            Tab::Logcat => "Logcat",
            Tab::Apps => "Apps",
            Tab::Files => "Files",
        }
    }
    pub fn index(self) -> usize {
        Tab::ALL.iter().position(|t| *t == self).unwrap_or(0)
    }
    fn offset(self, d: isize) -> Tab {
        Tab::ALL[(self.index() as isize + d).rem_euclid(4) as usize]
    }
}

pub enum Msg {
    Devices(Result<Vec<Device>, String>),
    Info(String, Result<Vec<(String, String)>, String>),
    Packages(String, Result<Vec<String>, String>),
    Files(String, String, Result<Vec<Entry>, String>),
    Log(u64, String),
    LogEnded(u64),
    AppPid(String, Option<u32>),
    Status(String, bool),
    ReloadApps,
    ReloadFiles,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum InputKind {
    LogFilter,
    AppFilter,
    InstallApk,
    PushFile,
    Connect,
}

pub enum Action {
    Uninstall(String),
    ClearData(String),
    Delete(String),
}

pub enum Mode {
    Normal,
    Help,
    Input { kind: InputKind, buf: String },
    Confirm { action: Action, prompt: String },
}

pub struct LogView {
    pub lines: VecDeque<LogLine>,
    next_seq: u64,
    pub filter: String,
    pub min_level: u8,
    pub follow: bool,
    anchor: u64,
    pub pid: Option<(u32, String)>,
    generation: u64,
    child: Option<Child>,
}

impl LogView {
    fn new() -> Self {
        LogView {
            lines: VecDeque::new(),
            next_seq: 0,
            filter: String::new(),
            min_level: 0,
            follow: true,
            anchor: 0,
            pid: None,
            generation: 0,
            child: None,
        }
    }

    pub fn push(&mut self, raw: &str) {
        self.lines.push_back(adb::parse_log_line(raw, self.next_seq));
        self.next_seq += 1;
        if self.lines.len() > LOG_CAP {
            self.lines.pop_front();
        }
    }

    /// Indices into `lines` that pass the level, app and text filters.
    pub fn visible(&self) -> Vec<usize> {
        let needle = self.filter.to_ascii_lowercase();
        let pid = self.pid.as_ref().map(|(p, _)| *p);
        self.lines
            .iter()
            .enumerate()
            .filter(|(_, l)| {
                adb::level_rank(l.level) >= self.min_level
                    && pid.is_none_or(|p| l.pid == p)
                    && (needle.is_empty() || adb::contains_ci(&l.tag, &needle) || adb::contains_ci(&l.msg, &needle))
            })
            .map(|(i, _)| i)
            .collect()
    }

    /// First visible row for a viewport of `height` rows.
    pub fn top(&self, vis: &[usize], height: usize) -> usize {
        let max = vis.len().saturating_sub(height);
        if self.follow {
            max
        } else {
            vis.partition_point(|&i| self.lines[i].seq < self.anchor).min(max)
        }
    }

    fn scroll(&mut self, delta: isize, height: usize) {
        let vis = self.visible();
        if vis.is_empty() {
            return;
        }
        let max = vis.len().saturating_sub(height);
        let top = self.top(&vis, height) as isize;
        let new = top.saturating_add(delta).clamp(0, max as isize) as usize;
        if delta > 0 && new >= max {
            self.follow = true;
        } else {
            self.follow = false;
            self.anchor = self.lines[vis[new]].seq;
        }
    }

    fn toggle_pause(&mut self, height: usize) {
        if self.follow {
            let vis = self.visible();
            let top = self.top(&vis, height);
            self.anchor = vis.get(top).map_or(self.next_seq, |&i| self.lines[i].seq);
            self.follow = false;
        } else {
            self.follow = true;
        }
    }

    fn stop(&mut self) {
        if let Some(mut c) = self.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for LogView {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct App {
    adb: Adb,
    tx: Sender<Msg>,
    rx: Receiver<Msg>,
    pub tab: Tab,
    pub mode: Mode,
    pub quit: bool,

    pub devices: Vec<Device>,
    pub device_state: ListState,
    pub active: Option<String>,
    pub info: Vec<(String, String)>,
    polling: bool,
    last_poll: Instant,
    pub devices_loaded: bool,

    pub log: LogView,
    pub log_height: usize,

    pub packages: Vec<String>,
    pub third_party: bool,
    pub app_filter: String,
    pub app_state: ListState,
    pub apps_loading: bool,

    pub cwd: String,
    pub entries: Vec<Entry>,
    pub file_state: TableState,
    pub files_loading: bool,
    select_after_load: Option<String>,

    pub status: String,
    pub status_err: bool,
    pub status_at: Option<Instant>,
}

impl App {
    pub fn new(adb: Adb) -> Self {
        let (tx, rx) = mpsc::channel();
        App {
            adb,
            tx,
            rx,
            tab: Tab::Devices,
            mode: Mode::Normal,
            quit: false,
            devices: Vec::new(),
            device_state: ListState::default(),
            active: None,
            info: Vec::new(),
            polling: false,
            last_poll: Instant::now(),
            devices_loaded: false,
            log: LogView::new(),
            log_height: 20,
            packages: Vec::new(),
            third_party: true,
            app_filter: String::new(),
            app_state: ListState::default(),
            apps_loading: false,
            cwd: "/sdcard/".into(),
            entries: Vec::new(),
            file_state: TableState::default(),
            files_loading: false,
            select_after_load: None,
            status: String::new(),
            status_err: false,
            status_at: None,
        }
    }

    pub fn run(mut self, terminal: &mut DefaultTerminal) -> Result<()> {
        self.poll_devices();
        while !self.quit {
            self.tick();
            terminal.draw(|f| ui::draw(f, &mut self))?;
            if event::poll(Duration::from_millis(50))?
                && let Event::Key(k) = event::read()?
                && k.kind == KeyEventKind::Press
            {
                self.on_key(k);
            }
        }
        self.log.stop();
        Ok(())
    }

    /// Applies finished background work and starts the periodic device poll.
    pub fn tick(&mut self) {
        while let Ok(m) = self.rx.try_recv() {
            self.on_msg(m);
        }
        if !self.polling && self.last_poll.elapsed() >= DEVICE_POLL {
            self.poll_devices();
        }
    }

    // ---------- helpers ----------

    fn spawn<F>(&self, job: F)
    where
        F: FnOnce(&Adb, &Sender<Msg>) + Send + 'static,
    {
        let adb = self.adb.clone();
        let tx = self.tx.clone();
        std::thread::spawn(move || job(&adb, &tx));
    }

    pub fn set_status(&mut self, msg: impl Into<String>, err: bool) {
        self.status = msg.into();
        self.status_err = err;
        self.status_at = Some(Instant::now());
    }

    fn require_device(&mut self) -> Option<String> {
        if self.active.is_none() {
            self.set_status("No device selected. Pick one in the Devices tab (1).", true);
        }
        self.active.clone()
    }

    pub fn active_device(&self) -> Option<&Device> {
        let s = self.active.as_deref()?;
        self.devices.iter().find(|d| d.serial == s)
    }

    pub fn visible_apps(&self) -> Vec<&str> {
        let needle = self.app_filter.to_ascii_lowercase();
        self.packages
            .iter()
            .map(String::as_str)
            .filter(|p| adb::contains_ci(p, &needle))
            .collect()
    }

    fn selected_app(&self) -> Option<String> {
        let vis = self.visible_apps();
        self.app_state
            .selected()
            .and_then(|i| vis.get(i))
            .map(|s| s.to_string())
    }

    fn selected_entry(&self) -> Option<&Entry> {
        self.file_state.selected().and_then(|i| self.entries.get(i))
    }

    // ---------- background requests ----------

    fn poll_devices(&mut self) {
        self.polling = true;
        self.last_poll = Instant::now();
        self.spawn(|adb, tx| {
            let _ = tx.send(Msg::Devices(adb.devices().map_err(|e| e.to_string())));
        });
    }

    fn load_info(&self, serial: String) {
        self.spawn(move |adb, tx| {
            let r = adb.device_info(&serial).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Info(serial, r));
        });
    }

    fn load_packages(&mut self) {
        let Some(serial) = self.active.clone() else { return };
        self.apps_loading = true;
        let third = self.third_party;
        self.spawn(move |adb, tx| {
            let r = adb.packages(&serial, third).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Packages(serial, r));
        });
    }

    fn load_dir(&mut self, path: String) {
        let Some(serial) = self.active.clone() else { return };
        self.files_loading = true;
        self.spawn(move |adb, tx| {
            let r = adb.list_dir(&serial, &path).map_err(|e| e.to_string());
            let _ = tx.send(Msg::Files(serial, path, r));
        });
    }

    fn start_logcat(&mut self, serial: &str) {
        self.log.stop();
        self.log.generation += 1;
        let generation = self.log.generation;
        match self.adb.spawn_logcat(serial) {
            Ok(mut child) => {
                if let Some(stdout) = child.stdout.take() {
                    let tx = self.tx.clone();
                    std::thread::spawn(move || {
                        for line in BufReader::new(stdout).split(b'\n') {
                            let Ok(bytes) = line else { break };
                            let s = String::from_utf8_lossy(&bytes).trim_end_matches('\r').to_string();
                            if tx.send(Msg::Log(generation, s)).is_err() {
                                return;
                            }
                        }
                        let _ = tx.send(Msg::LogEnded(generation));
                    });
                }
                self.log.child = Some(child);
            }
            Err(e) => self.set_status(e.to_string(), true),
        }
    }

    fn select_device(&mut self, serial: String) {
        self.active = Some(serial.clone());
        self.info.clear();
        self.log.lines.clear();
        self.log.pid = None;
        self.log.follow = true;
        self.packages.clear();
        self.entries.clear();
        self.cwd = "/sdcard/".into();
        self.load_info(serial.clone());
        self.start_logcat(&serial);
        self.load_packages();
        self.load_dir(self.cwd.clone());
        let name = self.active_device().map(|d| d.name().to_string()).unwrap_or(serial);
        self.set_status(format!("Connected to {name}"), false);
    }

    fn on_msg(&mut self, m: Msg) {
        match m {
            Msg::Devices(r) => {
                self.polling = false;
                self.devices_loaded = true;
                match r {
                    Ok(list) => self.update_devices(list),
                    Err(e) => self.set_status(e, true),
                }
            }
            Msg::Info(serial, r) => {
                if self.active.as_deref() == Some(&serial) {
                    match r {
                        Ok(info) => self.info = info,
                        Err(e) => self.set_status(e, true),
                    }
                }
            }
            Msg::Packages(serial, r) => {
                if self.active.as_deref() == Some(&serial) {
                    self.apps_loading = false;
                    match r {
                        Ok(p) => {
                            self.packages = p;
                            let len = self.visible_apps().len();
                            let sel = self.app_state.selected().map(|i| i.min(len.saturating_sub(1)));
                            self.app_state.select(if len == 0 { None } else { sel.or(Some(0)) });
                        }
                        Err(e) => self.set_status(e, true),
                    }
                }
            }
            Msg::Files(serial, path, r) => {
                if self.active.as_deref() == Some(&serial) {
                    self.files_loading = false;
                    match r {
                        Ok(entries) => {
                            let keep = if path == self.cwd {
                                self.file_state.selected()
                            } else {
                                None
                            };
                            self.cwd = path;
                            self.entries = entries;
                            let want = self.select_after_load.take();
                            let idx = want
                                .and_then(|n| self.entries.iter().position(|e| e.name == n))
                                .or(keep.map(|i| i.min(self.entries.len().saturating_sub(1))))
                                .or(Some(0));
                            self.file_state.select(if self.entries.is_empty() { None } else { idx });
                        }
                        Err(e) => {
                            self.select_after_load = None;
                            self.set_status(e, true);
                        }
                    }
                }
            }
            Msg::Log(generation, line) => {
                if generation == self.log.generation {
                    self.log.push(&line);
                }
            }
            Msg::LogEnded(generation) => {
                if generation == self.log.generation && self.active.is_some() {
                    self.log.child = None;
                    self.set_status("logcat stopped (press r in Logcat to restart)", true);
                }
            }
            Msg::AppPid(pkg, pid) => match pid {
                Some(p) => {
                    self.log.pid = Some((p, pkg.clone()));
                    self.log.follow = true;
                    self.tab = Tab::Logcat;
                    self.set_status(format!("Showing logs for {pkg} (pid {p}). Press x to show all."), false);
                }
                None => self.set_status(format!("{pkg} is not running. Launch it with Enter first."), true),
            },
            Msg::Status(s, err) => self.set_status(s, err),
            Msg::ReloadApps => self.load_packages(),
            Msg::ReloadFiles => self.load_dir(self.cwd.clone()),
        }
    }

    fn update_devices(&mut self, list: Vec<Device>) {
        let selected_serial = self
            .device_state
            .selected()
            .and_then(|i| self.devices.get(i))
            .map(|d| d.serial.clone());
        self.devices = list;
        let idx = selected_serial
            .and_then(|s| self.devices.iter().position(|d| d.serial == s))
            .or(if self.devices.is_empty() { None } else { Some(0) });
        self.device_state.select(idx);

        if let Some(active) = self.active.clone()
            && !self.devices.iter().any(|d| d.serial == active && d.is_online())
        {
            self.active = None;
            self.log.stop();
            self.info.clear();
            self.set_status(format!("{active} disconnected"), true);
        }
        if self.active.is_none()
            && let Some(d) = self.devices.iter().find(|d| d.is_online())
        {
            let serial = d.serial.clone();
            self.select_device(serial);
        }
    }

    // ---------- keys ----------

    pub fn on_key(&mut self, k: KeyEvent) {
        if k.modifiers.contains(KeyModifiers::CONTROL) && k.code == KeyCode::Char('c') {
            self.quit = true;
            return;
        }
        match std::mem::replace(&mut self.mode, Mode::Normal) {
            Mode::Normal => self.on_normal_key(k),
            Mode::Help => {}
            Mode::Confirm { action, prompt } => match k.code {
                KeyCode::Char('y') | KeyCode::Char('Y') | KeyCode::Enter => self.run_action(action),
                KeyCode::Char('n') | KeyCode::Char('N') | KeyCode::Esc => {}
                _ => self.mode = Mode::Confirm { action, prompt },
            },
            Mode::Input { kind, mut buf } => match k.code {
                KeyCode::Esc => {
                    if matches!(kind, InputKind::LogFilter | InputKind::AppFilter) {
                        self.apply_live(kind, "");
                    }
                }
                KeyCode::Enter => self.submit(kind, buf),
                KeyCode::Backspace => {
                    buf.pop();
                    self.apply_live(kind, &buf);
                    self.mode = Mode::Input { kind, buf };
                }
                KeyCode::Char(c) => {
                    buf.push(c);
                    self.apply_live(kind, &buf);
                    self.mode = Mode::Input { kind, buf };
                }
                _ => self.mode = Mode::Input { kind, buf },
            },
        }
    }

    fn apply_live(&mut self, kind: InputKind, text: &str) {
        match kind {
            InputKind::LogFilter => self.log.filter = text.to_string(),
            InputKind::AppFilter => {
                self.app_filter = text.to_string();
                let empty = self.visible_apps().is_empty();
                self.app_state.select(if empty { None } else { Some(0) });
            }
            _ => {}
        }
    }

    fn submit(&mut self, kind: InputKind, buf: String) {
        let value = buf.trim().trim_matches(|c| c == '"' || c == '\'').to_string();
        match kind {
            InputKind::LogFilter | InputKind::AppFilter => {}
            InputKind::Connect => {
                if value.is_empty() {
                    return;
                }
                let addr = if value.contains(':') {
                    value
                } else {
                    format!("{value}:5555")
                };
                self.set_status(format!("Connecting to {addr}…"), false);
                self.spawn(move |adb, tx| {
                    let msg = match adb.connect(&addr) {
                        Ok(s) => Msg::Status(s, false),
                        Err(e) => Msg::Status(e.to_string(), true),
                    };
                    let _ = tx.send(msg);
                });
                self.poll_devices();
            }
            InputKind::InstallApk => {
                let Some(serial) = self.require_device() else { return };
                let path = PathBuf::from(&value);
                if !path.is_file() {
                    self.set_status(format!("File not found: {value}"), true);
                    return;
                }
                self.set_status(format!("Installing {}…", file_name(&path)), false);
                self.spawn(move |adb, tx| {
                    let msg = match adb.install(&serial, &path) {
                        Ok(_) => Msg::Status(format!("Installed {}", file_name(&path)), false),
                        Err(e) => Msg::Status(format!("Install failed: {e}"), true),
                    };
                    let _ = tx.send(msg);
                    let _ = tx.send(Msg::ReloadApps);
                });
            }
            InputKind::PushFile => {
                let Some(serial) = self.require_device() else { return };
                let path = PathBuf::from(&value);
                if !path.exists() {
                    self.set_status(format!("Not found: {value}"), true);
                    return;
                }
                let dest = self.cwd.clone();
                self.set_status(format!("Pushing {} to {dest}…", file_name(&path)), false);
                self.spawn(move |adb, tx| {
                    let msg = match adb.push(&serial, &path, &dest) {
                        Ok(s) => Msg::Status(format!("Pushed {}: {s}", file_name(&path)), false),
                        Err(e) => Msg::Status(format!("Push failed: {e}"), true),
                    };
                    let _ = tx.send(msg);
                    let _ = tx.send(Msg::ReloadFiles);
                });
            }
        }
    }

    fn run_action(&mut self, action: Action) {
        let Some(serial) = self.require_device() else { return };
        match action {
            Action::Uninstall(pkg) => {
                self.set_status(format!("Uninstalling {pkg}…"), false);
                self.spawn(move |adb, tx| {
                    let msg = match adb.uninstall(&serial, &pkg) {
                        Ok(_) => Msg::Status(format!("Uninstalled {pkg}"), false),
                        Err(e) => Msg::Status(format!("Uninstall failed: {e}"), true),
                    };
                    let _ = tx.send(msg);
                    let _ = tx.send(Msg::ReloadApps);
                });
            }
            Action::ClearData(pkg) => self.spawn(move |adb, tx| {
                let msg = match adb.clear_data(&serial, &pkg) {
                    Ok(()) => Msg::Status(format!("Cleared data for {pkg}"), false),
                    Err(e) => Msg::Status(format!("Clear data failed: {e}"), true),
                };
                let _ = tx.send(msg);
            }),
            Action::Delete(path) => self.spawn(move |adb, tx| {
                let msg = match adb.delete(&serial, &path) {
                    Ok(()) => Msg::Status(format!("Deleted {path}"), false),
                    Err(e) => Msg::Status(format!("Delete failed: {e}"), true),
                };
                let _ = tx.send(msg);
                let _ = tx.send(Msg::ReloadFiles);
            }),
        }
    }

    fn on_normal_key(&mut self, k: KeyEvent) {
        match k.code {
            KeyCode::Char('q') => self.quit = true,
            KeyCode::Char('?') => self.mode = Mode::Help,
            KeyCode::Char(c @ '1'..='4') => self.tab = Tab::ALL[(c as u8 - b'1') as usize],
            KeyCode::Tab => self.tab = self.tab.offset(1),
            KeyCode::BackTab => self.tab = self.tab.offset(-1),
            KeyCode::Char('m') => self.mirror(),
            KeyCode::Char('S') => self.screenshot(),
            _ => match self.tab {
                Tab::Devices => self.devices_key(k),
                Tab::Logcat => self.logcat_key(k),
                Tab::Apps => self.apps_key(k),
                Tab::Files => self.files_key(k),
            },
        }
    }

    fn devices_key(&mut self, k: KeyEvent) {
        if let Some(d) = nav_delta(&k) {
            self.device_state
                .select(moved(self.device_state.selected(), self.devices.len(), d));
            return;
        }
        let selected = self.device_state.selected().and_then(|i| self.devices.get(i)).cloned();
        match k.code {
            KeyCode::Enter => match selected {
                Some(d) if d.is_online() => self.select_device(d.serial),
                Some(d) if d.state == "unauthorized" => {
                    self.set_status("Unauthorized: accept the USB debugging prompt on the phone.", true)
                }
                Some(d) => self.set_status(format!("{} is {}", d.serial, d.state), true),
                None => {}
            },
            KeyCode::Char('c') => {
                self.mode = Mode::Input {
                    kind: InputKind::Connect,
                    buf: String::new(),
                }
            }
            KeyCode::Char('x') => {
                if let Some(d) = selected {
                    self.spawn(move |adb, tx| {
                        let msg = match adb.disconnect(&d.serial) {
                            Ok(s) => Msg::Status(s, false),
                            Err(e) => Msg::Status(e.to_string(), true),
                        };
                        let _ = tx.send(msg);
                    });
                }
            }
            KeyCode::Char('r') => {
                self.poll_devices();
                if let Some(s) = self.active.clone() {
                    self.load_info(s);
                }
            }
            _ => {}
        }
    }

    fn logcat_key(&mut self, k: KeyEvent) {
        let h = self.log_height.max(1) as isize;
        match k.code {
            KeyCode::Char('/') => {
                self.mode = Mode::Input {
                    kind: InputKind::LogFilter,
                    buf: self.log.filter.clone(),
                }
            }
            KeyCode::Char('l') => self.log.min_level = (self.log.min_level + 1) % adb::LEVELS.len() as u8,
            KeyCode::Char(' ') => self.log.toggle_pause(h as usize),
            KeyCode::Char('c') => self.log.lines.clear(),
            KeyCode::Char('x') => self.log.pid = None,
            KeyCode::Up | KeyCode::Char('k') => self.log.scroll(-1, h as usize),
            KeyCode::Down | KeyCode::Char('j') => self.log.scroll(1, h as usize),
            KeyCode::PageUp => self.log.scroll(-h, h as usize),
            KeyCode::PageDown => self.log.scroll(h, h as usize),
            KeyCode::Home | KeyCode::Char('g') => self.log.scroll(isize::MIN / 2, h as usize),
            KeyCode::End | KeyCode::Char('G') => self.log.follow = true,
            KeyCode::Char('r') => {
                if let Some(s) = self.require_device() {
                    self.log.lines.clear();
                    self.start_logcat(&s);
                    self.set_status("logcat restarted", false);
                }
            }
            _ => {}
        }
    }

    fn apps_key(&mut self, k: KeyEvent) {
        if let Some(d) = nav_delta(&k) {
            let len = self.visible_apps().len();
            self.app_state.select(moved(self.app_state.selected(), len, d));
            return;
        }
        match k.code {
            KeyCode::Char('/') => {
                self.mode = Mode::Input {
                    kind: InputKind::AppFilter,
                    buf: self.app_filter.clone(),
                }
            }
            KeyCode::Char('a') => {
                self.third_party = !self.third_party;
                self.app_state.select(None);
                self.load_packages();
            }
            KeyCode::Char('r') => self.load_packages(),
            KeyCode::Char('i') => {
                self.mode = Mode::Input {
                    kind: InputKind::InstallApk,
                    buf: String::new(),
                }
            }
            _ => {}
        }
        let Some(pkg) = self.selected_app() else { return };
        let Some(serial) = self.active.clone() else { return };
        match k.code {
            KeyCode::Enter | KeyCode::Char('o') => {
                self.set_status(format!("Launching {pkg}…"), false);
                self.spawn(move |adb, tx| {
                    let msg = match adb.launch(&serial, &pkg) {
                        Ok(()) => Msg::Status(format!("Launched {pkg}"), false),
                        Err(e) => Msg::Status(e.to_string(), true),
                    };
                    let _ = tx.send(msg);
                });
            }
            KeyCode::Char('s') => self.spawn(move |adb, tx| {
                let msg = match adb.force_stop(&serial, &pkg) {
                    Ok(()) => Msg::Status(format!("Force-stopped {pkg}"), false),
                    Err(e) => Msg::Status(e.to_string(), true),
                };
                let _ = tx.send(msg);
            }),
            KeyCode::Char('u') => {
                self.mode = Mode::Confirm {
                    prompt: format!("Uninstall {pkg}?"),
                    action: Action::Uninstall(pkg),
                }
            }
            KeyCode::Char('c') => {
                self.mode = Mode::Confirm {
                    prompt: format!("Clear all data for {pkg}? This deletes its accounts, settings and files."),
                    action: Action::ClearData(pkg),
                }
            }
            KeyCode::Char('L') => self.spawn(move |adb, tx| {
                let pid = adb.pidof(&serial, &pkg).ok().flatten();
                let _ = tx.send(Msg::AppPid(pkg, pid));
            }),
            _ => {}
        }
    }

    fn files_key(&mut self, k: KeyEvent) {
        let is_nav_letter = matches!(k.code, KeyCode::Char('h') | KeyCode::Char('l'));
        if !is_nav_letter && let Some(d) = nav_delta(&k) {
            self.file_state
                .select(moved(self.file_state.selected(), self.entries.len(), d));
            return;
        }
        match k.code {
            KeyCode::Enter | KeyCode::Right | KeyCode::Char('l') => {
                if let Some(e) = self.selected_entry().cloned() {
                    match e.kind {
                        EntryKind::Dir | EntryKind::Link => self.load_dir(format!("{}{}/", self.cwd, e.name)),
                        _ => self.set_status("That's a file. Press p to pull it to this PC.", false),
                    }
                }
            }
            KeyCode::Backspace | KeyCode::Left | KeyCode::Char('h') => {
                if let Some((parent, name)) = parent_dir(&self.cwd) {
                    self.select_after_load = Some(name);
                    self.load_dir(parent);
                }
            }
            KeyCode::Char('~') => self.load_dir("/sdcard/".into()),
            KeyCode::Char('r') => self.load_dir(self.cwd.clone()),
            KeyCode::Char('u') => {
                self.mode = Mode::Input {
                    kind: InputKind::PushFile,
                    buf: String::new(),
                }
            }
            KeyCode::Char('p') => {
                let Some(serial) = self.require_device() else { return };
                let Some(e) = self.selected_entry().cloned() else {
                    return;
                };
                let remote = format!("{}{}", self.cwd, e.name);
                let local = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
                self.set_status(format!("Pulling {}…", e.name), false);
                self.spawn(move |adb, tx| {
                    let msg = match adb.pull(&serial, &remote, &local) {
                        Ok(_) => Msg::Status(format!("Pulled {} to {}", e.name, local.display()), false),
                        Err(err) => Msg::Status(format!("Pull failed: {err}"), true),
                    };
                    let _ = tx.send(msg);
                });
            }
            KeyCode::Char('d') => {
                if let Some(e) = self.selected_entry() {
                    let path = format!("{}{}", self.cwd, e.name);
                    let what = if e.kind == EntryKind::Dir {
                        "folder and everything in it"
                    } else {
                        "file"
                    };
                    self.mode = Mode::Confirm {
                        prompt: format!("Delete {what} {path}? This can't be undone."),
                        action: Action::Delete(path),
                    };
                }
            }
            _ => {}
        }
    }

    fn mirror(&mut self) {
        let Some(serial) = self.require_device() else { return };
        let Some(scrcpy) = adb::find_in_path("scrcpy") else {
            self.set_status(
                "scrcpy not found. Install it (winget install Genymobile.scrcpy, brew install scrcpy, apt install scrcpy), then restart lazyadb.",
                true,
            );
            return;
        };
        let spawned = Command::new(scrcpy)
            .args(["-s", &serial])
            .env("ADB", &self.adb.path) // same adb as us, so the server isn't restarted
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        match spawned {
            Ok(_) => self.set_status("Opened screen mirror (scrcpy) in a new window", false),
            Err(e) => self.set_status(format!("Could not start scrcpy: {e}"), true),
        }
    }

    fn screenshot(&mut self) {
        let Some(serial) = self.require_device() else { return };
        let secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let safe: String = serial
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        let dest = std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(format!("screenshot-{safe}-{secs}.png"));
        self.set_status("Taking screenshot…", false);
        self.spawn(move |adb, tx| {
            let msg = match adb.screenshot(&serial, &dest) {
                Ok(()) => Msg::Status(format!("Saved {}", dest.display()), false),
                Err(e) => Msg::Status(e.to_string(), true),
            };
            let _ = tx.send(msg);
        });
    }
}

fn file_name(p: &std::path::Path) -> String {
    p.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| p.display().to_string())
}

fn nav_delta(k: &KeyEvent) -> Option<isize> {
    match k.code {
        KeyCode::Up | KeyCode::Char('k') => Some(-1),
        KeyCode::Down | KeyCode::Char('j') => Some(1),
        KeyCode::PageUp => Some(-10),
        KeyCode::PageDown => Some(10),
        KeyCode::Home | KeyCode::Char('g') => Some(isize::MIN / 2),
        KeyCode::End | KeyCode::Char('G') => Some(isize::MAX / 2),
        _ => None,
    }
}

fn moved(sel: Option<usize>, len: usize, d: isize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cur = sel.unwrap_or(0) as isize;
    Some(cur.saturating_add(d).clamp(0, len as isize - 1) as usize)
}

/// "/sdcard/DCIM/" -> ("/sdcard/", "DCIM"). None at "/".
pub fn parent_dir(dir: &str) -> Option<(String, String)> {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let i = trimmed.rfind('/')?;
    Some((trimmed[..=i].to_string(), trimmed[i + 1..].to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parents() {
        assert_eq!(parent_dir("/sdcard/DCIM/"), Some(("/sdcard/".into(), "DCIM".into())));
        assert_eq!(parent_dir("/sdcard/"), Some(("/".into(), "sdcard".into())));
        assert_eq!(parent_dir("/"), None);
    }

    #[test]
    fn moving() {
        assert_eq!(moved(None, 0, 1), None);
        assert_eq!(moved(Some(0), 5, -1), Some(0));
        assert_eq!(moved(Some(3), 5, isize::MAX / 2), Some(4));
    }

    #[test]
    fn log_scroll_and_follow() {
        let mut v = LogView::new();
        for i in 0..100 {
            v.push(&format!("12-16 18:24:01.123  1  2 I Tag: line {i}"));
        }
        let vis = v.visible();
        assert_eq!(v.top(&vis, 10), 90);
        v.scroll(-5, 10);
        assert!(!v.follow);
        assert_eq!(v.top(&v.visible(), 10), 85);
        // new lines don't move a paused view
        v.push("12-16 18:24:01.123  1  2 I Tag: new");
        assert_eq!(v.top(&v.visible(), 10), 85);
        v.scroll(100, 10);
        assert!(v.follow);
        v.filter = "line 4".into();
        assert_eq!(v.visible().len(), 11);
        v.min_level = 4;
        assert!(v.visible().is_empty());
    }
}
