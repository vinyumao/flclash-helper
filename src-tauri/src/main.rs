#![cfg_attr(all(not(debug_assertions), windows), windows_subsystem = "windows")]
mod backend;
mod connections;
mod extension;
mod integration;
mod ipc;
mod lifecycle;
mod rules;
mod shortcut;
mod updater;
mod windows;
fn data_root() -> Result<std::path::PathBuf, String> {
    let root = dirs::data_local_dir()
        .ok_or("找不到本机数据目录")?
        .join(if cfg!(windows) {
            // Keep mutable files outside the per-user NSIS installation.
            "FlClash Helper Data"
        } else {
            "FlClash Helper"
        });
    let mut builder = std::fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder
        .recursive(true)
        .create(&root)
        .map_err(|_| "无法创建本机数据目录")?;
    let metadata = root
        .symlink_metadata()
        .map_err(|_| "无法确认本机数据目录")?;
    if !metadata.is_dir() {
        return Err("本机数据目录无效".into());
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if metadata.permissions().mode() & 0o077 != 0 {
            return Err("助手数据目录权限过宽，请仅允许当前用户访问".into());
        }
    }
    Ok(root)
}

use backend::{Backend, Shared, Source};
use serde_json::{json, Value};
use tauri::{AppHandle, Manager, RunEvent, WebviewWindow, WindowEvent};

#[tauri::command]
async fn request(window: WebviewWindow, message: Value) -> Value {
    if matches!(
        message["action"].as_str(),
        Some("checkUpdate" | "installUpdate")
    ) {
        return updater::request(&window, &message)
            .await
            .unwrap_or_else(|error| json!({"error":error}));
    }
    tauri::async_runtime::spawn_blocking(move || {
        backend::dispatch(
            window.app_handle(),
            Source::Window(window.label()),
            &message,
        )
    })
    .await
    .unwrap_or_else(|_| json!({"error":"请求处理失败，请重新启动助手"}))
}

fn quit(app: &AppHandle) {
    let app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        // Wait for any transaction and its publication before allowing exit.
        if let Ok(mut backend) = app.state::<Shared>().lock() {
            if backend.closing {
                return;
            }
            backend.closing = true;
        }
        app.exit(0);
    });
}

fn run(background: bool) -> Result<(), Box<dyn std::error::Error>> {
    let root = data_root()?;
    let Some(instance) = ipc::instance(&root)? else {
        if !background {
            ipc::forward(&root, &json!({"action":"open","view":"setup"}), false)?;
        }
        return Ok(());
    };
    #[cfg(windows)]
    updater::handoff::ensure_ready(&root, env!("CARGO_PKG_VERSION"))?;
    let plugin = tauri_plugin_global_shortcut::Builder::new()
        .with_handler(|app, _, event| {
            if event.state == tauri_plugin_global_shortcut::ShortcutState::Pressed {
                windows::show_async(app, "quick");
            }
        })
        .build();
    let app = tauri::Builder::default()
        .manage(instance)
        .manage(updater::Pending::default())
        .plugin(tauri_plugin_updater::Builder::new().build())
        .plugin(plugin)
        .invoke_handler(tauri::generate_handler![request])
        .setup(move |app| {
            #[cfg(target_os = "macos")]
            app.set_activation_policy(tauri::ActivationPolicy::Accessory);
            let bundle = app.path().resource_dir()?.join("bundled-extension");
            let mut backend = Backend::new(&root, bundle)?;
            backend.initialize(app.handle())?;
            let needs_retry = backend.needs_retry();
            let monochrome = backend.monochrome_tray;
            app.manage(Shared::new(backend));
            backend::start_monitor(app.handle().clone())?;
            windows::tray(app.handle(), needs_retry, monochrome)?;
            let handle = app.handle().clone();
            ipc::listen(&root, move |message| {
                backend::dispatch(&handle, Source::Native, &message)
            })?;
            if !background {
                windows::show_async(app.handle(), "setup");
            }
            Ok(())
        })
        .on_window_event(|window, event| match event {
            WindowEvent::CloseRequested { api, .. } => {
                api.prevent_close();
                let _ = window.hide();
            }
            WindowEvent::Focused(false) if window.label() == "quick" => {
                let _ = window.hide();
            }
            _ => {}
        })
        .build(tauri::generate_context!())?;
    app.run(|app, event| match event {
        RunEvent::ExitRequested {
            api, code: None, ..
        } => {
            api.prevent_exit();
            quit(app);
        }
        #[cfg(target_os = "macos")]
        RunEvent::Reopen {
            has_visible_windows: false,
            ..
        } => windows::show_async(app, "setup"),
        _ => {}
    });
    Ok(())
}

fn main() {
    let arg = std::env::args_os().nth(1).unwrap_or_default();
    let arg = arg.to_string_lossy();
    if arg.starts_with("chrome-extension:") {
        ipc::native(&arg);
    } else if run(arg == "--background").is_err() {
        eprintln!("助手启动失败，请检查本机数据目录、写入权限和应用安装文件");
        std::process::exit(1);
    }
}
