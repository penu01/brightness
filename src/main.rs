#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod display;
mod renderer;
mod single_instance;
mod tray;
mod ui;

use crate::config::{AppConfig, ConfigStore};
use crate::display::wmi::WmiBrightnessClient;
use crate::display::{gamma, probe_all_monitors, probe_with_diagnostics, BackendKind};
use crate::renderer::RenderBackend;
use crate::single_instance::{NamedMutex, SingleInstance};
use eframe::egui;
use std::cell::Cell;
use std::process::ExitCode;
use windows::core::PCWSTR;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::UI::WindowsAndMessaging::{
    MessageBoxW, MB_ICONERROR, MB_OK, MESSAGEBOX_RESULT, MESSAGEBOX_STYLE,
};

const WINDOW_TITLE: &str = "DimKit — Parlaklık Kontrolü";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (start_minimized, renderer) = match parse_command(&args) {
        Ok(Command::Tray {
            minimized,
            renderer,
        }) => (minimized, renderer),
        command => {
            unsafe {
                let _ = AttachConsole(ATTACH_PARENT_PROCESS);
            }
            return match command.and_then(run_cli) {
                Ok(()) => ExitCode::SUCCESS,
                Err(error) => {
                    eprintln!("HATA: {error}");
                    ExitCode::FAILURE
                }
            };
        }
    };

    // Prevent duplicate instances & ghost tray icons; a second launch opens the existing flyout
    let instance = match SingleInstance::acquire() {
        Ok(Some(g)) => g,
        Ok(None) => {
            if let Err(e) = single_instance::signal_existing_instance() {
                show_error_dialog(&format!(
                    "DimKit zaten çalışıyor ancak mevcut pencereye ulaşılamadı: {e}"
                ));
                return ExitCode::FAILURE;
            }
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            show_error_dialog(&format!("DimKit başlatılamadı: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let _display_writer = match acquire_display_writer() {
        Ok(guard) => guard,
        Err(error) => {
            show_error_dialog(&error);
            return ExitCode::FAILURE;
        }
    };

    let mut viewport = egui::ViewportBuilder::default()
        .with_title(WINDOW_TITLE)
        .with_inner_size([ui::FLYOUT_WIDTH, 210.0])
        .with_visible(!start_minimized)
        .with_decorations(false)
        .with_taskbar(false)
        .with_always_on_top()
        .with_resizable(false);
    if let Ok(icon) = load_app_icon() {
        viewport = viewport.with_icon(icon);
    }
    let native_options = eframe::NativeOptions {
        viewport,
        depth_buffer: 0,
        stencil_buffer: 0,
        multisampling: 0,
        // Reuse the winit event loop when a graphics backend fails during startup.
        run_and_return: true,
        ..Default::default()
    };

    let app_started = Cell::new(false);
    let config = ConfigStore::new(AppConfig::load());
    let preferred = config.render_backend();
    let backends = match renderer {
        Some(backend) => vec![backend],
        None => preferred
            .into_iter()
            .chain(
                RenderBackend::FALLBACK_ORDER
                    .into_iter()
                    .filter(|backend| Some(*backend) != preferred),
            )
            .collect(),
    };
    let mut errors = Vec::new();
    for backend in backends {
        match backend.run(
            "DimKit",
            native_options.clone(),
            Box::new(|cc| {
                app_started.set(true);
                Ok(Box::new(ui::DimKitApp::new(
                    cc,
                    WINDOW_TITLE.to_string(),
                    start_minimized,
                    instance.show_listener_starter(),
                    config.clone(),
                    backend,
                )))
            }),
        ) {
            Ok(()) => return ExitCode::SUCCESS,
            Err(error) => {
                errors.push(format!("{}: {error}", backend.name()));
                if app_started.get() || !renderer::is_startup_graphics_error(&error) {
                    break;
                }
            }
        }
    }

    show_error_dialog(&format!(
        "DimKit penceresi başlatılamadı.\n\n{}\n\nMonitörleri listelemek için DimKit.exe --list komutunu kullanabilirsiniz.",
        errors.join("\n")
    ));
    ExitCode::FAILURE
}

fn load_app_icon() -> Result<egui::IconData, String> {
    eframe::icon_data::from_png_bytes(include_bytes!("../assets/dimkit.png"))
        .map_err(|error| format!("İkon okunamadı: {error}"))
}

fn show_error_dialog(message: &str) {
    show_message_box(message, MB_OK | MB_ICONERROR);
}

fn show_message_box(message: &str, style: MESSAGEBOX_STYLE) -> MESSAGEBOX_RESULT {
    let message: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "DimKit".encode_utf16().chain(std::iter::once(0)).collect();
    // SAFETY: Both UTF-16 buffers are null-terminated and live throughout the call.
    unsafe {
        MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
        )
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Tray {
        minimized: bool,
        renderer: Option<RenderBackend>,
    },
    Help,
    List,
    Diagnose,
    Set {
        monitor: Option<&'a str>,
        percent: u32,
    },
}

fn parse_command(args: &[String]) -> Result<Command<'_>, String> {
    let (window_args, minimized) = match args {
        [first, rest @ ..] if first == "--minimized" => (rest, true),
        [rest @ .., last] if last == "--minimized" => (rest, true),
        _ => (args, false),
    };
    match window_args {
        [] => {
            return Ok(Command::Tray {
                minimized,
                renderer: None,
            })
        }
        [flag] => {
            if let Some(renderer) = RenderBackend::from_flag(flag) {
                return Ok(Command::Tray {
                    minimized,
                    renderer: Some(renderer),
                });
            }
        }
        _ => {}
    }

    let usage = "Kullanım: DimKit [[--minimized] [--dx9 | --dx11 | --dx12 | --compat] | --list | --diagnose | --set [monitör_adı] <0-100> | --help]";
    let (monitor, percent) = match args {
        [arg] if arg == "--help" || arg == "-h" => return Ok(Command::Help),
        [arg] if arg == "--list" => return Ok(Command::List),
        [arg] if arg == "--diagnose" => return Ok(Command::Diagnose),
        [arg, percent] if arg == "--set" => (None, percent),
        [arg, monitor, percent]
            if arg == "--set" && !monitor.trim().is_empty() && !monitor.starts_with("--") =>
        {
            (Some(monitor.as_str()), percent)
        }
        _ => return Err(usage.to_string()),
    };
    let percent = percent
        .parse::<u32>()
        .ok()
        .filter(|value| *value <= 100)
        .ok_or_else(|| format!("Geçersiz parlaklık değeri: {percent} (0–100)"))?;
    Ok(Command::Set { monitor, percent })
}

fn acquire_display_writer() -> Result<NamedMutex, String> {
    NamedMutex::try_display_writer()
        .map_err(|e| format!("Ekran yazma kilidi açılamadı: {e}"))?
        .ok_or_else(|| "Ekran denetimi başka bir DimKit işlemi tarafından kullanılıyor. Sistem tepsisindeki uygulamayı kapatın veya diğer komutun tamamlanmasını bekleyin.".to_string())
}

fn run_cli(command: Command<'_>) -> Result<(), String> {
    if command == Command::Help {
        println!("DimKit — Windows Parlaklık ve Kontrast Kontrolü (WMI + DDC/CI)");
        println!("Kullanım:");
        println!("  DimKit                 Arayüzü ve sistem tepsisini başlat");
        println!("  DimKit --minimized     Sistem tepsisinde gizli başlat");
        println!("  DimKit --dx9           Arayüzü Direct3D 9 ile başlat");
        println!("  DimKit --dx11          Arayüzü Direct3D 11 ile başlat");
        println!("  DimKit --dx12          Arayüzü Direct3D 12 ile başlat (--compat ile aynı)");
        println!(
            "  DimKit --list          Algılanan monitörleri, parlaklık ve kontrastları listele"
        );
        println!("  DimKit --diagnose      Detaylı WMI & DDC/CI tanılama çalıştır");
        println!("  DimKit --set <0-100>   Tüm erişilebilir ekranların parlaklığını ayarla");
        println!("  DimKit --set <ad> <0-100>  Belirli monitörün parlaklığını ayarla");
        println!("  --set kullanmadan önce sistem tepsisindeki uygulamayı kapatın.");
        return Ok(());
    }

    let _display_writer = if matches!(command, Command::Set { .. }) {
        Some(acquire_display_writer()?)
    } else {
        None
    };
    let config = AppConfig::load();
    let wmi_client = WmiBrightnessClient::connect();
    let monitors = if command == Command::Diagnose {
        match &wmi_client {
            Ok(_) => println!("WMI ROOT\\WMI bağlantısı: OK"),
            Err(error) => println!("WMI ROOT\\WMI bağlantısı: {error}"),
        }
        probe_with_diagnostics(wmi_client.as_ref().ok(), &config, |device, detail| {
            println!("  {device} | {detail}")
        })
    } else {
        probe_all_monitors(wmi_client.as_ref().ok(), &config)
    };

    if matches!(command, Command::List | Command::Diagnose) {
        if monitors.is_empty() {
            println!("Hiçbir aktif ekran bulunamadı.");
            return Ok(());
        }
        println!("Algılanan ekranlar ({}):", monitors.len());
        for (idx, m) in monitors.iter().enumerate() {
            let contrast_str = match m.contrast {
                Some(c) => format!(" | Kontrast: {c}%"),
                None => String::new(),
            };
            println!(
                "  [{}] {} ({}) | {} | {} | Parlaklık: {}%{}{}",
                idx + 1,
                m.friendly_name,
                m.gdi_device_name,
                m.connection_type,
                m.backend.label(),
                m.brightness,
                contrast_str,
                if m.is_primary { " [Ana]" } else { "" }
            );
            if let Some(note) = &m.status_note {
                println!("      Uyarı: {note}");
            }
        }
        return Ok(());
    }

    let Command::Set { monitor, percent } = command else {
        return Err("Geçersiz komut".to_string());
    };
    let query = monitor.map(str::to_lowercase);
    let (mut matched, mut failed) = (0, 0);
    for m in monitors.iter().filter(|m| {
        query.as_ref().is_none_or(|query| {
            [&m.friendly_name, &m.id, &m.gdi_device_name]
                .iter()
                .any(|name| name.to_lowercase().contains(query))
        })
    }) {
        matched += 1;
        match apply_sync(m, wmi_client.as_ref().ok(), percent) {
            Ok(applied) => println!("OK: {} -> {applied}%", m.friendly_name),
            Err(error) => {
                failed += 1;
                eprintln!("HATA: {} -> {error}", m.friendly_name);
            }
        }
    }
    if matched == 0 {
        return Err(match monitor {
            Some(name) => format!("'{name}' ile eşleşen monitör bulunamadı."),
            None => "Hiçbir aktif ekran bulunamadı.".to_string(),
        });
    }
    if failed > 0 {
        return Err(format!(
            "{matched} monitörün {failed} tanesinde parlaklık ayarlanamadı."
        ));
    }
    Ok(())
}

fn apply_sync(
    m: &display::MonitorState,
    wmi_client: Option<&WmiBrightnessClient>,
    val: u32,
) -> Result<u32, String> {
    match m.backend {
        BackendKind::Wmi => {
            let client = wmi_client.ok_or_else(|| "WMI bağlantısı yok".to_string())?;
            client
                .complete_brightness(client.request_brightness(&m.id, val, Default::default())?)
                .map_err(|error| error.message)
        }
        BackendKind::DdcCi => m.write_ddc_brightness(val).map(|()| val),
        BackendKind::SoftwareGamma => {
            gamma::set_software_brightness(&m.id, val, m.software_boost).map(|()| val)
        }
        BackendKind::Unavailable => Err("Donanım parlaklık desteği yanıt vermiyor".to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn graphics_options_can_start_visible_or_minimized() {
        for (args, minimized, renderer) in [
            (&["--compat"][..], false, RenderBackend::Dx12),
            (&["--dx12"][..], false, RenderBackend::Dx12),
            (&["--dx11", "--minimized"], true, RenderBackend::Dx11),
            (&["--minimized", "--dx9"], true, RenderBackend::Dx9),
        ] {
            let args: Vec<_> = args.iter().map(|arg| (*arg).to_owned()).collect();
            assert_eq!(
                parse_command(&args),
                Ok(Command::Tray {
                    minimized,
                    renderer: Some(renderer),
                })
            );
        }
        for flags in [
            ["--dx9", "--dx11"],
            ["--dx9", "--list"],
            ["--minimized", "--list"],
        ] {
            assert!(parse_command(&flags.map(str::to_owned)).is_err());
        }
    }

    #[test]
    fn cli_parses_named_and_all_monitor_sets() {
        let named = ["--set", "Monitor", "0"].map(str::to_owned);
        assert_eq!(
            parse_command(&named),
            Ok(Command::Set {
                monitor: Some("Monitor"),
                percent: 0
            })
        );
        let all = ["--set", "100"].map(str::to_owned);
        assert_eq!(
            parse_command(&all),
            Ok(Command::Set {
                monitor: None,
                percent: 100
            })
        );
        assert_eq!(parse_command(&["--diagnose".into()]), Ok(Command::Diagnose));
    }

    #[test]
    fn cli_rejects_invalid_writes_before_monitor_probe() {
        for args in [
            &["--set"][..],
            &["--set", "101"],
            &["--set", "-1"],
            &["--set", "Monitor", "50", "extra"],
            &["--set", "--list", "50"],
            &["--set", "", "50"],
        ] {
            assert!(
                parse_command(&args.iter().map(|arg| (*arg).into()).collect::<Vec<_>>()).is_err()
            );
        }
    }
}
