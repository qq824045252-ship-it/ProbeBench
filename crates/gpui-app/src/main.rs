mod app;
mod ipc_client;
mod model;
mod plots;
mod theme;
mod tui;
mod views;

use app::ProbeBenchApp;
use daemon::ipc::default_socket_path;
use gpui::{
    px, size, App, AppContext, Application, Bounds, TitlebarOptions, WindowBounds, WindowOptions,
};
use ipc_client::IpcClient;
use std::path::PathBuf;

fn find_workspace_upward() -> Option<String> {
    if let Ok(env_ws) = std::env::var("EMB_WORKSPACE") {
        if !env_ws.trim().is_empty() {
            return Some(env_ws);
        }
    }
    let mut dir = std::env::current_dir().ok()?;
    loop {
        let candidate = dir.join("workspace.toml");
        if candidate.is_file() {
            return Some(candidate.to_string_lossy().into_owned());
        }
        if !dir.pop() {
            break;
        }
    }
    None
}

fn parse_cli() -> IpcClient {
    let mut socket = default_socket_path();
    let mut workspace: Option<String> = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--workspace" | "-w" => {
                if let Some(val) = args.next() {
                    workspace = Some(val);
                }
            }
            "--socket" | "-s" => {
                if let Some(val) = args.next() {
                    socket = PathBuf::from(val);
                }
            }
            _ if arg.starts_with("--workspace=") => {
                workspace = Some(arg.trim_start_matches("--workspace=").to_string());
            }
            _ if arg.starts_with("--socket=") => {
                socket = PathBuf::from(arg.trim_start_matches("--socket="));
            }
            _ => {}
        }
    }
    if workspace.is_none() {
        workspace = find_workspace_upward();
    }
    IpcClient::new(socket, workspace)
}

fn main() {
    let ipc = parse_cli();
    eprintln!(
        "[emb-ui] platform init (WAYLAND_DISPLAY={:?}, DISPLAY={:?})",
        std::env::var("WAYLAND_DISPLAY").ok(),
        std::env::var("DISPLAY").ok()
    );
    let app = Application::with_platform(gpui_platform::current_platform(false));
    eprintln!("[emb-ui] event loop starting");
    app.run(move |cx: &mut App| {
        eprintln!("[emb-ui] on_finish_launching");
        let bounds = Bounds::centered(None, size(px(1440.0), px(900.0)), cx);
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            app_id: Some("probe-bench".to_string()),
            titlebar: Some(TitlebarOptions {
                title: Some("ProbeBench — Live Cockpit".into()),
                ..Default::default()
            }),
            focus: true,
            show: true,
            ..Default::default()
        };
        let ipc_for_win = ipc.clone();
        let task = cx.open_window(options, move |window, cx| {
            cx.new(|cx| ProbeBenchApp::new(window, ipc_for_win, cx))
        });
        eprintln!("[emb-ui] open_window requested");
        cx.spawn(async move |_cx| {
            if let Err(err) = task.await {
                eprintln!("[emb-ui] open_window failed: {err:#}");
            }
        })
        .detach();
        cx.activate(true);
    });
}
