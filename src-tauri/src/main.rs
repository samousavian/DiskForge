#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    // Support launching directly onto a folder (including Persian Unicode paths!) from Explorer Context Menu or CLI
    let startup_path = std::env::args_os()
        .nth(1)
        .map(|os| os.to_string_lossy().into_owned())
        .filter(|s| !s.starts_with('-') && std::path::Path::new(s).exists());

    diskforge::run_app(startup_path);
}
