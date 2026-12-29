#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

fn main() {
    typeditor_app::shell::run(std::env::args_os().nth(1).map(Into::into));
}
