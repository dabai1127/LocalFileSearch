use crate::index::{Engine, Result};
use serde::Serialize;
use std::sync::Mutex;
use tauri::{
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent},
    AppHandle, Emitter, Manager, WindowEvent,
};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut};

const DEFAULT_SHORTCUT: &str = "Control+Alt+Space";
const SHORTCUT_KEY: &str = "global_shortcut";

#[derive(Clone, Serialize)]
pub struct ShortcutSettings {
    pub shortcut: String,
    pub active: bool,
    pub warning: Option<String>,
}

struct Desktop(Mutex<ShortcutSettings>);

pub fn focus_search(app: &AppHandle) {
    focus_search_query(app, String::new());
}

pub fn focus_search_query(app: &AppHandle, query: String) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
        let _ = window.emit("focus-search", query);
    }
}

pub fn focus_quick(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("quick") {
        if window.is_focused().unwrap_or(false) && window.is_visible().unwrap_or(false) {
            let _ = window.hide();
            return;
        }
        let _ = window.show();
        let _ = window.set_focus();
        let _ = window.emit("focus-quick", ());
    } else {
        focus_search(app);
    }
}

pub fn setup(app: &AppHandle) -> Result<()> {
    let open = MenuItem::with_id(app, "open_search", "打开搜索", true, None::<&str>)?;
    let exit = MenuItem::with_id(app, "exit_search", "退出本地搜索", true, None::<&str>)?;
    let quick = MenuItem::with_id(app, "quick_search", "快速搜索", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quick, &exit])?;
    let icon = app.default_window_icon().ok_or("找不到应用图标")?.clone();
    TrayIconBuilder::with_id("local-search")
        .icon(icon)
        .tooltip("本地搜索")
        .menu(&menu)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            "open_search" => focus_search(app),
            "quick_search" => focus_quick(app),
            "exit_search" => app.exit(0),
            _ => {}
        })
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                focus_search(tray.app_handle());
            }
        })
        .build(app)?;

    let shortcut = app
        .state::<Engine>()
        .setting(SHORTCUT_KEY)?
        .unwrap_or_else(|| DEFAULT_SHORTCUT.into());
    app.manage(Desktop(Mutex::new(ShortcutSettings {
        shortcut,
        active: false,
        warning: None,
    })));
    let worker = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let desktop = worker.state::<Desktop>();
        let mut settings = desktop.0.lock().unwrap();
        if !settings.shortcut.is_empty() {
            match worker
                .global_shortcut()
                .register(settings.shortcut.as_str())
            {
                Ok(()) => settings.active = true,
                Err(_) => settings.warning = Some("全局快捷键不可用，可能已被其他应用占用".into()),
            }
        }
        let _ = worker.emit("shortcut-settings", settings.clone());
    });
    Ok(())
}

pub fn window_event(window: &tauri::Window, event: &WindowEvent) {
    if let WindowEvent::CloseRequested { api, .. } = event {
        if matches!(window.label(), "main" | "quick")
            && window.app_handle().tray_by_id("local-search").is_some()
        {
            api.prevent_close();
            let _ = window.hide();
        }
    }
}

pub fn settings(app: &AppHandle) -> ShortcutSettings {
    app.state::<Desktop>().0.lock().unwrap().clone()
}

pub fn set_shortcut(app: &AppHandle, value: &str) -> Result<ShortcutSettings> {
    let value = value.trim();
    let parsed = if value.is_empty() {
        None
    } else {
        let shortcut = value.parse::<Shortcut>().map_err(|_| "无法识别快捷键")?;
        if shortcut.mods.is_empty() || value.len() > 70 {
            return Err("请使用 Ctrl、Alt、Shift 或 Win 搭配一个按键".into());
        }
        Some(shortcut)
    };
    let state = app.state::<Desktop>();
    let mut previous = state.0.lock().unwrap();
    let old = previous
        .active
        .then(|| previous.shortcut.parse::<Shortcut>().ok())
        .flatten();
    if old != parsed {
        if let Some(next) = parsed {
            app.global_shortcut()
                .register(next)
                .map_err(|_| "无法注册全局快捷键，可能已被其他应用占用")?;
        }
        if let Some(old) = old {
            if let Err(error) = app.global_shortcut().unregister(old) {
                if let Some(next) = parsed {
                    let _ = app.global_shortcut().unregister(next);
                }
                return Err(error.into());
            }
        }
    }
    if let Err(error) = app.state::<Engine>().save_setting(SHORTCUT_KEY, value) {
        if old != parsed {
            if let Some(next) = parsed {
                let _ = app.global_shortcut().unregister(next);
            }
            if let Some(old) = old {
                let _ = app.global_shortcut().register(old);
            }
        }
        return Err(error);
    }
    *previous = ShortcutSettings {
        shortcut: value.to_owned(),
        active: parsed.is_some(),
        warning: None,
    };
    Ok(previous.clone())
}
