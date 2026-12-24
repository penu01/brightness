#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod display;
mod single_instance;
mod tray;
mod ui;

use crate::config::AppConfig;
use crate::display::wmi::WmiBrightnessClient;
use crate::display::{gamma, probe_all_monitors, probe_with_diagnostics, BackendKind};
use crate::single_instance::{NamedMutex, SingleInstance};
use eframe::egui;
use std::process::ExitCode;
use windows::core::PCWSTR;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};
use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONERROR, MB_OK};

const WINDOW_TITLE: &str = "LumaControl — Parlaklık Kontrolü";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let start_minimized = match parse_command(&args) {
        Ok(Command::Tray { minimized }) => minimized,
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
                    "LumaControl zaten çalışıyor ancak mevcut pencereye ulaşılamadı: {e}"
                ));
                return ExitCode::FAILURE;
            }
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            show_error_dialog(&format!("LumaControl başlatılamadı: {e}"));
            return ExitCode::FAILURE;
        }
    };
    let show_listener = instance.show_listener_starter();

    let _display_writer = match acquire_display_writer() {
        Ok(guard) => guard,
        Err(error) => {
            show_error_dialog(&error);
            return ExitCode::FAILURE;
        }
    };

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([ui::FLYOUT_WIDTH, 210.0])
            .with_visible(!start_minimized)
            .with_decorations(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_resizable(false),
        depth_buffer: 0,
        stencil_buffer: 0,
        multisampling: 0,
        ..Default::default()
    };

    if let Err(e) = eframe::run_native(
        "LumaControl",
        native_options,
        Box::new(move |cc| {
            Ok(Box::new(ui::LumaApp::new(
                cc,
                WINDOW_TITLE.to_string(),
                start_minimized,
                show_listener,
            )))
        }),
    ) {
        show_error_dialog(&format!("LumaControl penceresi başlatılamadı: {e}"));
        return ExitCode::FAILURE;
    }

    ExitCode::SUCCESS
}

fn show_error_dialog(message: &str) {
    let message: Vec<u16> = message.encode_utf16().chain(std::iter::once(0)).collect();
    let title: Vec<u16> = "LumaControl"
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message.as_ptr()),
            PCWSTR(title.as_ptr()),
            MB_OK | MB_ICONERROR,
        );
    }
}

#[derive(Debug, PartialEq, Eq)]
enum Command<'a> {
    Tray {
        minimized: bool,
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
    let usage = "Kullanım: LumaControl [--minimized | --list | --diagnose | --set [monitör_adı] <0-100> | --help]";
    let (monitor, percent) = match args {
        [] => return Ok(Command::Tray { minimized: false }),
        [arg] if arg == "--minimized" => return Ok(Command::Tray { minimized: true }),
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
        .ok_or_else(|| "Ekran denetimi başka bir LumaControl işlemi tarafından kullanılıyor. Sistem tepsisindeki uygulamayı kapatın veya diğer komutun tamamlanmasını bekleyin.".to_string())
}

fn run_cli(command: Command<'_>) -> Result<(), String> {
    if command == Command::Help {
        println!("LumaControl — Windows Parlaklık ve Kontrast Kontrolü (WMI + DDC/CI)");
        println!("Kullanım:");
        println!("  LumaControl                 Arayüzü ve sistem tepsisini başlat");
        println!("  LumaControl --minimized     Sistem tepsisinde gizli başlat");
        println!("  LumaControl --list          Algılanan monitörleri, parlaklık ve kontrastları listele");
        println!("  LumaControl --diagnose      Detaylı WMI & DDC/CI tanılama çalıştır");
        println!("  LumaControl --set <0-100>   Tüm erişilebilir ekranların parlaklığını ayarla");
        println!("  LumaControl --set <ad> <0-100>  Belirli monitörün parlaklığını ayarla");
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
            client.complete_brightness(client.request_brightness(&m.id, val, Default::default())?)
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
