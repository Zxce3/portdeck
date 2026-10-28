//! PortDeck window and tray. Runs unprivileged; every change goes through D-Bus.

use std::time::Duration;

use portdeck_client::{connect, message, PortDeckProxy};
use portdeck_core::model::{Action, Event, EventKind, Port, Snapshot};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tauri_plugin_notification::NotificationExt;

/// Blocking D-Bus work off the UI thread (polkit may wait for a password).
async fn call<T: Send + 'static>(
    f: impl FnOnce(PortDeckProxy<'static>) -> Result<T, String> + Send + 'static,
) -> Result<T, String> {
    tauri::async_runtime::spawn_blocking(move || f(connect()?)).await.map_err(|e| e.to_string())?
}

#[tauri::command]
async fn get_state() -> Result<serde_json::Value, String> {
    call(|p| serde_json::from_str(&p.get_state().map_err(message)?).map_err(|e| e.to_string()))
        .await
}

#[tauri::command]
async fn get_history() -> Result<serde_json::Value, String> {
    call(|p| serde_json::from_str(&p.get_history().map_err(message)?).map_err(|e| e.to_string()))
        .await
}

#[tauri::command]
async fn perform(port: String, action: String, interface: Option<u8>) -> Result<u64, String> {
    call(move |p| p.perform(&port, &action, interface.map_or(-1, i32::from)).map_err(message)).await
}

#[tauri::command]
async fn confirm(id: u64) -> Result<(), String> {
    call(move |p| p.confirm(id).map_err(message)).await
}

#[tauri::command]
async fn revert(id: u64) -> Result<(), String> {
    call(move |p| p.revert(id).map_err(message)).await
}

#[tauri::command]
async fn set_name(port: String, name: String) -> Result<(), String> {
    call(move |p| p.set_name(&port, &name).map_err(message)).await
}

#[tauri::command]
async fn add_rule(
    allow: bool,
    vendor_id: String,
    product_id: String,
    serial: String,
    port: String,
) -> Result<u64, String> {
    call(move |p| p.add_rule(allow, &vendor_id, &product_id, &serial, &port).map_err(message)).await
}

#[tauri::command]
async fn remove_rule(id: u64) -> Result<(), String> {
    call(move |p| p.remove_rule(id).map_err(message)).await
}

#[tauri::command]
async fn set_block_unknown(on: bool) -> Result<(), String> {
    call(move |p| p.set_block_unknown(on).map_err(message)).await
}

#[tauri::command]
async fn resume_rules() -> Result<(), String> {
    call(|p| p.resume_rules().map_err(message)).await
}

#[tauri::command]
async fn recover() -> Result<(), String> {
    call(|p| p.recover().map_err(message)).await
}

fn show(app: &AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn notify(app: &AppHandle, title: &str, body: &str) {
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        eprintln!("portdeck: notification failed: {e}");
    }
}

/// Quick toggles: one per socket that has something to toggle.
fn tray_menu(app: &AppHandle, snapshot: Option<&Snapshot>) -> tauri::Result<Menu<tauri::Wry>> {
    let menu = Menu::new(app)?;
    menu.append(&MenuItem::with_id(app, "open", "Open PortDeck", true, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    match snapshot {
        None => menu.append(&MenuItem::new(app, "Daemon not running", false, None::<&str>)?)?,
        Some(s) => {
            for port in s.hardware.all_ports() {
                if let Some((id, text, enabled)) = toggle(s, port) {
                    menu.append(&MenuItem::with_id(app, id, text, enabled, None::<&str>)?)?;
                }
            }
        }
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, "recover", "Re-enable everything", true, None::<&str>)?)?;
    menu.append(&MenuItem::with_id(app, "quit", "Quit", true, None::<&str>)?)?;
    Ok(menu)
}

/// (menu id, label, clickable)
fn toggle(s: &Snapshot, port: &Port) -> Option<(String, String, bool)> {
    if port.device.is_none() && !port.disabled {
        return None;
    }
    let status = s.status.get(&port.id)?;
    let action = if port.disabled { Action::Enable } else { Action::Disable };
    let state = status.actions.iter().find(|a| a.action == action)?;
    let what = status
        .name
        .clone()
        .or_else(|| port.device.as_ref().map(|d| d.product.clone()))
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| port.id.clone());
    let verb = if port.disabled { "Enable" } else { "Disable" };
    let text = match &status.lock {
        Some(lock) if !state.available => format!("{what} (locked: {lock})"),
        _ => format!("{verb} {what}"),
    };
    Some((format!("{}|{}", action.name(), port.id), text, state.available))
}

fn on_menu(app: &AppHandle, id: &str) {
    let app = app.clone();
    match id {
        "open" => show(&app),
        "quit" => app.exit(0),
        other => {
            let other = other.to_string();
            tauri::async_runtime::spawn(async move {
                let result = if other == "recover" {
                    recover().await.map(|()| 0)
                } else if let Some((action, port)) = other.split_once('|') {
                    perform(port.to_string(), action.to_string(), None).await
                } else {
                    return;
                };
                match result {
                    Ok(0) => {}
                    // The window carries the keep/revert countdown.
                    Ok(_) => {
                        show(&app);
                        notify(&app, "Confirm the change", "It reverts in 15 seconds.");
                    }
                    Err(e) => notify(&app, "PortDeck", &e),
                }
            });
        }
    }
}

fn refresh_tray(app: &AppHandle, last: &mut Vec<(String, String, bool)>, force: bool) {
    let snapshot = connect().and_then(|p| portdeck_client::state(&p)).ok();
    let items: Vec<_> = snapshot
        .iter()
        .flat_map(|s| s.hardware.all_ports().into_iter().filter_map(|p| toggle(s, p)))
        .collect();
    // Rebuilding closes an open menu, so only do it when it changed.
    if !force && *last == items {
        return;
    }
    *last = items;
    if let Some(tray) = app.tray_by_id("main") {
        match tray_menu(app, snapshot.as_ref()) {
            Ok(menu) => {
                let _ = tray.set_menu(Some(menu));
            }
            Err(e) => eprintln!("portdeck: tray: {e}"),
        }
    }
}

/// Forward daemon signals to the window, tray and notifications; reconnect
/// whenever the daemon restarts.
fn follow(app: AppHandle) {
    let state_app = app.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut last = Vec::new();
        refresh_tray(&state_app, &mut last, true);
        loop {
            if let Ok(signals) = connect().and_then(|p| p.receive_state_changed().map_err(message))
            {
                refresh_tray(&state_app, &mut last, false);
                for _ in signals {
                    let _ = state_app.emit("state-changed", ());
                    refresh_tray(&state_app, &mut last, false);
                }
            }
            std::thread::sleep(Duration::from_secs(3));
        }
    });
    tauri::async_runtime::spawn_blocking(move || loop {
        if let Ok(signals) = connect().and_then(|p| p.receive_event_logged().map_err(message)) {
            for signal in signals {
                let Ok(args) = signal.args() else { continue };
                let Ok(event) = serde_json::from_str::<Event>(&args.event) else { continue };
                let title = match event.kind {
                    EventKind::Connected => Some("USB device connected"),
                    EventKind::Disconnected => Some("USB device disconnected"),
                    EventKind::Blocked => Some("USB device blocked"),
                    EventKind::Reverted => Some("Change reverted"),
                    EventKind::Error => Some("PortDeck problem"),
                    EventKind::Action => None,
                };
                if let Some(title) = title {
                    notify(&app, title, &event.message);
                }
                let _ = app.emit("event-logged", event);
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    });
}

fn main() {
    let hidden = std::env::args().any(|a| a == "--hidden");
    tauri::Builder::default()
        .plugin(tauri_plugin_single_instance::init(|app, _, _| show(app)))
        .plugin(tauri_plugin_notification::init())
        .invoke_handler(tauri::generate_handler![
            get_state,
            get_history,
            perform,
            confirm,
            revert,
            set_name,
            add_rule,
            remove_rule,
            set_block_unknown,
            resume_rules,
            recover
        ])
        .setup(move |app| {
            let handle = app.handle().clone();
            let mut tray = TrayIconBuilder::with_id("main")
                .tooltip("PortDeck")
                .menu(&tray_menu(&handle, None)?)
                .on_menu_event(|app, e| on_menu(app, e.id().as_ref()));
            if let Some(icon) = app.default_window_icon() {
                tray = tray.icon(icon.clone());
            }
            tray.build(app)?;
            if !hidden {
                show(&handle);
            }
            follow(handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing keeps the tray alive.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .run(tauri::generate_context!())
        .expect("failed to start PortDeck");
}
