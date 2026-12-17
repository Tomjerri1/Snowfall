//! The settings window on macOS: a small titled window whose layer shows `SettingsView`'s pixels, with a view that
//! passes the mouse on. Everything runs on the main thread with the render loop, which pumps AppKit's events.

use super::screens::Layout;
use crate::app::AppState;
use crate::settings_view::{to_bgra, Actions, Fonts, SettingsView, CLIENT_HEIGHT, CLIENT_WIDTH};
use crate::tile_icons::animation_time;
use objc2::rc::Retained;
use objc2::runtime::AnyObject;
use objc2::{define_class, msg_send, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::{
    NSApplication, NSBackingStoreType, NSEvent, NSFloatingWindowLevel, NSResponder, NSScreen,
    NSView, NSWindow, NSWindowStyleMask, NSWindowTitleVisibility,
};
use objc2_core_foundation::CFRetained;
use objc2_core_graphics::{
    CGBitmapContextCreate, CGBitmapContextCreateImage, CGColorSpace, CGContext, CGImage,
    CGImageAlphaInfo, CGImageByteOrderInfo,
};
use objc2_foundation::{ns_string, NSObject, NSPoint, NSRect, NSSize};
use objc2_quartz_core::CATransaction;
use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// How often the open window is redrawn anyway, for changes made elsewhere (menu, update check, autostart).
const REFRESH: Duration = Duration::from_millis(250);
/// How often it is redrawn while the tiles' snowfall runs (15 frames a second).
const ANIMATION: Duration = Duration::from_millis(66);

#[derive(Clone, Copy)]
enum Mouse {
    Down(f64, f64),
    /// Only the x matters: sliders are horizontal.
    Dragged(f64),
    Up,
}

thread_local! {
    /// Mouse events the view received, for the window to handle on the next frame.
    static MOUSE: RefCell<Vec<Mouse>> = const { RefCell::new(Vec::new()) };
}

define_class!(
    // SAFETY: NSView has no subclassing requirements beyond being used on the main thread, and this class has no
    // Drop.
    #[unsafe(super(NSView, NSResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SnowfallSettingsView"]
    struct MouseView;

    impl MouseView {
        /// Top-left origin, like the layout.
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }

        /// A click on the window while another app is active already works the control.
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _event: Option<&NSEvent>) -> bool {
            true
        }

        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, event: &NSEvent) {
            let p = self.point(event);
            // The view lies under the title bar too: a press on the title band moves the window, as the system's
            // title bar did.
            if let Some(window) = self.window() {
                if p.y < title_height(&window, self) {
                    window.performWindowDragWithEvent(event);
                    return;
                }
            }
            MOUSE.with(|m| m.borrow_mut().push(Mouse::Down(p.x, p.y)));
        }

        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, event: &NSEvent) {
            let p = self.point(event);
            MOUSE.with(|m| m.borrow_mut().push(Mouse::Dragged(p.x)));
        }

        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, _event: &NSEvent) {
            MOUSE.with(|m| m.borrow_mut().push(Mouse::Up));
        }
    }
);

impl MouseView {
    fn new(mtm: MainThreadMarker, frame: NSRect) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: NSView's designated initializer with a valid frame.
        unsafe { msg_send![super(this), initWithFrame: frame] }
    }

    /// The event's position in the view, in points from its top-left corner.
    fn point(&self, event: &NSEvent) -> NSPoint {
        self.convertPoint_fromView(event.locationInWindow(), None)
    }
}

/// Height of the title bar over `view`, the window's full-size content view, in points.
fn title_height(window: &NSWindow, view: &NSView) -> f64 {
    (view.frame().size.height - window.contentLayoutRect().size.height).max(0.0)
}

fn macos_actions() -> Actions {
    Actions {
        autostart: crate::sys::unix_autostart::is_enabled,
        set_autostart: crate::sys::unix_autostart::set_enabled,
        start_update: crate::sys::unix_update::start,
        open_url: |url| {
            std::process::Command::new(crate::sys::system_tool("open"))
                .arg(url)
                .spawn()
                .is_ok()
        },
    }
}

pub struct SettingsWindow {
    mtm: MainThreadMarker,
    window: Retained<NSWindow>,
    view: Retained<MouseView>,
    settings: SettingsView,
    actions: Actions,
    /// Pixels per point of the screen the window was last drawn on.
    scale: f64,
    /// How much the layout is shrunk to fit the screen (1.0: not at all).
    fit: f64,
    /// Draws into `buf`; kept alive for as long as `buf` is, and remade when the size changes.
    bitmap: Option<(CFRetained<CGContext>, Vec<u8>, u32, u32)>,
    dirty: bool,
    drawn: Instant,
}

impl SettingsWindow {
    /// Creates the window, hidden.
    pub fn new(mtm: MainThreadMarker) -> Result<Self, String> {
        let size = NSSize::new(CLIENT_WIDTH as f64, CLIENT_HEIGHT as f64);
        let content = NSRect::new(NSPoint::new(0.0, 0.0), size);
        // SAFETY: a plain titled window created on the main thread with valid arguments.
        let window = unsafe {
            NSWindow::initWithContentRect_styleMask_backing_defer(
                mtm.alloc::<NSWindow>(),
                content,
                NSWindowStyleMask::Titled
                    | NSWindowStyleMask::Closable
                    | NSWindowStyleMask::FullSizeContentView,
                NSBackingStoreType::Buffered,
                false,
            )
        };
        // SAFETY: the window is owned here; the close button only orders it out.
        unsafe { window.setReleasedWhenClosed(false) };
        window.setTitle(ns_string!("Snowfall Settings"));
        // The window draws its own wintry title bar under a transparent system one: macOS keeps its buttons and
        // the dragging, the title is drawn with the rest.
        window.setTitlebarAppearsTransparent(true);
        window.setTitleVisibility(NSWindowTitleVisibility::Hidden);
        // Like the Windows one: above ordinary windows, and still there when another app is active.
        window.setLevel(NSFloatingWindowLevel);
        window.setHidesOnDeactivate(false);

        let view = MouseView::new(mtm, content);
        view.setWantsLayer(true);
        window.setContentView(Some(&view));
        // The content size is the whole window's now: make room for the title bar above the layout.
        let title = title_height(&window, &view);
        window.setContentSize(NSSize::new(
            CLIENT_WIDTH as f64,
            CLIENT_HEIGHT as f64 + title,
        ));

        Ok(Self {
            mtm,
            window,
            view,
            settings: SettingsView::new(Fonts::load()),
            actions: macos_actions(),
            scale: 2.0,
            fit: 1.0,
            bitmap: None,
            dirty: true,
            drawn: Instant::now(),
        })
    }

    /// Height of the system title bar the view lies under, in points: with a full-size content view the view
    /// fills the window, and `contentLayoutRect` is the part of it the title bar leaves free.
    fn title_height(&self) -> f64 {
        title_height(&self.window, &self.view)
    }

    fn visible(&self) -> bool {
        self.window.isVisible()
    }

    /// Opens the window in the bottom-right corner of the main screen's visible area, or closes it.
    pub fn toggle(&mut self) {
        if self.visible() {
            self.window.orderOut(None);
            self.settings.release();
            return;
        }
        if let Some(screen) = NSScreen::mainScreen(self.mtm) {
            let area = screen.visibleFrame();
            // With "Larger Text" a small screen has fewer points than the layout needs (a MacBook Air: 1024 x 640):
            // shrink it to fit between the menu bar and the Dock, title bar included.
            let title = self.title_height();
            let fit = ((area.size.width - 24.0) / CLIENT_WIDTH as f64)
                .min((area.size.height - 24.0 - title) / CLIENT_HEIGHT as f64)
                .clamp(0.4, 1.0);
            if fit != self.fit {
                self.fit = fit;
                self.window.setContentSize(NSSize::new(
                    (CLIENT_WIDTH as f64 * fit).round(),
                    (CLIENT_HEIGHT as f64 * fit).round() + title,
                ));
            }
            let frame = self.window.frame();
            self.window.setFrameOrigin(NSPoint::new(
                area.origin.x + area.size.width - frame.size.width - 12.0,
                area.origin.y + 12.0,
            ));
        }
        // An accessory app has to be made active for its window to come to the front and take clicks.
        #[allow(deprecated)]
        NSApplication::sharedApplication(self.mtm).activateIgnoringOtherApps(true);
        self.window.makeKeyAndOrderFront(None);
        self.dirty = true;
    }

    /// Handles the mouse and redraws the open window when something may have changed. Call every frame.
    pub fn tick(&mut self, state: &Arc<AppState>) {
        let events: Vec<Mouse> = MOUSE.with(|m| std::mem::take(&mut *m.borrow_mut()));
        if !self.visible() {
            self.settings.release();
            return;
        }
        let title = self.title_height();
        for event in events {
            match event {
                // The view is in points from the window's top, title bar included; the layout is in points at full
                // size below it.
                Mouse::Down(x, y) => {
                    self.dirty |= self.settings.press(
                        state,
                        &self.actions,
                        (x / self.fit).round() as i32,
                        ((y - title) / self.fit).round() as i32,
                    )
                }
                Mouse::Dragged(x) => {
                    self.dirty |= self.settings.drag(state, (x / self.fit).round() as i32)
                }
                Mouse::Up => self.settings.release(),
            }
        }

        // The control under the mouse, asked each frame rather than tracked with events.
        let p = self
            .view
            .convertPoint_fromView(self.window.mouseLocationOutsideOfEventStream(), None);
        let size = self.view.frame().size;
        let over = (0.0..=size.width).contains(&p.x) && (title..=size.height).contains(&p.y);
        self.dirty |= self.settings.hover(over.then(|| {
            (
                (p.x / self.fit).round() as i32,
                ((p.y - title) / self.fit).round() as i32,
            )
        }));

        let scale = self.window.backingScaleFactor();
        if scale != self.scale {
            self.scale = scale;
            self.dirty = true;
        }
        let interval = if SettingsView::animating(state) {
            ANIMATION
        } else {
            REFRESH
        };
        if !self.dirty && self.drawn.elapsed() < interval {
            return;
        }
        self.dirty = false;
        self.drawn = Instant::now();
        self.draw(state);
    }

    fn draw(&mut self, state: &AppState) {
        let width = self.view.frame().size.width as f32;
        let Some(pixmap) = self.settings.render_with_title(
            state,
            &self.actions,
            ((self.scale * self.fit) as f32, self.scale as f32),
            (width, self.title_height() as f32),
            animation_time(),
        ) else {
            return;
        };
        let (width, height) = (pixmap.width(), pixmap.height());
        let pixels = to_bgra(pixmap);
        if !matches!(&self.bitmap, Some((_, _, w, h)) if (*w, *h) == (width, height)) {
            self.bitmap = None;
            let Some(space) = CGColorSpace::new_device_rgb() else {
                return;
            };
            let mut buf = vec![0u8; pixels.len()];
            let info =
                CGImageByteOrderInfo::Order32Little.0 | CGImageAlphaInfo::PremultipliedFirst.0;
            // SAFETY: `buf` is `width * height * 4` bytes; its heap allocation does not move when the Vec does, and
            // it is kept, unchanged in size, next to the context for as long as the context.
            let context = unsafe {
                CGBitmapContextCreate(
                    buf.as_mut_ptr().cast::<c_void>(),
                    width as usize,
                    height as usize,
                    8,
                    width as usize * 4,
                    Some(&space as &CGColorSpace),
                    info,
                )
            };
            let Some(context) = context else {
                return;
            };
            self.bitmap = Some((context, buf, width, height));
        }
        let Some((context, buf, ..)) = &mut self.bitmap else {
            return;
        };
        buf.copy_from_slice(&pixels);
        // The image is a snapshot of the buffer.
        let Some(image) = CGBitmapContextCreateImage(Some(context)) else {
            return;
        };
        let Some(layer) = self.view.layer() else {
            return;
        };
        CATransaction::begin();
        CATransaction::setDisableActions(true);
        layer.setContentsScale(self.scale);
        // SAFETY: a `CGImage` is the expected type of a layer's contents; CoreFoundation objects are Objective-C
        // objects.
        unsafe {
            let contents = &*(&*image as *const CGImage as *const AnyObject);
            layer.setContents(Some(contents));
        }
        CATransaction::commit();
    }

    /// The open window, title bar included, in Quartz coordinates (left, top, right, bottom), for keeping snow off it.
    pub fn screen_rect(&self, layout: &Layout) -> Option<(i32, i32, i32, i32)> {
        if !self.visible() {
            return None;
        }
        let frame = self.window.frame();
        let left = frame.origin.x;
        let top = layout.quartz_y(frame.origin.y + frame.size.height);
        Some((
            left.round() as i32,
            top.round() as i32,
            (left + frame.size.width).round() as i32,
            (top + frame.size.height).round() as i32,
        ))
    }
}
