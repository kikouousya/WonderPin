// debug_window.rs — Floating debug panel showing UndoHistory

use eframe::egui;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

// ── Shared state ────────────────────────────────────────

/// Snapshot pushed from the main thread every frame (or on change).
#[derive(Clone, Default, PartialEq)]
pub struct UndoDebugSnapshot {
    pub undo_stack: Vec<String>,
    pub redo_stack: Vec<String>,
}

static WINDOW_OPEN: AtomicBool = AtomicBool::new(false);
static THREAD_ALIVE: AtomicBool = AtomicBool::new(false);
/// Latest snapshot from the main loop.
static SNAPSHOT: OnceLock<Mutex<UndoDebugSnapshot>> = OnceLock::new();
/// Signal the eframe thread to close the window.
static CLOSE_REQUESTED: AtomicBool = AtomicBool::new(false);

fn snapshot_store() -> &'static Mutex<UndoDebugSnapshot> {
    SNAPSHOT.get_or_init(|| Mutex::new(UndoDebugSnapshot::default()))
}

// ── Public API (main thread) ────────────────────────────

pub fn is_open() -> bool {
    WINDOW_OPEN.load(Ordering::SeqCst)
}

pub fn is_thread_alive() -> bool {
    THREAD_ALIVE.load(Ordering::SeqCst)
}

pub fn request_close() {
    if THREAD_ALIVE.load(Ordering::SeqCst) {
        CLOSE_REQUESTED.store(true, Ordering::SeqCst);
    }
}

pub fn close_and_wait(timeout_ms: u64) -> bool {
    request_close();
    let deadline = Instant::now() + Duration::from_millis(timeout_ms);
    while THREAD_ALIVE.load(Ordering::SeqCst) {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    true
}

/// Push a new snapshot for the debug window to display.
pub fn push_snapshot(snap: UndoDebugSnapshot) {
    if let Ok(mut guard) = snapshot_store().lock() {
        *guard = snap;
    }
}

/// Toggle the debug window: open if closed, hide if open.
pub fn toggle() {
    if THREAD_ALIVE.load(Ordering::SeqCst) {
        // Visible debug window toggles to close.
        CLOSE_REQUESTED.store(true, Ordering::SeqCst);
        return;
    }
    println!("[debug] undo snapshot toggle");
    WINDOW_OPEN.store(true, Ordering::SeqCst);
    THREAD_ALIVE.store(true, Ordering::SeqCst);
    CLOSE_REQUESTED.store(false, Ordering::SeqCst);

    std::thread::spawn(move || {
        struct CloseGuard;
        impl Drop for CloseGuard {
            fn drop(&mut self) {
                THREAD_ALIVE.store(false, Ordering::SeqCst);
                WINDOW_OPEN.store(false, Ordering::SeqCst);
                CLOSE_REQUESTED.store(false, Ordering::SeqCst);
            }
        }
        let _guard = CloseGuard;

        // Pin this thread to Per-Monitor V2 DPI awareness so that the
        // eframe/winit event loop cannot change the process-wide DPI
        // context, which would cause sticker windows on the main thread
        // to resize unexpectedly.
        #[cfg(target_os = "windows")]
        unsafe {
            use windows::Win32::UI::HiDpi::{
                SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
            };
            SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }

        let options = eframe::NativeOptions {
            event_loop_builder: Some(Box::new(|builder| {
                #[cfg(target_os = "windows")]
                {
                    use winit::platform::windows::EventLoopBuilderExtWindows;
                    builder.with_any_thread(true);
                    // Do NOT let winit set process-wide DPI awareness —
                    // that would break sticker windows on the main thread.
                    // Thread-level DPI is already pinned to Per-Monitor V2 above.
                    builder.with_dpi_aware(false);
                }
            })),
            viewport: crate::utils::app_icon::apply_viewport_icon(
                egui::ViewportBuilder::default()
                    .with_inner_size([340.0, 480.0])
                    .with_min_inner_size([260.0, 200.0])
                    .with_always_on_top()
                    .with_title("WonderPin Debug — Undo History"),
            ),
            ..Default::default()
        };
        println!("[debug] undo snapshot window run");

        let _ = eframe::run_native(
            "WonderPin Debug",
            options,
            Box::new(|cc| {
                configure_style(&cc.egui_ctx);
                Ok(Box::new(DebugApp::default()))
            }),
        );
        println!("[debug] undo snapshot window exit");
    });
}

// ── eframe App ──────────────────────────────────────────

#[derive(Default)]
struct DebugApp {
    /// Cached snapshot — only updated when the data actually changes.
    cached_snap: UndoDebugSnapshot,
    /// Whether the undo stack section is expanded.
    undo_expanded: bool,
    /// Whether the redo stack section is expanded.
    redo_expanded: bool,
}

impl DebugApp {
    fn render_stack_section(
        ui: &mut egui::Ui,
        label: &str,
        stack: &[String],
        expanded: &mut bool,
        scroll_id: &str,
        max_height_frac: f32,
    ) {
        let header_text = format!("{} ({})", label, stack.len());
        let icon = if *expanded { "▾" } else { "▸" };
        let header = ui.horizontal(|ui| {
            let toggle = ui.selectable_label(false,
                egui::RichText::new(format!("{} {}", icon, header_text)).strong());
            if toggle.clicked() {
                *expanded = !*expanded;
            }
        });

        if *expanded {
            egui::ScrollArea::vertical()
                .id_salt(scroll_id)
                .max_height(ui.available_height() * max_height_frac)
                .show(ui, |ui| {
                    if stack.is_empty() {
                        ui.weak("(empty)");
                    } else {
                        for (i, entry) in stack.iter().enumerate().rev() {
                            let prefix = if i == stack.len() - 1 { "▸ " } else { "  " };
                            let text = format!("{}{}: {}", prefix, i + 1, entry);
                            // Use a selectable label so the user can click to copy.
                            let resp = ui.add(
                                egui::Label::new(&text).selectable(true)
                            );
                            resp.context_menu(|ui| {
                                if ui.button("Copy").clicked() {
                                    ui.ctx().copy_text(text.clone());
                                    ui.close_menu();
                                }
                            });
                        }
                    }
                });
        }
    }
}

impl eframe::App for DebugApp {
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Close request
        if CLOSE_REQUESTED.compare_exchange(true, false, Ordering::SeqCst, Ordering::SeqCst).is_ok() {
            WINDOW_OPEN.store(false, Ordering::SeqCst);
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
            return;
        }

        if ctx.input(|i| i.viewport().close_requested()) {
            WINDOW_OPEN.store(false, Ordering::SeqCst);
        }

        // Only update cached snapshot when data actually changes (no flickering).
        if let Ok(guard) = snapshot_store().lock() {
            if *guard != self.cached_snap {
                self.cached_snap = guard.clone();
            }
        }

        // Repaint periodically to pick up new snapshots.
        ctx.request_repaint_after(Duration::from_millis(250));
    }

    fn ui(&mut self, _ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = _ui.ctx().clone();
        egui::CentralPanel::default().show(&ctx, |ui| {
            ui.heading("Undo History Debug");
            ui.separator();

            // Undo stack (collapsible)
            Self::render_stack_section(
                ui,
                "Undo Stack",
                &self.cached_snap.undo_stack,
                &mut self.undo_expanded,
                "undo_scroll",
                0.45,
            );

            ui.separator();

            // Redo stack (collapsible)
            Self::render_stack_section(
                ui,
                "Redo Stack",
                &self.cached_snap.redo_stack,
                &mut self.redo_expanded,
                "redo_scroll",
                1.0,
            );
        });
    }

}

// ── Style ───────────────────────────────────────────────

fn configure_style(ctx: &egui::Context) {
    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(6.0, 4.0);
    ctx.set_style(style);

    let mut fonts = egui::FontDefinitions::default();
    let font_data = include_bytes!("../assets/msyh.ttc");
    fonts.font_data.insert(
        "chinese_fallback".to_owned(),
        std::sync::Arc::new(egui::FontData::from_static(font_data)),
    );
    fonts
        .families
        .entry(egui::FontFamily::Proportional)
        .or_default()
        .push("chinese_fallback".to_string());
    ctx.set_fonts(fonts);
}
