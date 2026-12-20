//! Codex Usage Monitor: one exe for the launcher (the ChatGPT shortcut), the
//! monitor daemon, and the Setup wizard's install/uninstall steps.
//! Commands are listed in docs/ARCHITECTURE.md.
#![windows_subsystem = "windows"]

mod cdp;
mod codex;
mod daemon;
mod install;
mod monitor;
mod payload;
mod process;
mod state;
mod ui;

use std::path::PathBuf;

pub type Result<T> = std::result::Result<T, String>;

pub const DEFAULT_PORT: u16 = 9335;

pub struct Context {
    /// This executable.
    pub exe: PathBuf,
    /// The install directory (the exe's directory unless --root is given).
    pub root: PathBuf,
    pub version: String,
    /// %LOCALAPPDATA%\CodexUsageMonitor: state.json and logs.
    pub state_root: PathBuf,
}

impl Context {
    fn load(root_override: Option<PathBuf>) -> Result<Context> {
        let exe = std::env::current_exe().map_err(|e| format!("无法确定程序位置：{e}"))?;
        let root = match root_override {
            Some(root) => std::path::absolute(&root).map_err(|e| e.to_string())?,
            None => exe.parent().ok_or("无法确定程序目录")?.to_path_buf(),
        };
        let local = std::env::var_os("LOCALAPPDATA").ok_or("LOCALAPPDATA 不可用")?;
        Ok(Context {
            exe,
            root,
            version: env!("CARGO_PKG_VERSION").to_string(),
            state_root: PathBuf::from(local).join("CodexUsageMonitor"),
        })
    }
}

#[derive(PartialEq)]
enum Command {
    Launch,
    Daemon,
    Install,
    Uninstall,
    InjectOnce,
    Diagnose,
}

struct Options {
    command: Command,
    port: u16,
    root: Option<PathBuf>,
    shortcut_directories: Vec<PathBuf>,
}

fn parse_options() -> Result<Options> {
    let mut options =
        Options { command: Command::Launch, port: DEFAULT_PORT, root: None, shortcut_directories: Vec::new() };
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let mut value = |name: &str| args.next().ok_or(format!("{name} 缺少参数值"));
        match arg.as_str() {
            "--daemon" => options.command = Command::Daemon,
            "--install" => options.command = Command::Install,
            "--uninstall" => options.command = Command::Uninstall,
            "--inject-once" => options.command = Command::InjectOnce,
            "--diagnose" => options.command = Command::Diagnose,
            "--port" => {
                let text = value("--port")?;
                options.port = text.parse().ok().filter(|p| *p >= 1024).ok_or(format!("无效端口：{text}"))?;
            }
            "--root" => options.root = Some(PathBuf::from(value("--root")?)),
            "--desktop" | "--start-menu" => options.shortcut_directories.push(PathBuf::from(value(&arg)?)),
            other => return Err(format!("未知参数：{other}")),
        }
    }
    Ok(options)
}

fn main() {
    let options = match parse_options() {
        Ok(options) => options,
        Err(message) => {
            ui::error_box(&message);
            std::process::exit(2);
        }
    };
    if matches!(options.command, Command::Diagnose | Command::InjectOnce) {
        ui::attach_parent_console();
    }
    let context = match Context::load(options.root) {
        Ok(context) => context,
        Err(message) => {
            ui::error_box(&format!("启动失败。\n\n{message}"));
            std::process::exit(1);
        }
    };
    let code = match options.command {
        Command::Launch => launch(&context, options.port),
        Command::Daemon => match daemon::run(options.port) {
            Ok(()) => 0,
            Err(e) => {
                eprintln!("[usage-monitor] {e}");
                1
            }
        },
        Command::Install => install::install(&context, &options.shortcut_directories),
        Command::Uninstall => install::uninstall(&context, &options.shortcut_directories),
        Command::InjectOnce => {
            match cum_inject::inject_once(options.port, &payload::payload(), &cum_inject::default_settings_path()) {
                Ok(windows) => {
                    println!("injected into {windows} window(s) on port {}", options.port);
                    0
                }
                Err(e) => {
                    eprintln!("{e}");
                    1
                }
            }
        }
        Command::Diagnose => {
            diagnose(&context, options.port);
            0
        }
    };
    std::process::exit(code);
}

fn launch(context: &Context, port: u16) -> i32 {
    match run(context, port) {
        Ok(Outcome::Ready) => 0,
        Ok(Outcome::BlockedByNativeCodex) => {
            ui::warning_box("Codex 已通过原生入口运行，无法在不中断会话的情况下补加监视端口。\n\n请先正常退出 Codex（包括托盘图标），再从“ChatGPT”快捷方式启动。");
            2
        }
        Err(message) => {
            let message = format!("启动失败。\n\n{message}");
            ui::write_error_log(&context.state_root, &message);
            ui::error_box(&message);
            1
        }
    }
}

enum Outcome {
    Ready,
    BlockedByNativeCodex,
}

fn run(context: &Context, preferred_port: u16) -> Result<Outcome> {
    let codex_running = !process::find_by_name("ChatGPT.exe").is_empty();
    let mut active = if codex_running { cdp::resolve_port(context, preferred_port) } else { None };
    if codex_running && active.is_none() {
        // A Codex launched with CDP can exist well before its renderer is
        // ready; do not mistake that loading interval for a native launch.
        if let Some(&pending) = codex::process_cdp_ports().first() {
            if !cdp::wait_for_app_page(pending, 180) {
                return Err(format!("Codex 仍在加载，180 秒内未能连接端口 {pending}；未结束 Codex，请稍后再试。"));
            }
            active = Some(pending);
        }
    }
    let port = match active {
        Some(port) => port,
        None if codex_running => return Ok(Outcome::BlockedByNativeCodex),
        None => {
            let port = cdp::available_port(preferred_port, 20)?;
            codex::launch(port)?;
            if !cdp::wait_for_app_page(port, 180) {
                return Err(format!("Codex 未在 180 秒内开放端口 {port}；未结束 Codex，请等待加载完成后再试。"));
            }
            port
        }
    };
    monitor::start(context, port)?;
    Ok(Outcome::Ready)
}

/// What the launcher sees, printed to the calling console. Changes nothing.
fn diagnose(context: &Context, port: u16) {
    println!("== Codex Usage Monitor {}", context.version);
    println!("exe:     {}", context.exe.display());
    println!("state:   {}", state::read(context).map(|s| s.to_string()).unwrap_or_else(|| "(none)".into()));
    println!("cdp:     {:?}", cdp::resolve_port(context, port));
    println!("{}", codex::describe());
    for p in process::find_by_name("ChatGPT.exe") {
        println!("ChatGPT.exe pid {}: {}", p.pid, process::command_line(p.pid).unwrap_or_default());
    }
    for d in monitor::daemons() {
        let kind = if d.legacy { "1.x node" } else { "daemon" };
        println!("{kind} pid {} port {}: {}", d.pid, d.port, d.path);
    }
}
