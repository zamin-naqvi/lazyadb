//! Records README screenshots (PNG) and a demo GIF by driving the real app against a
//! connected device and rasterizing ratatui's buffer.
//!
//! cargo test --release record_demo -- --ignored --nocapture

use crate::adb::Adb;
use crate::app::{App, Tab};
use crate::ui;
use fontdue::{Font, FontSettings, Metrics};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ratatui::style::{Color, Modifier};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

const COLS: u16 = 118;
const ROWS: u16 = 30;
const PX: f32 = 16.0;
const PAD: usize = 32;
const BAR: usize = 38;
const INSET: usize = 14;
const RADIUS: f32 = 12.0;

type Rgb = [u8; 3];
const TERM_BG: Rgb = [0x0d, 0x11, 0x17];
const BAR_BG: Rgb = [0x16, 0x1b, 0x22];
const FG: Rgb = [0xd6, 0xdd, 0xe6];

fn rgb(c: Color, default: Rgb) -> Rgb {
    match c {
        Color::Reset => default,
        Color::Black => [0x0d, 0x11, 0x17],
        Color::Red | Color::LightRed => [0xf8, 0x51, 0x49],
        Color::Green | Color::LightGreen => [0x3f, 0xb9, 0x50],
        Color::Yellow | Color::LightYellow => [0xd2, 0x99, 0x22],
        Color::Blue | Color::LightBlue => [0x58, 0xa6, 0xff],
        Color::Magenta | Color::LightMagenta => [0xbc, 0x8c, 0xff],
        Color::Cyan | Color::LightCyan => [0x39, 0xc5, 0xcf],
        Color::Gray => [0xb1, 0xba, 0xc4],
        Color::DarkGray => [0x6e, 0x76, 0x81],
        Color::White => [0xf0, 0xf6, 0xfc],
        Color::Rgb(r, g, b) => [r, g, b],
        Color::Indexed(_) => default,
    }
}

#[derive(Clone, PartialEq)]
struct Img {
    w: usize,
    h: usize,
    data: Vec<u8>,
}

impl Img {
    fn new(w: usize, h: usize) -> Self {
        Img {
            w,
            h,
            data: vec![0; w * h * 3],
        }
    }
    fn blend(&mut self, x: isize, y: isize, c: Rgb, a: f32) {
        if x < 0 || y < 0 || x as usize >= self.w || y as usize >= self.h || a <= 0.0 {
            return;
        }
        let i = (y as usize * self.w + x as usize) * 3;
        let a = a.min(1.0);
        for k in 0..3 {
            self.data[i + k] = (self.data[i + k] as f32 * (1.0 - a) + c[k] as f32 * a).round() as u8;
        }
    }
    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, c: Rgb) {
        for yy in y..(y + h).min(self.h) {
            for xx in x..(x + w).min(self.w) {
                let i = (yy * self.w + xx) * 3;
                self.data[i..i + 3].copy_from_slice(&c);
            }
        }
    }
    /// Rounded rectangle; `bottom` = round the bottom corners too.
    fn round_rect(&mut self, x: usize, y: usize, w: usize, h: usize, r: f32, c: Rgb, bottom: bool) {
        for yy in y..y + h {
            for xx in x..x + w {
                let (fx, fy) = (xx as f32 + 0.5, yy as f32 + 0.5);
                let cx = fx.clamp(x as f32 + r, (x + w) as f32 - r);
                let top_band = fy < y as f32 + r;
                let bot_band = bottom && fy > (y + h) as f32 - r;
                let cy = if top_band {
                    y as f32 + r
                } else if bot_band {
                    (y + h) as f32 - r
                } else {
                    fy
                };
                let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
                self.blend(xx as isize, yy as isize, c, (r - d + 0.5).clamp(0.0, 1.0));
            }
        }
    }
    fn circle(&mut self, cx: f32, cy: f32, r: f32, c: Rgb) {
        for yy in (cy - r - 1.0) as isize..=(cy + r + 1.0) as isize {
            for xx in (cx - r - 1.0) as isize..=(cx + r + 1.0) as isize {
                let d = ((xx as f32 + 0.5 - cx).powi(2) + (yy as f32 + 0.5 - cy).powi(2)).sqrt();
                self.blend(xx, yy, c, (r - d + 0.5).clamp(0.0, 1.0));
            }
        }
    }
}

struct Painter {
    fonts: [Font; 3], // regular, bold, symbols
    cw: usize,
    ch: usize,
    baseline: usize,
    cache: HashMap<(char, bool), (usize, Metrics, Vec<u8>)>,
    missing: std::collections::BTreeSet<char>,
}

impl Painter {
    fn load() -> Option<Self> {
        let dir = PathBuf::from(r"C:\Windows\Fonts");
        let load = |n: &str| -> Option<Font> {
            Font::from_bytes(std::fs::read(dir.join(n)).ok()?, FontSettings::default()).ok()
        };
        let fonts = [load("consola.ttf")?, load("consolab.ttf")?, load("seguisym.ttf")?];
        let cw = fonts[0].metrics('M', PX).advance_width.round() as usize;
        let lm = fonts[0].horizontal_line_metrics(PX)?;
        let ch = (PX * 1.35).round() as usize;
        let baseline = ((ch as f32 - (lm.ascent - lm.descent)) / 2.0 + lm.ascent).round() as usize;
        Some(Painter {
            fonts,
            cw,
            ch,
            baseline,
            cache: HashMap::new(),
            missing: Default::default(),
        })
    }

    fn size(&self) -> (usize, usize) {
        let w = PAD * 2 + INSET * 2 + COLS as usize * self.cw;
        let h = PAD * 2 + BAR + INSET + ROWS as usize * self.ch + INSET / 2;
        (w, h)
    }

    fn glyph(&mut self, c: char, bold: bool) -> &(usize, Metrics, Vec<u8>) {
        let fonts = &self.fonts;
        if fonts[0].lookup_glyph_index(c) == 0 && fonts[2].lookup_glyph_index(c) == 0 {
            self.missing.insert(c);
        }
        self.cache.entry((c, bold)).or_insert_with(|| {
            let idx = if fonts[0].lookup_glyph_index(c) != 0 {
                if bold { 1 } else { 0 }
            } else {
                2
            };
            let px = if idx == 2 { PX * 0.85 } else { PX };
            let (m, bmp) = fonts[idx].rasterize(c, px);
            (idx, m, bmp)
        })
    }

    fn text(&mut self, img: &mut Img, x: usize, y: usize, s: &str, c: Rgb, bold: bool) {
        for (i, ch) in s.chars().enumerate() {
            self.char_at(img, x + i * self.cw, y, ch, c, bold);
        }
    }

    fn char_at(&mut self, img: &mut Img, x0: usize, y0: usize, c: char, fg: Rgb, bold: bool) {
        let (cw, ch) = (self.cw, self.ch);
        if c == ' ' {
            return;
        }
        if c == '█' {
            img.fill(x0, y0, cw, ch, fg);
            return;
        }
        if let Some(segs) = box_segments(c) {
            draw_box(img, x0, y0, cw, ch, segs, fg);
            return;
        }
        let baseline = self.baseline;
        let (_, m, bmp) = self.glyph(c, bold).clone();
        let gx = x0 as isize + m.xmin as isize + ((cw as isize - m.advance_width.round() as isize) / 2).max(0);
        let gy = y0 as isize + baseline as isize - (m.ymin as isize + m.height as isize);
        for yy in 0..m.height {
            for xx in 0..m.width {
                let a = bmp[yy * m.width + xx] as f32 / 255.0;
                img.blend(gx + xx as isize, gy + yy as isize, fg, a);
            }
        }
    }

    fn render(&mut self, buf: &Buffer) -> Img {
        let (w, h) = self.size();
        let mut img = Img::new(w, h);
        // background gradient
        for y in 0..h {
            let t = y as f32 / h as f32;
            let c = [
                (0x24 as f32 * (1.0 - t) + 0x10 as f32 * t) as u8,
                (0x2f as f32 * (1.0 - t) + 0x16 as f32 * t) as u8,
                (0x4a as f32 * (1.0 - t) + 0x22 as f32 * t) as u8,
            ];
            img.fill(0, y, w, 1, c);
        }
        let (wx, wy, ww, wh) = (PAD, PAD, w - PAD * 2, h - PAD * 2);
        img.round_rect(wx, wy, ww, wh, RADIUS, TERM_BG, true);
        img.round_rect(wx, wy, ww, BAR, RADIUS, BAR_BG, false);
        img.fill(wx, wy + BAR - 1, ww, 1, [0x30, 0x36, 0x3d]);
        for (i, c) in [[0xff, 0x5f, 0x57], [0xfe, 0xbc, 0x2e], [0x28, 0xc8, 0x40]]
            .iter()
            .enumerate()
        {
            img.circle((wx + 22 + i * 22) as f32, (wy + BAR / 2) as f32, 6.5, *c);
        }
        let title = "lazyadb";
        let tx = wx + (ww - title.len() * self.cw) / 2;
        self.text(&mut img, tx, wy + (BAR - self.ch) / 2, title, [0x8b, 0x94, 0x9e], false);

        let (ox, oy) = (wx + INSET, wy + BAR + INSET / 2);
        for y in 0..buf.area.height {
            for x in 0..buf.area.width {
                let cell = &buf[(x, y)];
                let mut fg = rgb(cell.fg, FG);
                let mut bg = rgb(cell.bg, TERM_BG);
                if cell.modifier.contains(Modifier::REVERSED) {
                    std::mem::swap(&mut fg, &mut bg);
                }
                let (px, py) = (ox + x as usize * self.cw, oy + y as usize * self.ch);
                if bg != TERM_BG {
                    img.fill(px, py, self.cw, self.ch, bg);
                }
                if let Some(c) = cell.symbol().chars().next() {
                    self.char_at(&mut img, px, py, c, fg, cell.modifier.contains(Modifier::BOLD));
                }
            }
        }
        img
    }
}

/// (left, right, up, down, rounded)
fn box_segments(c: char) -> Option<(bool, bool, bool, bool, bool)> {
    Some(match c {
        '─' => (true, true, false, false, false),
        '│' => (false, false, true, true, false),
        '╭' => (false, true, false, true, true),
        '╮' => (true, false, false, true, true),
        '╰' => (false, true, true, false, true),
        '╯' => (true, false, true, false, true),
        '┌' => (false, true, false, true, false),
        '┐' => (true, false, false, true, false),
        '└' => (false, true, true, false, false),
        '┘' => (true, false, true, false, false),
        '├' => (false, true, true, true, false),
        '┤' => (true, false, true, true, false),
        '┬' => (true, true, false, true, false),
        '┴' => (true, true, true, false, false),
        '┼' => (true, true, true, true, false),
        _ => return None,
    })
}

fn draw_box(img: &mut Img, x0: usize, y0: usize, cw: usize, ch: usize, s: (bool, bool, bool, bool, bool), c: Rgb) {
    let (l, r, u, d, rounded) = s;
    let cx = x0 + cw / 2;
    let cy = y0 + ch / 2;
    if rounded {
        let rad = (cw / 2) as f32;
        let sx = if r { 1.0 } else { -1.0 };
        let sy = if d { 1.0 } else { -1.0 };
        let (acx, acy) = (cx as f32 + 0.5 + sx * rad, cy as f32 + 0.5 + sy * rad);
        for yy in y0..y0 + ch {
            for xx in x0..x0 + cw {
                let (fx, fy) = (xx as f32 + 0.5, yy as f32 + 0.5);
                if (fx - acx) * sx > 0.0 || (fy - acy) * sy > 0.0 {
                    continue;
                }
                let dist = ((fx - acx).powi(2) + (fy - acy).powi(2)).sqrt();
                img.blend(xx as isize, yy as isize, c, (1.0 - (dist - rad).abs()).clamp(0.0, 1.0));
            }
        }
        let start = (cy as f32 + sy * rad) as usize;
        if d {
            img.fill(cx, start, 1, y0 + ch - start, c);
        } else {
            img.fill(cx, y0, 1, start.saturating_sub(y0) + 1, c);
        }
        return;
    }
    if l {
        img.fill(x0, cy, cx - x0 + 1, 1, c);
    }
    if r {
        img.fill(cx, cy, x0 + cw - cx, 1, c);
    }
    if u {
        img.fill(cx, y0, 1, cy - y0 + 1, c);
    }
    if d {
        img.fill(cx, cy, 1, y0 + ch - cy, c);
    }
}

fn save_png(path: &Path, img: &Img) {
    let f = std::fs::File::create(path).unwrap();
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.w as u32, img.h as u32);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    enc.write_header().unwrap().write_image_data(&img.data).unwrap();
}

/// Writes frames, encoding only the changed rectangle of each one.
fn save_gif(path: &Path, frames: &[(Img, u32)]) {
    let (w, h) = (frames[0].0.w, frames[0].0.h);
    let f = std::fs::File::create(path).unwrap();
    let mut enc = gif::Encoder::new(std::io::BufWriter::new(f), w as u16, h as u16, &[]).unwrap();
    enc.set_repeat(gif::Repeat::Infinite).unwrap();
    let mut prev: Option<&Img> = None;
    for (img, delay) in frames {
        let (x0, y0, x1, y1) = match prev {
            None => (0, 0, w, h),
            Some(p) => {
                let (mut x0, mut y0, mut x1, mut y1) = (w, h, 0, 0);
                for y in 0..h {
                    for x in 0..w {
                        let i = (y * w + x) * 3;
                        if p.data[i..i + 3] != img.data[i..i + 3] {
                            x0 = x0.min(x);
                            y0 = y0.min(y);
                            x1 = x1.max(x + 1);
                            y1 = y1.max(y + 1);
                        }
                    }
                }
                if x1 == 0 { (0, 0, 1, 1) } else { (x0, y0, x1, y1) }
            }
        };
        let mut crop = Vec::with_capacity((x1 - x0) * (y1 - y0) * 3);
        for y in y0..y1 {
            crop.extend_from_slice(&img.data[(y * w + x0) * 3..(y * w + x1) * 3]);
        }
        let mut fr = gif::Frame::from_rgb_speed((x1 - x0) as u16, (y1 - y0) as u16, &crop, 10);
        fr.left = x0 as u16;
        fr.top = y0 as u16;
        fr.delay = (*delay / 10) as u16;
        enc.write_frame(&fr).unwrap();
        prev = Some(img);
    }
}

struct Recorder {
    term: Terminal<TestBackend>,
    painter: Painter,
    frames: Vec<(Img, u32)>,
    out: PathBuf,
}

impl Recorder {
    fn shot(&mut self, app: &mut App, ms: u32) {
        app.tick();
        self.term.draw(|f| ui::draw(f, app)).unwrap();
        let img = self.painter.render(self.term.backend().buffer());
        match self.frames.last_mut() {
            Some((last, d)) if *last == img => *d += ms,
            _ => self.frames.push((img, ms)),
        }
    }
    fn png(&mut self, name: &str) {
        let img = &self.frames.last().unwrap().0;
        save_png(&self.out.join(name), img);
        println!("wrote {name} {}x{}", img.w, img.h);
    }
}

fn key(app: &mut App, c: KeyCode) {
    app.on_key(KeyEvent::new(c, KeyModifiers::NONE));
}

fn wait(app: &mut App, ms: u64) {
    let end = Instant::now() + Duration::from_millis(ms);
    while Instant::now() < end {
        app.tick();
        std::thread::sleep(Duration::from_millis(15));
    }
}

#[test]
#[ignore]
fn record_demo() {
    let Some(painter) = Painter::load() else {
        eprintln!("fonts not found, skipping");
        return;
    };
    let adb = Adb::locate().unwrap();
    let serial = adb
        .devices()
        .unwrap()
        .into_iter()
        .find(|d| d.is_online())
        .expect("no device")
        .serial;
    let log = |level: &str, msg: &str| {
        let _ = adb.shell(
            &serial,
            &format!("log -p {level} -t PawPal {}", crate::adb::sh_quote(msg)),
        );
    };
    // start from an empty log buffer so the demo only shows this run's lines
    let _ = adb.run(Some(&serial), &["logcat", "-c"]);
    let out = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("assets");
    std::fs::create_dir_all(&out).unwrap();
    let mut rec = Recorder {
        term: Terminal::new(TestBackend::new(COLS, ROWS)).unwrap(),
        painter,
        frames: Vec::new(),
        out,
    };
    let mut app = App::new(adb.clone());

    // Devices
    let start = Instant::now();
    while app.info.is_empty() && start.elapsed() < Duration::from_secs(8) {
        wait(&mut app, 100);
    }
    wait(&mut app, 600);
    app.status_at = None;
    rec.shot(&mut app, 2200);
    rec.png("devices.png");

    // Logcat streaming
    key(&mut app, KeyCode::Char('2'));
    let lines = [
        ("i", "PetListScreen shown, 3 pets loaded"),
        ("d", "Cache hit: vaccinations for pet id=42"),
        ("i", "Reminder scheduled: Walk Biscuit at 18:30"),
        ("w", "Slow frame: 48ms on PetProfileScreen"),
        ("d", "Image decoded 1080x1080 in 12ms"),
        ("e", "Sync failed: java.net.SocketTimeoutException: timeout"),
        ("i", "Retrying sync in 5s (attempt 2/3)"),
        ("i", "Sync complete: 12 records"),
    ];
    for (lvl, msg) in lines {
        log(lvl, msg);
        wait(&mut app, 150);
        rec.shot(&mut app, 350);
    }
    // Filter by text
    key(&mut app, KeyCode::Char('/'));
    rec.shot(&mut app, 500);
    for c in "pawpal".chars() {
        key(&mut app, KeyCode::Char(c));
        rec.shot(&mut app, 140);
    }
    key(&mut app, KeyCode::Enter);
    app.status_at = None;
    rec.shot(&mut app, 1800);
    rec.png("logcat.png");
    // Minimum level: cycle up to W
    for _ in 0..3 {
        key(&mut app, KeyCode::Char('l'));
        rec.shot(&mut app, 700);
    }
    rec.shot(&mut app, 900);
    key(&mut app, KeyCode::Char('/'));
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('l'));
    key(&mut app, KeyCode::Char('l'));

    // Apps
    key(&mut app, KeyCode::Char('3'));
    key(&mut app, KeyCode::Char('a'));
    wait(&mut app, 1500);
    rec.shot(&mut app, 900);
    key(&mut app, KeyCode::Char('/'));
    for c in "settings".chars() {
        key(&mut app, KeyCode::Char(c));
        rec.shot(&mut app, 130);
    }
    key(&mut app, KeyCode::Enter);
    rec.shot(&mut app, 600);
    while app.visible_apps().get(app.app_state.selected().unwrap_or(0)) != Some(&"com.android.settings") {
        key(&mut app, KeyCode::Down);
        rec.shot(&mut app, 260);
    }
    app.status_at = None;
    rec.shot(&mut app, 500);
    rec.png("apps.png");
    key(&mut app, KeyCode::Enter);
    wait(&mut app, 1500);
    rec.shot(&mut app, 1300);
    key(&mut app, KeyCode::Char('L'));
    wait(&mut app, 1000);
    rec.shot(&mut app, 1800);
    key(&mut app, KeyCode::Char('x'));
    assert_eq!(app.tab, Tab::Logcat);

    // Files
    key(&mut app, KeyCode::Char('4'));
    app.status_at = None;
    rec.shot(&mut app, 900);
    while app
        .file_state
        .selected()
        .and_then(|i| app.entries.get(i))
        .map(|e| e.name.as_str())
        != Some("Download")
    {
        key(&mut app, KeyCode::Down);
        rec.shot(&mut app, 160);
    }
    rec.png("files.png");
    key(&mut app, KeyCode::Enter);
    wait(&mut app, 700);
    rec.shot(&mut app, 900);
    key(&mut app, KeyCode::Backspace);
    wait(&mut app, 700);
    rec.shot(&mut app, 700);

    // Help
    key(&mut app, KeyCode::Char('?'));
    rec.shot(&mut app, 2600);
    rec.png("help.png");
    key(&mut app, KeyCode::Esc);
    key(&mut app, KeyCode::Char('1'));
    app.status_at = None;
    rec.shot(&mut app, 1200);

    assert!(
        rec.painter.missing.is_empty(),
        "missing glyphs: {:?}",
        rec.painter.missing
    );
    for (img, _) in rec.frames.iter().take(1) {
        let lit = img
            .data
            .chunks(3)
            .filter(|p| p.iter().map(|&v| v as u32).sum::<u32>() > 300)
            .count();
        println!(
            "frame0 bright pixels: {:.2}%",
            lit as f32 * 100.0 / (img.w * img.h) as f32
        );
    }
    let gif_path = rec.out.join("demo.gif");
    save_gif(&gif_path, &rec.frames);
    let total: u32 = rec.frames.iter().map(|f| f.1).sum();
    println!(
        "wrote demo.gif: {} frames, {:.1}s, {} KB",
        rec.frames.len(),
        total as f32 / 1000.0,
        std::fs::metadata(&gif_path).unwrap().len() / 1024
    );
}
