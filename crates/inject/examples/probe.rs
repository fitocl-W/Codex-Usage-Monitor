//! Developer probe against a running Codex with CDP: `cargo run -p cum-inject --example probe -- verify|once [port]`.
//! Never runs `remove` or `watch`.

const UI: [&str; 6] = [
    include_str!("../../../ui/usage-constants.js"),
    include_str!("../../../ui/usage-fonts.js"),
    include_str!("../../../ui/usage-placement.js"),
    include_str!("../../../ui/usage-compact.js"),
    include_str!("../../../ui/usage-appearance.js"),
    include_str!("../../../ui/usage-inject.js"),
];

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let port = args.get(1).and_then(|p| p.parse().ok()).unwrap_or(9335);
    match args.first().map(String::as_str) {
        Some("once") => {
            let ui = UI.join("\n");
            let payload = cum_inject::Payload {
                ui_script: &ui,
                select_thread_script: include_str!("../../../ui/select-current-thread.js"),
            };
            println!(
                "{:?}",
                cum_inject::inject_once(port, &payload, &cum_inject::default_settings_path())
            );
        }
        _ => println!(
            "verify: {}",
            cum_inject::verify(port, None, std::time::Duration::from_secs(3))
        ),
    }
}
