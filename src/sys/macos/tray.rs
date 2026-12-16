//! Status bar item. Like the Windows tray, a left click opens the settings window and a right click the menu:
//! Settings..., Pause, Stop, Clear and Quit.
//!
//! Built once with `tray-icon`; the check marks are re-synced from `AppState` after every click and twice a second.

use crate::app::AppState;
use crate::sys::tray_shared::snowflake_rgba;
use std::collections::HashMap;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tray_icon::menu::{
    CheckMenuItem, IsMenuItem, Menu, MenuEvent, MenuId, MenuItem, PredefinedMenuItem,
};
use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

const SYNC_INTERVAL: Duration = Duration::from_millis(500);
/// Menu bar icons are about 22 points tall; this is the @2x size.
const ICON_SIZE: u32 = 44;

#[derive(Clone, Copy)]
enum Action {
    Settings,
    Pause,
    Stop,
    Clear,
    Quit,
}

pub struct TrayUi {
    _tray: TrayIcon,
    state: Arc<AppState>,
    actions: HashMap<MenuId, Action>,
    pause: CheckMenuItem,
    stop: CheckMenuItem,
    last_sync: Instant,
}

impl TrayUi {
    pub fn new(state: Arc<AppState>) -> Result<Self, String> {
        let mut actions = HashMap::new();
        let menu = Menu::new();
        let add = |item: &dyn IsMenuItem| menu.append(item).map_err(|e| e.to_string());

        let settings = MenuItem::new("Settings...", true, None);
        let pause = CheckMenuItem::new("Pause", true, false, None);
        let stop = CheckMenuItem::new("Stop", true, false, None);
        let clear = MenuItem::new("Clear", true, None);
        let quit = MenuItem::new("Quit", true, None);
        actions.insert(settings.id().clone(), Action::Settings);
        actions.insert(pause.id().clone(), Action::Pause);
        actions.insert(stop.id().clone(), Action::Stop);
        actions.insert(clear.id().clone(), Action::Clear);
        actions.insert(quit.id().clone(), Action::Quit);

        add(&settings)?;
        add(&PredefinedMenuItem::separator())?;
        add(&pause)?;
        add(&stop)?;
        add(&clear)?;
        add(&PredefinedMenuItem::separator())?;
        add(&quit)?;

        let icon = Icon::from_rgba(snowflake_rgba(ICON_SIZE), ICON_SIZE, ICON_SIZE)
            .map_err(|e| e.to_string())?;
        let tray = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            // The menu opens on a right click; a left click opens the settings window, as on Windows.
            .with_menu_on_left_click(false)
            .with_tooltip("Snowfall")
            .with_icon(icon)
            .build()
            .map_err(|e| format!("cannot create the status bar item: {e}"))?;

        let mut ui = Self {
            _tray: tray,
            state,
            actions,
            pause,
            stop,
            last_sync: Instant::now(),
        };
        ui.sync();
        Ok(ui)
    }

    /// Handles clicks on the icon and in the menu, and refreshes the check marks. Call on the main thread,
    /// regularly.
    pub fn poll(&mut self) {
        while let Ok(event) = TrayIconEvent::receiver().try_recv() {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                self.run(Action::Settings);
            }
        }
        let mut clicked = false;
        while let Ok(event) = MenuEvent::receiver().try_recv() {
            if let Some(action) = self.actions.get(&event.id).copied() {
                self.run(action);
                clicked = true;
            }
        }
        if clicked || self.last_sync.elapsed() >= SYNC_INTERVAL {
            self.sync();
        }
    }

    fn run(&self, action: Action) {
        let state = &self.state;
        // In one step: the settings window may flip it at the same moment.
        let flip = |flag: &std::sync::atomic::AtomicBool| {
            flag.fetch_xor(true, Ordering::Relaxed);
        };
        match action {
            Action::Settings => state.settings_toggle.store(true, Ordering::Relaxed),
            Action::Pause => flip(&state.paused),
            Action::Stop => flip(&state.snowfall_stopped),
            Action::Clear => state.clear_requested.store(true, Ordering::Relaxed),
            Action::Quit => state.quit.store(true, Ordering::Relaxed),
        }
    }

    fn sync(&mut self) {
        self.last_sync = Instant::now();
        self.pause
            .set_checked(self.state.paused.load(Ordering::Relaxed));
        self.stop
            .set_checked(self.state.snowfall_stopped.load(Ordering::Relaxed));
    }
}
