mod adb;
mod app;
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
mod demo;
mod ui;

fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "-V" || a == "--version") {
        println!("lazyadb {}", env!("CARGO_PKG_VERSION"));
        return Ok(());
    }
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!(
            "lazyadb {}\nA terminal UI for adb: devices, logcat, apps and files.\n\n\
             Usage: lazyadb\n\nPress ? inside the app for keys.\n\
             adb is found via $ADB, PATH, $ANDROID_HOME or the default SDK folder.",
            env!("CARGO_PKG_VERSION")
        );
        return Ok(());
    }
    let adb = match adb::Adb::locate() {
        Ok(a) => a,
        Err(e) => {
            eprintln!("lazyadb: {e}");
            std::process::exit(1);
        }
    };
    let mut terminal = ratatui::init();
    let result = app::App::new(adb).run(&mut terminal);
    ratatui::restore();
    result
}
