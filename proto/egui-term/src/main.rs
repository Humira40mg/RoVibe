//! Throw-away prototype for the toolkit comparison (plan §2): a sidebar, tabs and embedded terminals,
//! like RoVibe's window, built with eframe/egui + egui_term (alacritty_terminal). Ctrl+Shift+T opens a terminal.
//! Not part of RoVibe; kept only so the measurement can be reproduced.

use std::sync::mpsc::{Receiver, Sender, channel};

use eframe::egui;
use egui_term::{BackendSettings, PtyEvent, TerminalBackend, TerminalView};

struct App {
    terms: Vec<TerminalBackend>,
    active: usize,
    next_id: u64,
    tx: Sender<(u64, PtyEvent)>,
    rx: Receiver<(u64, PtyEvent)>,
}

impl App {
    fn open(&mut self, ctx: &egui::Context) {
        let shell = std::env::var("SHELL").unwrap_or_else(|_| "/bin/sh".into());
        let settings = BackendSettings { shell, ..Default::default() };
        if let Ok(b) = TerminalBackend::new(self.next_id, ctx.clone(), self.tx.clone(), settings) {
            self.terms.push(b);
            self.active = self.terms.len() - 1;
            self.next_id += 1;
        }
    }
}

impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        while let Ok((id, ev)) = self.rx.try_recv() {
            if let PtyEvent::Exit = ev {
                self.terms.retain(|t| t.id != id);
                self.active = self.active.min(self.terms.len().saturating_sub(1));
            }
        }
        if ctx.input(|i| i.modifiers.ctrl && i.modifiers.shift && i.key_pressed(egui::Key::T)) {
            self.open(ctx);
        }
        egui::SidePanel::left("games").exact_width(220.0).show(ctx, |ui| {
            ui.heading("Games");
            ui.label("Boat Game");
            ui.label("Rhythm Game");
        });
        egui::TopBottomPanel::bottom("status").show(ctx, |ui| ui.label("Studio: free   GPU: free   Queue: empty"));
        egui::CentralPanel::default().show(ctx, |ui| {
            ui.horizontal(|ui| {
                for i in 0..self.terms.len() {
                    if ui.selectable_label(i == self.active, format!("shell {}", i + 1)).clicked() {
                        self.active = i;
                    }
                }
            });
            if let Some(t) = self.terms.get_mut(self.active) {
                let size = ui.available_size();
                let view = TerminalView::new(ui, t).set_focus(true).set_size(size);
                ui.add(view);
            } else {
                ui.centered_and_justified(|ui| ui.label("Ctrl+Shift+T opens a terminal"));
            }
        });
    }
}

fn main() -> eframe::Result<()> {
    let (tx, rx) = channel();
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_title("egui-term").with_inner_size([1280.0, 800.0]),
        ..Default::default()
    };
    eframe::run_native(
        "egui-term",
        options,
        Box::new(|cc| {
            cc.egui_ctx.set_visuals(egui::Visuals::dark());
            Ok(Box::new(App { terms: vec![], active: 0, next_id: 0, tx, rx }))
        }),
    )
}
