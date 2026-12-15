//! Tray icon and menu through the StatusNotifierItem D-Bus protocol (KDE, and GNOME with the AppIndicator extension).
//!
//! Like the Windows tray: a left click opens the settings window, the menu has Settings..., Pause, Stop, Clear and
//! Quit. The menu is rebuilt from `AppState` each time it opens.

use crate::app::AppState;
use crate::sys::tray_shared::snowflake_rgba;
use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{CheckmarkItem, StandardItem};
use ksni::{Icon, MenuItem};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

pub struct SnowTray {
    state: Arc<AppState>,
    icon: Vec<Icon>,
}

fn check(label: &str, field: fn(&AppState) -> &AtomicBool, state: &AppState) -> MenuItem<SnowTray> {
    CheckmarkItem {
        label: label.into(),
        checked: field(state).load(Ordering::Relaxed),
        activate: Box::new(move |tray: &mut SnowTray| {
            // In one step: the settings window may flip it at the same moment.
            field(&tray.state).fetch_xor(true, Ordering::Relaxed);
        }),
        ..Default::default()
    }
    .into()
}

fn button(label: &str, activate: impl Fn(&mut SnowTray) + Send + 'static) -> MenuItem<SnowTray> {
    StandardItem {
        label: label.into(),
        activate: Box::new(activate),
        ..Default::default()
    }
    .into()
}

impl ksni::Tray for SnowTray {
    fn id(&self) -> String {
        "snowfall".into()
    }

    fn title(&self) -> String {
        "Snowfall".into()
    }

    fn icon_pixmap(&self) -> Vec<Icon> {
        self.icon.clone()
    }

    /// A left click opens or closes the settings window.
    fn activate(&mut self, _x: i32, _y: i32) {
        self.state.settings_toggle.store(true, Ordering::Relaxed);
    }

    // Overriding the default lets the host rebuild the menu from AppState every time it opens.
    fn menu_about_to_show(&mut self) {}

    fn menu(&self) -> Vec<MenuItem<Self>> {
        let state = &*self.state;
        vec![
            button("Settings...", |tray: &mut SnowTray| {
                tray.state.settings_toggle.store(true, Ordering::Relaxed);
            }),
            MenuItem::Separator,
            check("Pause", |s| &s.paused, state),
            check("Stop", |s| &s.snowfall_stopped, state),
            button("Clear", |tray: &mut SnowTray| {
                tray.state.clear_requested.store(true, Ordering::Relaxed);
            }),
            MenuItem::Separator,
            button("Quit", |tray: &mut SnowTray| {
                tray.state.quit.store(true, Ordering::Relaxed);
            }),
        ]
    }
}

/// The shared snowflake as ARGB32 in network byte order, which is what the protocol wants.
fn snowflake_icon(size: u32) -> Icon {
    let rgba = snowflake_rgba(size);
    let mut data = Vec::with_capacity(rgba.len());
    for px in rgba.as_chunks::<4>().0 {
        data.extend_from_slice(&[px[3], px[0], px[1], px[2]]);
    }
    Icon {
        width: size as i32,
        height: size as i32,
        data,
    }
}

/// Starts the tray service in the background. Returns `None` (after printing why) if D-Bus is unavailable.
pub fn spawn(state: Arc<AppState>) -> Option<Handle<SnowTray>> {
    let tray = SnowTray {
        state,
        icon: vec![snowflake_icon(32), snowflake_icon(22)],
    };
    // Spawn even when no StatusNotifierWatcher is running yet: the icon then appears once one starts.
    match tray.assume_sni_available(true).spawn() {
        Ok(handle) => Some(handle),
        Err(e) => {
            eprintln!("snowfall: tray icon unavailable: {e}");
            None
        }
    }
}
