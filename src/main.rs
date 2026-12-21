#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod config;
mod display;
mod single_instance;
mod tray;
mod ui;

use crate::config::AppConfig;
use crate::display::wmi::WmiBrightnessClient;
use crate::display::{ddcci, gamma, probe_all_monitors, BackendKind};
use crate::single_instance::SingleInstance;
use eframe::egui;
use windows::Win32::System::Console::{AttachConsole, ATTACH_PARENT_PROCESS};

const WINDOW_TITLE: &str = "LumaControl — Parlaklık Kontrolü";

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();

    // CLI mode for quick diagnostics or scripting
    if args.iter().any(|a| {
        matches!(
            a.as_str(),
            "--list" | "--set" | "--diagnose" | "--help" | "-h"
        )
    }) {
        unsafe {
            let _ = AttachConsole(ATTACH_PARENT_PROCESS);
        }
        run_cli(&args);
        return;
    }

    // Prevent duplicate instances & ghost tray icons; a second launch opens the existing flyout
    let instance = match SingleInstance::acquire() {
        Some(g) => g,
        None => {
            single_instance::signal_existing_instance();
            return;
        }
    };
    let show_listener = instance.show_listener_starter();

    let start_minimized = args.iter().any(|a| a == "--minimized");

    let native_options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title(WINDOW_TITLE)
            .with_inner_size([ui::FLYOUT_WIDTH, 210.0])
            .with_decorations(false)
            .with_taskbar(false)
            .with_always_on_top()
            .with_resizable(false),
        depth_buffer: 0,
        stencil_buffer: 0,
        multisampling: 0,
        ..Default::default()
    };

    let _ = eframe::run_native(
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
    );

    drop(instance);
}

fn run_cli(args: &[String]) {
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("LumaControl — Windows Parlaklık ve Kontrast Kontrolü (WMI + DDC/CI)");
        println!("Kullanım:");
        println!("  LumaControl                 Arayüzü ve sistem tepsisini başlat");
        println!("  LumaControl --minimized     Sistem tepsisinde gizli başlat");
        println!("  LumaControl --list          Algılanan monitörleri, parlaklık ve kontrastları listele");
        println!("  LumaControl --diagnose      Detaylı WMI & DDC/CI tanılama çalıştır");
        println!("  LumaControl --set <0-100>   Tüm erişilebilir ekranların parlaklığını ayarla");
        println!("  LumaControl --set <ad> <0-100>  Belirli monitörün parlaklığını ayarla");
        return;
    }

    let config = AppConfig::load();
    let wmi_client = WmiBrightnessClient::connect().ok();
    let monitors = probe_all_monitors(wmi_client.as_ref(), &config);

    if args.iter().any(|a| a == "--list" || a == "--diagnose") {
        if monitors.is_empty() {
            println!("Hiçbir aktif ekran bulunamadı.");
            return;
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
                m.id,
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
        return;
    }

    if let Some(pos) = args.iter().position(|a| a == "--set") {
        let rest = &args[pos + 1..];
        if rest.len() == 1 {
            let Ok(val) = rest[0].parse::<u32>() else {
                eprintln!("Geçersiz parlaklık değeri: {}", rest[0]);
                return;
            };
            let val = val.min(100);
            for m in &monitors {
                let res = apply_sync(m, wmi_client.as_ref(), val);
                match res {
                    Ok(()) => println!("OK: {} -> {}%", m.friendly_name, val),
                    Err(e) => eprintln!("HATA: {} -> {e}", m.friendly_name),
                }
            }
        } else if rest.len() >= 2 {
            let query = rest[0].to_lowercase();
            let Ok(val) = rest[1].parse::<u32>() else {
                eprintln!("Geçersiz parlaklık değeri: {}", rest[1]);
                return;
            };
            let val = val.min(100);
            let mut matched = false;
            for m in &monitors {
                if m.friendly_name.to_lowercase().contains(&query)
                    || m.id.to_lowercase().contains(&query)
                {
                    matched = true;
                    match apply_sync(m, wmi_client.as_ref(), val) {
                        Ok(()) => println!("OK: {} -> {}%", m.friendly_name, val),
                        Err(e) => eprintln!("HATA: {} -> {e}", m.friendly_name),
                    }
                }
            }
            if !matched {
                eprintln!("'{}' ile eşleşen monitör bulunamadı.", rest[0]);
            }
        } else {
            eprintln!("Kullanım: LumaControl --set [monitör_adı] <0-100>");
        }
    }
}

fn apply_sync(
    m: &display::MonitorState,
    wmi_client: Option<&WmiBrightnessClient>,
    val: u32,
) -> Result<(), String> {
    match m.backend {
        BackendKind::Wmi => wmi_client
            .ok_or_else(|| "WMI bağlantısı yok".to_string())?
            .set_brightness(val),
        BackendKind::DdcCi => ddcci::write_brightness(m.hmonitor_raw, val, m.max_vcp),
        BackendKind::SoftwareGamma => gamma::set_software_brightness(&m.id, val),
        BackendKind::Unavailable => Err("Donanım parlaklık desteği yanıt vermiyor".to_string()),
    }
}
