//! Runs every measurement under `cargo test`.

use lovelysix_verify::checks::{Check, PHASE_1};
use lovelysix_verify::modulation::PHASE_2;

fn run(group: &[(&str, Check)]) {
    let mut failures = Vec::new();
    for (name, check) in group {
        for o in check() {
            println!("{name}: {}: {}", o.name, o.detail);
            if !o.pass {
                failures.push(format!("{name}: {}: {}", o.name, o.detail));
            }
        }
    }
    assert!(failures.is_empty(), "\n{}", failures.join("\n"));
}

#[test]
fn phase_1_core() {
    run(PHASE_1);
}

#[test]
fn phase_2_modulation_and_effects() {
    run(PHASE_2);
}
