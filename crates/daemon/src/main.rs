use daemon::core::DaemonCore;
use daemon::ipc::{default_socket_path, spawn_server};
use std::path::PathBuf;

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut socket: Option<PathBuf> = None;
    let mut workspace: Option<PathBuf> = None;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].clone();
        let (key, inline) = match arg.split_once('=') {
            Some((k, v)) => (k.to_string(), Some(v.to_string())),
            None => (arg.clone(), None),
        };
        let take = |i: &mut usize| -> Option<String> {
            if let Some(v) = &inline {
                Some(v.clone())
            } else if *i + 1 < args.len() {
                *i += 1;
                Some(args[*i].clone())
            } else {
                None
            }
        };
        match key.as_str() {
            "--socket" => {
                let v = take(&mut i).unwrap_or_else(|| {
                    eprintln!("--socket requires a value");
                    std::process::exit(2);
                });
                socket = Some(PathBuf::from(v));
            }
            "--workspace" => {
                let v = take(&mut i).unwrap_or_else(|| {
                    eprintln!("--workspace requires a value");
                    std::process::exit(2);
                });
                workspace = Some(PathBuf::from(v));
            }
            "--help" | "-h" => {
                print_help();
                return;
            }
            "--version" => {
                println!("embd 0.1.0 (EmbeddedBench Stage 5)");
                return;
            }
            other => {
                eprintln!("unknown argument `{other}`");
                std::process::exit(2);
            }
        }
        i += 1;
    }

    let core = DaemonCore::new();
    if let Some(ws) = &workspace {
        match core
            .resolve_workspace(Some(ws.to_string_lossy().as_ref()))
            .and_then(|p| core.get_or_open_runtime(&p))
        {
            Ok(_) => {}
            Err(e) => {
                eprintln!("{}", serde_json::to_string(&e).unwrap_or_default());
                std::process::exit(2);
            }
        }
    }
    let socket_path = socket.unwrap_or_else(default_socket_path);
    match spawn_server(socket_path.clone(), core) {
        Ok(_handle) => {
            eprintln!("embd listening on {}", socket_path.display());
            loop {
                std::thread::sleep(std::time::Duration::from_secs(3600));
            }
        }
        Err(e) => {
            eprintln!("{}", serde_json::to_string(&e).unwrap_or_default());
            std::process::exit(1);
        }
    }
}

fn print_help() {
    println!(
        "EmbeddedBench `embd` headless daemon (Stage 5)\n\
         \n\
         Usage:\n\
         \x20 embd [--socket PATH] [--workspace PATH]\n\
         \n\
         IPC listens on a local Unix domain socket only (mode 0600); $EMB_SOCKET overrides the path."
    );
}
