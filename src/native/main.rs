#![cfg_attr(not(test), windows_subsystem = "windows")]
mod desk;
mod invite;
mod net;
mod paint;
mod pictures;
mod player;
use desk::runcheck;
#[path = "../desktop.rs"]
mod desktop;

mod profile;
mod ring;

use eframe::egui;

fn main() {
    if let Err(e) = start() {
        rfd::MessageDialog::new()
            .set_title("Vesper couldn't start")
            .set_description(format!("{e:#}"))
            .set_level(rfd::MessageLevel::Error)
            .show();
        std::process::exit(1);
    }
}

fn start() -> anyhow::Result<()> {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .worker_threads(4)
        .build()?;
    let _guard = runtime.enter();
    let demos = runcheck::options()?;
    let options = profile::Settings::read(demos.is_some());
    let size = demos.as_ref().map(|d| d.size).unwrap_or([1096., 732.]);
    let icon = image::load_from_memory(include_bytes!("../../design/vesper.ico"))
        .ok()
        .map(|img| egui::IconData {
            width: img.width(),
            height: img.height(),
            rgba: img.into_rgba8().into_raw(),
        });
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Vesper")
        .with_inner_size(size)
        .with_min_inner_size([414., 548.])
        .with_drag_and_drop(false);
    if let Some(icon) = icon {
        viewport = viewport.with_icon(icon);
    }
    let native = eframe::NativeOptions {
        viewport,
        persist_window: false,
        ..Default::default()
    };
    eframe::run_native(
        "Vesper",
        native,
        Box::new(move |cc| Ok(Box::new(desk::Desk::new(cc, options, demos)))),
    )
    .map_err(|e| anyhow::anyhow!("{e}"))
}
