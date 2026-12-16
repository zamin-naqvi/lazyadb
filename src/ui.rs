//! Rendering.

use crate::adb::{EntryKind, LEVELS, LogLine};
use crate::app::{App, InputKind, Mode, STATUS_TTL, Tab};
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Flex, Layout, Rect};
use ratatui::style::{Color, Modifier, Style, Stylize};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Clear, List, ListItem, Paragraph, Row, Table, Tabs, Wrap};

const ACCENT: Color = Color::Green;

fn dim() -> Style {
    Style::new().fg(Color::DarkGray)
}

fn selected() -> Style {
    Style::new().bg(Color::Rgb(40, 60, 45)).add_modifier(Modifier::BOLD)
}

fn panel(title: impl Into<Line<'static>>) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(ACCENT))
        .title(title.into().bold())
}

pub fn draw(f: &mut Frame, app: &mut App) {
    let [header, body, footer] =
        Layout::vertical([Constraint::Length(1), Constraint::Min(3), Constraint::Length(1)]).areas(f.area());
    draw_header(f, app, header);
    match app.tab {
        Tab::Devices => draw_devices(f, app, body),
        Tab::Logcat => draw_logcat(f, app, body),
        Tab::Apps => draw_apps(f, app, body),
        Tab::Files => draw_files(f, app, body),
    }
    draw_footer(f, app, footer);
    match &app.mode {
        Mode::Normal => {}
        Mode::Help => draw_help(f),
        Mode::Input { kind, buf } => draw_input(f, *kind, buf),
        Mode::Confirm { prompt, .. } => draw_confirm(f, prompt),
    }
}

fn draw_header(f: &mut Frame, app: &App, area: Rect) {
    let device = match app.active_device() {
        Some(d) => Line::from(vec![
            Span::styled("● ", Style::new().fg(ACCENT)),
            d.name().bold(),
            Span::styled(format!("  {} ", d.serial), dim()),
        ]),
        None => Line::from(Span::styled("○ no device ", dim())),
    };
    let [brand, tabs_area, right] = Layout::horizontal([
        Constraint::Length(10),
        Constraint::Min(0),
        Constraint::Length(device.width() as u16),
    ])
    .areas(area);
    f.render_widget(
        Span::styled(" lazyadb ", Style::new().fg(Color::Black).bg(ACCENT).bold()),
        brand,
    );
    let titles = Tab::ALL
        .iter()
        .enumerate()
        .map(|(i, t)| format!(" {} {} ", i + 1, t.title()));
    let tabs = Tabs::new(titles)
        .select(app.tab.index())
        .style(Style::new().fg(Color::Gray))
        .highlight_style(
            Style::new()
                .fg(ACCENT)
                .add_modifier(Modifier::BOLD | Modifier::REVERSED),
        )
        .divider("")
        .padding("", " ");
    f.render_widget(tabs, tabs_area);
    f.render_widget(Paragraph::new(device).alignment(Alignment::Right), right);
}

fn draw_footer(f: &mut Frame, app: &App, area: Rect) {
    let fresh = app.status_at.is_some_and(|t| t.elapsed() < STATUS_TTL);
    let line = if fresh {
        let style = if app.status_err {
            Style::new().fg(Color::Red)
        } else {
            Style::new().fg(ACCENT)
        };
        Line::from(Span::styled(format!(" {}", app.status), style))
    } else {
        let keys: &[(&str, &str)] = match app.tab {
            Tab::Devices => &[
                ("↑↓", "move"),
                ("Enter", "use device"),
                ("c", "connect Wi-Fi"),
                ("x", "disconnect"),
                ("m", "mirror"),
                ("S", "screenshot"),
            ],
            Tab::Logcat => &[
                ("/", "filter"),
                ("l", "level"),
                ("space", "pause"),
                ("c", "clear"),
                ("x", "all apps"),
                ("↑↓ PgUp PgDn", "scroll"),
                ("G", "follow"),
            ],
            Tab::Apps => &[
                ("/", "filter"),
                ("a", "all/user apps"),
                ("Enter", "launch"),
                ("s", "stop"),
                ("u", "uninstall"),
                ("c", "clear data"),
                ("i", "install APK"),
                ("L", "app logs"),
            ],
            Tab::Files => &[
                ("Enter", "open"),
                ("⌫", "up"),
                ("~", "/sdcard"),
                ("p", "pull"),
                ("u", "push"),
                ("d", "delete"),
                ("r", "refresh"),
            ],
        };
        let mut spans = vec![Span::raw(" ")];
        for (k, v) in keys.iter().chain([("?", "help"), ("q", "quit")].iter()) {
            spans.push(Span::styled(*k, Style::new().fg(ACCENT).bold()));
            spans.push(Span::styled(format!(" {v}  "), dim()));
        }
        Line::from(spans)
    };
    f.render_widget(Paragraph::new(line), area);
}

fn draw_devices(f: &mut Frame, app: &mut App, area: Rect) {
    let [left, right] = Layout::horizontal([Constraint::Percentage(50), Constraint::Percentage(50)]).areas(area);
    let block = panel(format!(" Devices ({}) ", app.devices.len()));
    if app.devices.is_empty() {
        let msg = if app.devices_loaded {
            vec![
                Line::from("No devices found.".bold()),
                Line::from(""),
                Line::from("• Plug in a phone with USB debugging turned on"),
                Line::from("• Start an emulator from Android Studio"),
                Line::from(vec![
                    Span::raw("• Press "),
                    Span::styled("c", Style::new().fg(ACCENT).bold()),
                    Span::raw(" to connect over Wi-Fi"),
                ]),
            ]
        } else {
            vec![Line::from("Looking for devices…")]
        };
        f.render_widget(Paragraph::new(msg).block(block).wrap(Wrap { trim: false }), left);
    } else {
        let items: Vec<ListItem> = app
            .devices
            .iter()
            .map(|d| {
                let active = app.active.as_deref() == Some(d.serial.as_str());
                let state = match d.state.as_str() {
                    "device" => Style::new().fg(ACCENT),
                    "unauthorized" | "authorizing" => Style::new().fg(Color::Yellow),
                    _ => Style::new().fg(Color::Red),
                };
                ListItem::new(Line::from(vec![
                    Span::styled(if active { "● " } else { "  " }, Style::new().fg(ACCENT)),
                    Span::raw(d.name().to_string()).bold(),
                    Span::styled(format!("  {}  ", d.serial), dim()),
                    Span::styled(d.state.clone(), state),
                ]))
            })
            .collect();
        let list = List::new(items)
            .block(block)
            .highlight_style(selected())
            .highlight_symbol("▶ ");
        f.render_stateful_widget(list, left, &mut app.device_state);
    }

    let lines: Vec<Line> = if app.active.is_none() {
        vec![Line::styled("Select a device and press Enter.", dim())]
    } else if app.info.is_empty() {
        vec![Line::styled("Loading…", dim())]
    } else {
        app.info
            .iter()
            .map(|(k, v)| Line::from(vec![Span::styled(format!("{k:<14}"), dim()), Span::raw(v.clone())]))
            .collect()
    };
    f.render_widget(Paragraph::new(lines).block(panel(" Device info ")), right);
}

fn level_color(level: char) -> Color {
    match level {
        'V' => Color::Gray,
        'D' => Color::Cyan,
        'I' => Color::Green,
        'W' => Color::Yellow,
        'E' | 'F' | 'A' => Color::Red,
        _ => Color::DarkGray,
    }
}

fn log_line(l: &LogLine) -> Line<'static> {
    if l.level == '-' {
        return Line::styled(l.msg.clone(), dim());
    }
    let c = level_color(l.level);
    Line::from(vec![
        Span::styled(format!("{} ", l.time), dim()),
        Span::styled(format!("{:>6} ", l.pid), dim()),
        Span::styled(format!(" {} ", l.level), Style::new().fg(Color::Black).bg(c).bold()),
        Span::styled(format!(" {:<22.22} ", l.tag), Style::new().fg(c)),
        Span::raw(l.msg.clone()),
    ])
}

fn draw_logcat(f: &mut Frame, app: &mut App, area: Rect) {
    let vis = app.log.visible();
    let mut title = vec![
        Span::raw(" Logcat ").bold(),
        Span::styled(format!("{} lines ", vis.len()), dim()),
    ];
    title.push(Span::styled(
        format!("· level ≥ {} ", LEVELS[app.log.min_level as usize]),
        Style::new().fg(level_color(LEVELS[app.log.min_level as usize])),
    ));
    if let Some((pid, pkg)) = &app.log.pid {
        title.push(Span::styled(
            format!("· app {pkg} ({pid}) "),
            Style::new().fg(Color::Magenta),
        ));
    }
    if !app.log.filter.is_empty() {
        title.push(Span::styled(
            format!("· “{}” ", app.log.filter),
            Style::new().fg(Color::Yellow),
        ));
    }
    title.push(if app.log.follow {
        Span::styled("· ▼ live ", Style::new().fg(ACCENT))
    } else {
        Span::styled("· ⏸ paused ", Style::new().fg(Color::Yellow))
    });
    let block = panel(Line::from(title));
    let inner = block.inner(area);
    f.render_widget(block, area);
    let h = inner.height as usize;
    app.log_height = h.max(1);

    if app.active.is_none() {
        f.render_widget(Paragraph::new(Line::styled("No device selected.", dim())), inner);
        return;
    }
    if vis.is_empty() {
        let msg = if app.log.lines.is_empty() {
            "Waiting for log lines…"
        } else {
            "No lines match the current filters."
        };
        f.render_widget(Paragraph::new(Line::styled(msg, dim())), inner);
        return;
    }
    let top = app.log.top(&vis, h);
    let lines: Vec<Line> = vis[top..(top + h).min(vis.len())]
        .iter()
        .map(|&i| log_line(&app.log.lines[i]))
        .collect();
    f.render_widget(Paragraph::new(lines), inner);
}

fn draw_apps(f: &mut Frame, app: &mut App, area: Rect) {
    let (items, count): (Vec<ListItem>, usize) = {
        let vis = app.visible_apps();
        (vis.iter().map(|p| ListItem::new(p.to_string())).collect(), vis.len())
    };
    let kind = if app.third_party { "user-installed" } else { "all" };
    let mut title = vec![
        Span::raw(" Apps ").bold(),
        Span::styled(format!("{kind} · {count} "), dim()),
    ];
    if !app.app_filter.is_empty() {
        title.push(Span::styled(
            format!("· “{}” ", app.app_filter),
            Style::new().fg(Color::Yellow),
        ));
    }
    let block = panel(Line::from(title));
    if items.is_empty() {
        let msg = if app.active.is_none() {
            "No device selected."
        } else if app.apps_loading {
            "Loading apps…"
        } else {
            "No apps match."
        };
        f.render_widget(Paragraph::new(Line::styled(msg, dim())).block(block), area);
        return;
    }
    let list = List::new(items)
        .block(block)
        .highlight_style(selected())
        .highlight_symbol("▶ ");
    f.render_stateful_widget(list, area, &mut app.app_state);
}

fn human_size(n: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < UNITS.len() - 1 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{n} B")
    } else {
        format!("{v:.1} {}", UNITS[u])
    }
}

fn draw_files(f: &mut Frame, app: &mut App, area: Rect) {
    let mut title = vec![
        Span::raw(" Files ").bold(),
        Span::styled(format!("{} ", app.cwd), Style::new().fg(Color::Cyan)),
    ];
    if app.files_loading {
        title.push(Span::styled("loading… ", dim()));
    }
    let block = panel(Line::from(title));
    if app.entries.is_empty() {
        let msg = if app.active.is_none() {
            "No device selected."
        } else if app.files_loading {
            "Loading…"
        } else {
            "Empty folder."
        };
        f.render_widget(Paragraph::new(Line::styled(msg, dim())).block(block), area);
        return;
    }
    let rows: Vec<Row> = app
        .entries
        .iter()
        .map(|e| {
            let (name, style, size) = match e.kind {
                EntryKind::Dir => (
                    format!("{}/", e.name),
                    Style::new().fg(Color::Blue).bold(),
                    String::new(),
                ),
                EntryKind::Link => (format!("{}@", e.name), Style::new().fg(Color::Cyan), String::new()),
                EntryKind::File => (e.name.clone(), Style::new(), human_size(e.size)),
                EntryKind::Other => (e.name.clone(), dim(), String::new()),
            };
            Row::new(vec![
                Cell::from(Span::styled(name, style)),
                Cell::from(Line::from(size).alignment(Alignment::Right)),
                Cell::from(Span::styled(e.modified.clone(), dim())),
            ])
        })
        .collect();
    let table = Table::new(
        rows,
        [Constraint::Min(20), Constraint::Length(10), Constraint::Length(17)],
    )
    .header(Row::new(["Name", "      Size", "Modified"]).style(dim()))
    .column_spacing(2)
    .block(block)
    .row_highlight_style(selected())
    .highlight_symbol("▶ ");
    f.render_stateful_widget(table, area, &mut app.file_state);
}

fn popup(f: &mut Frame, w: u16, h: u16) -> Rect {
    let area = f.area();
    let [v] = Layout::vertical([Constraint::Length(h.min(area.height))])
        .flex(Flex::Center)
        .areas(area);
    let [r] = Layout::horizontal([Constraint::Length(w.min(area.width))])
        .flex(Flex::Center)
        .areas(v);
    f.render_widget(Clear, r);
    r
}

fn draw_input(f: &mut Frame, kind: InputKind, buf: &str) {
    let title = match kind {
        InputKind::LogFilter => " Filter logs by tag or text ",
        InputKind::AppFilter => " Filter apps ",
        InputKind::InstallApk => " Install APK: path on this computer ",
        InputKind::PushFile => " Push to device: path on this computer ",
        InputKind::Connect => " Connect over Wi-Fi: host[:port] ",
    };
    let r = popup(f, 70, 5);
    let lines = vec![
        Line::from(vec![
            Span::raw(buf.to_string()),
            Span::styled("█", Style::new().fg(ACCENT)),
        ]),
        Line::from(""),
        Line::styled("Enter confirm · Esc cancel", dim()),
    ];
    f.render_widget(Paragraph::new(lines).block(panel(title)), r);
}

fn draw_confirm(f: &mut Frame, prompt: &str) {
    let r = popup(f, 64, 6);
    let lines = vec![
        Line::from(prompt.to_string()),
        Line::from(""),
        Line::from(vec![
            Span::styled("y", Style::new().fg(Color::Red).bold()),
            Span::raw(" yes   "),
            Span::styled("n", Style::new().fg(ACCENT).bold()),
            Span::raw(" no"),
        ]),
    ];
    let block = Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(Style::new().fg(Color::Red))
        .title(" Confirm ".bold());
    f.render_widget(Paragraph::new(lines).wrap(Wrap { trim: true }).block(block), r);
}

fn draw_help(f: &mut Frame) {
    let sections: &[(&str, &[(&str, &str)])] = &[
        (
            "Everywhere",
            &[
                ("1-4 / Tab", "switch tab"),
                ("m", "mirror screen (scrcpy)"),
                ("S", "screenshot to current folder"),
                ("?", "help"),
                ("q / Ctrl-C", "quit"),
            ],
        ),
        (
            "Devices",
            &[
                ("Enter", "use selected device"),
                ("c", "connect over Wi-Fi"),
                ("x", "disconnect Wi-Fi device"),
                ("r", "refresh"),
            ],
        ),
        (
            "Logcat",
            &[
                ("/", "filter by tag or text"),
                ("l", "cycle minimum level V D I W E"),
                ("space", "pause / resume"),
                ("↑↓ PgUp PgDn g", "scroll"),
                ("G", "jump to live"),
                ("c", "clear"),
                ("x", "drop app filter"),
                ("r", "restart logcat"),
            ],
        ),
        (
            "Apps",
            &[
                ("/", "filter"),
                ("a", "user apps / all apps"),
                ("Enter", "launch"),
                ("s", "force stop"),
                ("u", "uninstall"),
                ("c", "clear data"),
                ("i", "install APK"),
                ("L", "show this app's logs"),
            ],
        ),
        (
            "Files",
            &[
                ("Enter / →", "open folder"),
                ("⌫ / ←", "go up"),
                ("~", "go to /sdcard"),
                ("p", "pull to current folder"),
                ("u", "push a file here"),
                ("d", "delete"),
                ("r", "refresh"),
            ],
        ),
    ];
    let mut lines = Vec::new();
    for (name, keys) in sections {
        lines.push(Line::styled(name.to_string(), Style::new().fg(ACCENT).bold()));
        for (k, v) in keys.iter() {
            lines.push(Line::from(vec![
                Span::styled(format!("  {k:<16}"), Style::new().bold()),
                Span::styled(v.to_string(), dim()),
            ]));
        }
        lines.push(Line::from(""));
    }
    lines.push(Line::styled("Press any key to close", dim()));
    let r = popup(f, 56, lines.len() as u16 + 2);
    f.render_widget(Paragraph::new(lines).block(panel(" Keys ")), r);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adb::Adb;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;

    fn render(app: &mut App) -> String {
        let mut t = Terminal::new(TestBackend::new(110, 24)).unwrap();
        t.draw(|f| draw(f, app)).unwrap();
        let buf = t.backend().buffer().clone();
        let mut s = String::new();
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                s.push_str(buf[(x, y)].symbol());
            }
            s.push('\n');
        }
        s
    }

    #[test]
    fn renders_every_tab_without_device() {
        let mut app = App::new(Adb { path: "adb".into() });
        for tab in Tab::ALL {
            app.tab = tab;
            let out = render(&mut app);
            assert!(out.contains("lazyadb"));
        }
        app.mode = Mode::Help;
        assert!(render(&mut app).contains("Keys"));
    }

    /// End-to-end against a real device, printing each screen: `cargo test -- --ignored live_ui --nocapture`
    #[test]
    #[ignore]
    fn live_ui() {
        use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
        let key = |app: &mut App, c: KeyCode| app.on_key(KeyEvent::new(c, KeyModifiers::NONE));
        let wait = |app: &mut App, ms: u64| {
            let end = std::time::Instant::now() + std::time::Duration::from_millis(ms);
            while std::time::Instant::now() < end {
                app.tick();
                std::thread::sleep(std::time::Duration::from_millis(20));
            }
        };
        let mut app = App::new(Adb::locate().unwrap());
        wait(&mut app, 2500);
        assert!(app.active.is_some(), "no device auto-selected");
        println!("{}", render(&mut app));

        key(&mut app, KeyCode::Char('2'));
        key(&mut app, KeyCode::Char('l'));
        key(&mut app, KeyCode::Char('l'));
        println!("{}", render(&mut app));
        assert!(!app.log.lines.is_empty(), "no logcat lines");

        key(&mut app, KeyCode::Char('3'));
        key(&mut app, KeyCode::Char('a'));
        wait(&mut app, 1500);
        key(&mut app, KeyCode::Char('/'));
        for c in "settings".chars() {
            key(&mut app, KeyCode::Char(c));
        }
        key(&mut app, KeyCode::Enter);
        println!("{}", render(&mut app));
        assert!(app.visible_apps().contains(&"com.android.settings"));

        key(&mut app, KeyCode::Char('4'));
        let dcim = app.entries.iter().position(|e| e.name == "Download").unwrap();
        app.file_state.select(Some(dcim));
        key(&mut app, KeyCode::Enter);
        wait(&mut app, 800);
        assert_eq!(app.cwd, "/sdcard/Download/");
        key(&mut app, KeyCode::Backspace);
        wait(&mut app, 800);
        assert_eq!(app.cwd, "/sdcard/");
        assert_eq!(app.entries[app.file_state.selected().unwrap()].name, "Download");
        println!("{}", render(&mut app));
    }

    #[test]
    fn renders_logcat_lines() {
        let mut app = App::new(Adb { path: "adb".into() });
        app.active = Some("emulator-5554".into());
        app.tab = Tab::Logcat;
        app.log
            .push("12-16 18:24:01.123  1234  5678 E AndroidRuntime: FATAL EXCEPTION: main");
        let out = render(&mut app);
        assert!(out.contains("FATAL EXCEPTION"), "{out}");
    }
}
