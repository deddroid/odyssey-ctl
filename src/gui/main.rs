#![cfg_attr(windows, windows_subsystem = "windows")]

//! Desktop GUI. Environment variables:
//! * `ODYSSEY_CTL_DEMO=1`: in-memory monitor instead of a real one;
//! * `ODYSSEY_CTL_SCREENSHOTS=<dir>`: save a PNG of every page in every language, then exit
//!   (no tray, no single-instance check);
//! * `ODYSSEY_CTL_CONFIG_DIR=<dir>`: where settings.toml and presets.toml live.

mod app;
mod desktop;
mod i18n;
mod settings;
mod theme;
mod worker;

use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::{Arc, mpsc};

use clap::Parser;
use eframe::egui;
use odyssey_ctl::{actions, presets as preset_logic};

use desktop::{Cmd, Labels, Shell};
use i18n::tr;
use settings::{PreferredMonitorMissing, Settings};

#[derive(Parser)]
#[command(version, about = "Graphical control for Samsung Odyssey monitors")]
struct Args {
    /// I2C bus number (/dev/i2c-N); detected automatically when omitted.
    #[arg(long)]
    bus: Option<u32>,
    /// Start in the tray without opening the window (used by autostart).
    #[arg(long)]
    hidden: bool,
}

fn native_options() -> eframe::NativeOptions {
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("Odyssey Control")
        .with_app_id("odyssey-ctl")
        .with_inner_size([1000.0, 680.0])
        .with_min_inner_size([760.0, 480.0]);
    if let Some(icon) = desktop::window_icon() {
        viewport = viewport.with_icon(icon);
    }
    eframe::NativeOptions {
        viewport,
        ..Default::default()
    }
}

/// Applies a preset chosen from the tray while no window is open.
fn apply_preset_headless(
    explicit_bus: Option<u32>,
    name: &str,
) -> Result<(), PreferredMonitorMissing> {
    let Some(preset) = preset_logic::Presets::load()
        .list
        .into_iter()
        .find(|p| p.name == name)
    else {
        return Ok(());
    };
    let settings = Settings::load();
    let bus = settings.resolve_bus(explicit_bus).inspect_err(|_| {
        eprintln!(
            "preset {name}: {}",
            tr(settings.language, PreferredMonitorMissing::MESSAGE_KEY)
        );
    })?;
    match actions::open(bus) {
        Ok(mut opened) => {
            let report = preset_logic::apply(
                opened.monitor.as_mut(),
                &preset.values,
                settings.allow_unverified,
            );
            for (f, e) in report.failed {
                eprintln!("preset {name}: {}: {e}", f.name);
            }
        }
        Err(e) => eprintln!("preset {name}: {e}"),
    }
    Ok(())
}

/// Runs the GUI. With the tray enabled, closing the window keeps the program in the tray: the
/// window is destroyed and created again on "Show" (Wayland cannot hide a window, so this works
/// the same everywhere).
fn main() -> eframe::Result {
    let args = Args::parse();
    let screenshots = std::env::var_os("ODYSSEY_CTL_SCREENSHOTS").map(PathBuf::from);
    let settings = Settings::load();
    let lang = settings.language;

    let (tx, rx) = mpsc::channel::<Cmd>();
    if screenshots.is_none() && !desktop::claim_single_instance(tx.clone()) {
        return Ok(()); // the running instance shows its window
    }
    if screenshots.is_none() {
        desktop::spawn_window_service(tx.clone());
        if settings.per_app
            && let Err(e) = desktop::set_window_watch(true)
        {
            eprintln!("per-application presets: {e}");
        }
    }
    let tray =
        screenshots.is_none() && (settings.close_to_tray || settings.start_hidden || args.hidden);
    if tray {
        desktop::spawn_tray(
            tx.clone(),
            Labels {
                show: tr(lang, "tray.show"),
                quit: tr(lang, "tray.quit"),
                presets: tr(lang, "nav.presets"),
                tooltip: "Odyssey Control".into(),
            },
        );
    }

    // Commands arriving while the window is open act on it directly; the others wake the main
    // loop below.
    let shell = Arc::new(Shell::default());
    let (main_tx, main_rx) = mpsc::channel::<Cmd>();
    {
        let shell = shell.clone();
        std::thread::spawn(move || {
            // Preset last applied for a window, so a focus change inside the same rule is free.
            #[cfg(target_os = "linux")]
            let mut window_preset: Option<String> = None;
            for cmd in rx {
                let ctx = shell.ctx.lock().ok().and_then(|c| c.clone());
                let cmd = match cmd {
                    #[cfg(target_os = "linux")]
                    Cmd::Windows(list) => {
                        if let Ok(mut open) = shell.open_windows.lock() {
                            *open = list;
                        }
                        if let Some(ctx) = &ctx {
                            ctx.request_repaint();
                        }
                        continue;
                    }
                    #[cfg(target_os = "linux")]
                    Cmd::Window { class, title } => {
                        if class == desktop::OWN_WINDOW_CLASS {
                            continue;
                        }
                        let settings = Settings::load();
                        let presets = preset_logic::Presets::load();
                        // An empty class is the desktop: no application has the focus.
                        let desktop = class.is_empty();
                        if !desktop {
                            if let Ok(mut last) = shell.last_window.lock() {
                                *last = Some((class.clone(), title.clone()));
                            }
                            if let Some(ctx) = &ctx {
                                ctx.request_repaint();
                            }
                        }
                        let target = if desktop {
                            settings
                                .desktop_resets
                                .then_some(presets.app_default.as_deref())
                                .flatten()
                        } else {
                            presets.preset_for_window(&class, &title)
                        };
                        match target {
                            Some(name)
                                if settings.per_app && window_preset.as_deref() != Some(name) =>
                            {
                                window_preset = Some(name.to_string());
                                Cmd::Preset {
                                    name: name.to_string(),
                                    show_if_missing: false,
                                }
                            }
                            _ => continue,
                        }
                    }
                    other => other,
                };
                match (cmd, ctx) {
                    (Cmd::Show, Some(ctx)) => {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
                    }
                    (Cmd::Quit, Some(ctx)) => {
                        shell.quit.store(true, Ordering::SeqCst);
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    (Cmd::Preset { name, .. }, Some(ctx)) => {
                        if let Ok(mut q) = shell.preset_requests.lock() {
                            q.push(name);
                        }
                        ctx.request_repaint();
                    }
                    #[cfg(target_os = "linux")]
                    (Cmd::Window { .. } | Cmd::Windows(_), _) => unreachable!("handled above"),
                    (cmd, None) => {
                        if main_tx.send(cmd).is_err() {
                            return;
                        }
                    }
                }
            }
        });
    }

    let mut visible = !tray || !(args.hidden || settings.start_hidden);
    loop {
        if visible {
            let (sh, shots) = (shell.clone(), screenshots.clone());
            eframe::run_native(
                "odyssey-ctl",
                native_options(),
                Box::new(move |cc| Ok(Box::new(app::App::new(cc, sh, args.bus, shots)))),
            )?;
        }
        // The tray may have been switched off in the settings meanwhile.
        let keep = tray && Settings::load().close_to_tray;
        if shell.quit.load(Ordering::SeqCst) || !keep {
            return Ok(());
        }
        visible = false;
        match main_rx.recv() {
            Ok(Cmd::Show) => visible = true,
            Ok(Cmd::Preset {
                name,
                show_if_missing,
            }) => {
                if apply_preset_headless(args.bus, &name).is_err() && show_if_missing {
                    visible = true;
                }
            }
            #[cfg(target_os = "linux")]
            Ok(Cmd::Window { .. } | Cmd::Windows(_)) => {}
            Ok(Cmd::Quit) | Err(_) => return Ok(()),
        }
    }
}
