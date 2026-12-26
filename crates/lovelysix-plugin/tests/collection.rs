//! Imports a collection of real files, which are not part of this repository.
//!
//! `LOVELYSIX_COLLECTION` names a folder with waveforms and patches. Everything lands in a temporary
//! folder:
//!
//! ```text
//! cargo test --release -p lovelysix-plugin --test collection -- --ignored --nocapture
//! ```

use lovelysix_plugin::import::{loudness, run, Progress};
use lovelysix_plugin::params::SynthParams;
use lovelysix_plugin::preset;
use lovelysix_plugin::waves::Library;

#[test]
#[ignore = "needs a collection"]
fn a_collection_can_be_imported() {
    let source = std::env::var_os("LOVELYSIX_COLLECTION").expect("LOVELYSIX_COLLECTION is not set");
    let target = std::env::temp_dir().join("lovelysix-collection-test");
    let _ = std::fs::remove_dir_all(&target);
    std::env::set_var("LOVELYSIX_WAVES", target.join("waveforms"));
    std::env::set_var("LOVELYSIX_PRESETS", target.join("presets"));

    let sources: Vec<_> = std::env::split_paths(&source).collect();
    let start = std::time::Instant::now();
    for source in &sources {
        let report = run(std::slice::from_ref(source), &Progress::default());
        println!("{}\n  {}\n  {report:?}", source.display(), report.text());
    }
    println!("{:.1} s", start.elapsed().as_secs_f32());

    let library = Library::open();
    let params = SynthParams::default();
    for wave in &library.waves {
        println!("{:<28} {:<24} {}", wave.pack, wave.name, wave.id);
    }
    for p in preset::imported() {
        let (_, problems) = p.values(&params);
        assert!(problems.is_empty(), "{}: {problems:?}", p.name);
        let (body, peak) = loudness(&p, &params, &library);
        println!(
            "{} {:<28} body {body:6.1} peak {peak:6.1} level {:<6} {}",
            p.place, p.name, p.params["vca_level"], p.notes
        );
    }
}
