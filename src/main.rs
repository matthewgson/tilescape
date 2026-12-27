//! Tilescape: a fast, animated tiling window manager for macOS. See README.md.

mod aerospace;
mod app;
mod ax;
mod command;
mod config;
mod events;
mod ffi;
mod fx;
mod geom;
mod ipc;
mod keys;
mod motion;
mod query;
mod screen;
mod toml;
mod tree;
mod world;

const HELP: &str = "\
Tilescape, a tiling window manager for macOS

  tilescape daemon              run the window manager (Tilescape.app does this); with --answer-aerospace,
                                also answer the `aerospace` command, for bars and scripts that use it
  tilescape permissions         ask macOS for the permissions Tilescape needs
  tilescape check-config [FILE] look for mistakes in the settings
  tilescape quit                stop it, bringing every window back on screen
  tilescape enable off|on       pause and resume

Commands, as in key bindings:
  focus left|down|up|right          move left|down|up|right      join-with DIR
  resize smart|width|height +N|-N|N layout tiles|accordion|horizontal|vertical|floating|tiling
  workspace NAME|next|prev          move-node-to-workspace NAME  workspace-back-and-forth
  focus-monitor DIR|next|prev       move-node-to-monitor DIR     move-workspace-to-monitor DIR
  fullscreen  close  balance-sizes  flatten-workspace-tree  mode NAME  reload-config
  open-windows-on NAME --pid PID    for programs that work in the background: PID's new windows go to
                                    that workspace and leave the focus alone ('current' ends it)

Questions (options and %{...} formats as in AeroSpace):
  list-workspaces  list-windows  list-monitors  list-modes  list-apps  list-bindings";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let first = args.first().map(String::as_str);
    // Opening Tilescape.app passes no arguments and no terminal.
    let from_finder = first.is_none() && !std::io::IsTerminal::is_terminal(&std::io::stdin());
    let code = match first {
        _ if from_finder => daemon(false),
        Some("daemon") => daemon(args.iter().any(|a| a == "--answer-aerospace")),
        Some("permissions") => permissions(),
        Some("check-config") => check(args.get(1)),
        Some("--version" | "version") => {
            println!("tilescape {}", env!("CARGO_PKG_VERSION"));
            0
        }
        None | Some("help" | "--help" | "-h") => {
            println!("{HELP}");
            0
        }
        Some(_) => ipc::ask(&args),
    };
    std::process::exit(code);
}

fn daemon(answer_aerospace: bool) -> i32 {
    match app::run(answer_aerospace) {
        Ok(()) => 0,
        Err(e) => {
            eprintln!("tilescape: {e}");
            1
        }
    }
}

/// Ask for both permissions and wait for the one that Tilescape cannot do without. Manages nothing.
fn permissions() -> i32 {
    ffi::may_capture(true); // For the animations. Without it, windows move in plain steps.
    ffi::trusted(true);
    while !ffi::trusted(false) {
        std::thread::sleep(std::time::Duration::from_millis(500));
    }
    println!("granted"); // For scripts that wait for it.
    0
}

fn check(file: Option<&String>) -> i32 {
    let loaded = match file {
        Some(f) => std::fs::read_to_string(f).map_err(|e| format!("{f}: {e}")).and_then(|t| config::parse(&t)),
        None => config::load(),
    };
    match loaded {
        Ok(c) => {
            c.warnings.iter().for_each(|w| println!("{w}"));
            println!("{} key bindings, {} problem(s)", c.modes.iter().map(|m| m.1.len()).sum::<usize>(), c.warnings.len());
            i32::from(!c.warnings.is_empty())
        }
        Err(e) => {
            println!("{e}");
            1
        }
    }
}
