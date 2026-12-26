use std::path::PathBuf;
use std::process::ExitCode;

use lovelysix_verify::{checks, fixtures, modulation};

const HELP: &str = "\
lovelysix-verify: measure and render the LovelySix engine without a host

USAGE:
    lovelysix-verify [check]          run every measurement (default)
    lovelysix-verify render [DIR]     write WAV files to DIR (default: renders)
    lovelysix-verify speed            time twelve voices
";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.first().map(String::as_str) {
        None | Some("check") => check(),
        Some("render") => {
            let dir = PathBuf::from(args.get(1).map_or("renders", String::as_str));
            match fixtures::write_all(&dir) {
                Ok(files) => {
                    for f in files {
                        println!("{}", f.display());
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("could not write WAV files: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        Some("speed") => {
            speed();
            ExitCode::SUCCESS
        }
        _ => {
            print!("{HELP}");
            ExitCode::from(2)
        }
    }
}

fn speed() {
    for (name, factor, _) in checks::speed() {
        println!(
            "  {name}: {factor:.1}x real time ({:.1}% of one core)",
            100.0 / factor
        );
    }
}

fn check() -> ExitCode {
    let mut failed = 0;
    for (group, run) in checks::PHASE_1.iter().chain(modulation::PHASE_2) {
        println!("{group}");
        for o in run() {
            println!(
                "  {} {}: {}",
                if o.pass { "pass" } else { "FAIL" },
                o.name,
                o.detail
            );
            failed += !o.pass as usize;
        }
    }
    println!("speed");
    speed();
    if failed == 0 {
        println!("\nall checks passed");
        ExitCode::SUCCESS
    } else {
        println!("\n{failed} checks failed");
        ExitCode::FAILURE
    }
}
