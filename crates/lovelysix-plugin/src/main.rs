//! LovelySix as an app.

// No console window when started from Explorer.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::process::ExitCode;

fn main() -> ExitCode {
    if lovelysix_plugin::standalone::run(std::env::args().collect()) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}
