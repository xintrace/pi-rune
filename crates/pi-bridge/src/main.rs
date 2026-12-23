mod automations;
mod api;
mod context;
mod extensions;
mod files;
mod http;
mod pi;
mod providers;
mod review;
mod sessions;

use std::path::PathBuf;

fn main() {
    let mut host = "127.0.0.1".to_owned();
    let mut port: u16 = 4097;
    let mut directory: Option<PathBuf> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--host" => {
                if let Some(value) = args.next() {
                    host = value;
                }
            }
            "--port" => {
                if let Some(value) = args.next()
                    && let Ok(parsed) = value.parse::<u16>()
                {
                    port = parsed;
                }
            }
            "--dir" => {
                if let Some(value) = args.next() {
                    directory = Some(PathBuf::from(value));
                }
            }
            _ => {}
        }
    }
    let default_dir = directory
        .or_else(|| {
            std::env::var("PI_BRIDGE_DIR")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(PathBuf::from)
        })
        .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")));
    if let Err(error) = api::run(&host, port, default_dir) {
        eprintln!("pi-bridge failed: {error}");
        std::process::exit(1);
    }
}
