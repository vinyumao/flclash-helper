use std::sync::Mutex;
use tauri::{
    image::Image,
    menu::{Menu, MenuItem, PredefinedMenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, PhysicalPosition, WebviewUrl, WebviewWindow, WebviewWindowBuilder,
};

const TRAY: &str = "helper";
const APP_TITLE: &str = "FlClash Helper";
const DESKTOP: &str = "desktop";
static CURRENT_PAGE: Mutex<&str> = Mutex::new("setup");

// Only Rust selects the active page. Privileged requests cannot supply a
// page name in lieu of the actual Tauri window that sent them.
pub fn desktop_page(label: &str) -> Option<&'static str> {
    if label != DESKTOP {
        return None;
    }
    CURRENT_PAGE.lock().ok().map(|p| *p)
}

fn destination(view: &str) -> Result<(&'static str, &'static str), String> {
    match view {
        "setup" => Ok((DESKTOP, "setup")),
        "settings" => Ok((DESKTOP, "settings")),
        "rules" => Ok((DESKTOP, "rules")),
        "quick" => Ok(("quick", "quick")),
        _ => Err("未知窗口".into()),
    }
}
const QUICK_WIDTH: f64 = 392.;
const QUICK_HEIGHT: f64 = 520.;

struct Retry(MenuItem<tauri::Wry>);

pub fn retry_enabled(app: &AppHandle, enabled: bool) {
    if let Some(item) = app.try_state::<Retry>() {
        let _ = item.0.set_enabled(enabled);
    }
}

fn tray_image(monochrome: bool) -> tauri::Result<Image<'static>> {
    // macOS uses only the alpha mask. Neutral gray stays visible on both
    // light and dark Windows taskbars, which don't support template images.
    Image::from_bytes(if monochrome {
        include_bytes!("../icons/tray-mono.png")
    } else {
        include_bytes!("../icons/32x32.png")
    })
}

pub fn set_tray_icon(app: &AppHandle, monochrome: bool) -> Result<(), String> {
    let tray = app.tray_by_id(TRAY).ok_or("未找到助手图标，请重启助手")?;
    let icon = tray_image(monochrome).map_err(|_| "无法加载图标")?;
    if monochrome {
        tray.set_icon_templated(Some(icon))
    } else {
        tray.set_icon(Some(icon))
    }
    .map_err(|_| "无法切换图标，请重试".into())
}

pub fn tray(app: &AppHandle, needs_retry: bool, monochrome: bool) -> tauri::Result<()> {
    let menu = Menu::new(app)?;
    for (id, title) in [
        ("quick", "添加规则"),
        ("rules", "管理规则"),
        ("setup", "接入 FlClash"),
        ("settings", "扩展与设置"),
        ("quit", "退出助手"),
    ] {
        if id == "settings" {
            let retry = MenuItem::with_id(
                app,
                "retryPublish",
                "重试规则分发",
                needs_retry,
                None::<&str>,
            )?;
            menu.append(&retry)?;
            app.manage(Retry(retry));
        }
        if id == "quit" {
            menu.append(&PredefinedMenuItem::separator(app)?)?;
        }
        menu.append(&MenuItem::with_id(app, id, title, true, None::<&str>)?)?;
    }
    let builder = TrayIconBuilder::with_id(TRAY);
    let icon = tray_image(monochrome)?;
    let builder = if monochrome {
        builder.icon_templated(icon)
    } else {
        builder.icon(icon)
    };
    builder
        .tooltip(APP_TITLE)
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "quit" => crate::quit(app),
            "retryPublish" => {
                let app = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    crate::backend::dispatch(
                        &app,
                        crate::backend::Source::Window("tray"),
                        &serde_json::json!({"action":"retryPublish"}),
                    );
                    let _ = show(&app, "setup");
                });
            }
            id @ ("quick" | "rules" | "settings" | "setup") => show_async(app, id),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_async(tray.app_handle(), "quick");
            }
        })
        .build(app)?;
    Ok(())
}

// A hidden window retains its page and filters. Only the quick panel resets on show.
// Serialize creation off the event thread (WebView2 builds can block the caller).
pub fn show_async(app: &AppHandle, view: &str) {
    let app = app.clone();
    let view = view.to_owned();
    tauri::async_runtime::spawn_blocking(move || {
        if show(&app, &view).is_err() {
            if let Some(tray) = app.tray_by_id(TRAY) {
                let _ = tray.set_tooltip(Some("窗口打开失败，请重新启动助手"));
            }
        }
    });
}

pub fn show(app: &AppHandle, view: &str) -> Result<(), String> {
    static OPEN: Mutex<()> = Mutex::new(());
    let _guard = OPEN.lock().map_err(|_| "窗口不可用")?;
    let (label, page) = destination(view)?;
    let quick = view == "quick";
    let error = "无法打开窗口，请重试";
    let window = if let Some(window) = app.get_webview_window(label) {
        window
    } else {
        let url = WebviewUrl::App(format!("index.html?view={view}").into());
        let builder = WebviewWindowBuilder::new(app, label, url)
            .visible(false)
            .title(APP_TITLE)
            .disable_drag_drop_handler()
            .on_navigation(|url| {
                matches!(
                    (url.scheme(), url.host_str()),
                    ("tauri", Some("localhost")) | ("http" | "https", Some("tauri.localhost"))
                ) || (cfg!(debug_assertions)
                    && url.origin().ascii_serialization() == "http://127.0.0.1:1420")
            });
        let builder = if quick {
            builder
                .inner_size(QUICK_WIDTH, QUICK_HEIGHT)
                .decorations(false)
                .resizable(false)
                .always_on_top(true)
                .skip_taskbar(true)
        } else {
            builder
                .inner_size(1040., 730.)
                .min_inner_size(740., 500.)
                .center()
        };
        builder.prevent_overflow().build().map_err(|_| error)?
    };
    if quick {
        if position_panel(app, &window).is_err() {
            let _ = window.center();
        }
    } else {
        if let Some(panel) = app.get_webview_window("quick") {
            let _ = panel.hide();
        }
        *CURRENT_PAGE.lock().map_err(|_| error)? = page;
        // The initial page can still be loading. It queries currentView after
        // registering its listener, so rapid opens also select the last page.
        window.emit("navigate", page).map_err(|_| error)?;
    }
    if window.is_minimized().unwrap_or(false) {
        window.unminimize().map_err(|_| error)?;
    }
    window.show().map_err(|_| error)?;
    window.set_focus().map_err(|_| error)?;
    if quick {
        let _ = window.emit("quick-open", ());
    }
    Ok(())
}

fn position_panel(app: &AppHandle, window: &WebviewWindow) -> Result<(), ()> {
    let rect = app
        .tray_by_id(TRAY)
        .ok_or(())?
        .rect()
        .map_err(|_| ())?
        .ok_or(())?;
    let scale = window.scale_factor().map_err(|_| ())?;
    let point = rect.position.to_physical::<f64>(scale);
    let size = rect.size.to_physical::<f64>(scale);
    let center = point.x + size.width / 2.;
    let monitor = app
        .monitor_from_point(center, point.y + size.height / 2.)
        .map_err(|_| ())?
        .ok_or(())?;
    let work = monitor.work_area();
    let left = work.position.x as f64;
    let top = work.position.y as f64;
    let right = left + work.size.width as f64;
    let bottom = top + work.size.height as f64;
    let gap = 6. * monitor.scale_factor();
    let width = QUICK_WIDTH * monitor.scale_factor();
    let height = QUICK_HEIGHT * monitor.scale_factor();
    let x = (center - width / 2.).min(right - width).max(left);
    let below = point.y + size.height + gap;
    let y = if below + height <= bottom {
        below
    } else {
        point.y - gap - height
    };
    window
        .set_position(PhysicalPosition::new(
            x as i32,
            y.min(bottom - height).max(top) as i32,
        ))
        .map_err(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_template_has_a_transparent_background() {
        let mono = tray_image(true).unwrap();
        let color = tray_image(false).unwrap();
        assert_eq!(
            (mono.width(), mono.height()),
            (color.width(), color.height())
        );
        assert!(mono.rgba().chunks_exact(4).any(|p| p[3] == 255));
        assert!(
            mono.rgba().chunks_exact(4).filter(|p| p[3] == 0).count()
                > color.rgba().chunks_exact(4).filter(|p| p[3] == 0).count()
        );
    }

    #[test]
    fn main_pages_share_one_window_and_quick_has_no_page_authority() {
        for page in ["setup", "settings", "rules"] {
            let (label, route) = destination(page).unwrap();
            assert_eq!(label, DESKTOP);
            assert_eq!(route, page);
            assert!(desktop_page(page).is_none());
        }
        let quick = destination("quick").unwrap().0;
        assert_ne!(quick, DESKTOP);
        assert_eq!(desktop_page(quick), None);
        assert!(destination("unknown").is_err());
    }
}
