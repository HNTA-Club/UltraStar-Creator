#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::path::PathBuf;

fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.get(1).map(String::as_str) == Some("--check-bass") {
        match usc::audio::BassLibs::load() {
            Ok(libs) => {
                let (bass, fx) = libs.versions();
                println!("BASS 0x{bass:08x} BASS_FX 0x{fx:08x}");
                return Ok(());
            }
            Err(err) => {
                eprintln!("{err}");
                std::process::exit(1);
            }
        }
    }
    if args.get(1).map(String::as_str) == Some("--split-stems") {
        let (Some(pcm_wav), Some(stems_dir)) = (args.get(2), args.get(3)) else {
            eprintln!("Usage: usc --split-stems <pcm_wav> <stems_dir>");
            std::process::exit(2);
        };
        if let Err(err) = usc::stems::run_split_stems_worker(
            std::path::Path::new(pcm_wav),
            std::path::Path::new(stems_dir),
        ) {
            eprintln!("{err}");
            std::process::exit(1);
        }
        return Ok(());
    }

    let initial_audio = args.get(1).map(PathBuf::from).filter(|p| p.is_file());
    let options = eframe::NativeOptions {
        vsync: false,
        viewport: eframe::egui::ViewportBuilder::default().with_inner_size([1150.0, 720.0]),
        ..Default::default()
    };

    eframe::run_native(
        "UltraStar Creator",
        options,
        Box::new(move |cc| Ok(Box::new(usc::app::UscApp::new(cc, initial_audio)))),
    )
}
