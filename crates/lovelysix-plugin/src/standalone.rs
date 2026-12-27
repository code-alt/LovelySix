//! Starts LovelySix as an app.
//!
//! nih-plug's standalone wrapper does the work, but it assumes 48 kHz, takes no MIDI unless told
//! to, and aborts if the system returns a larger audio buffer than requested. This finds out what the
//! machine really offers and passes that on.

use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc;
use std::time::Duration;

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use midir::{Ignore, MidiInput, MidiInputConnection};
use nih_plug::wrapper::standalone::nih_export_standalone_with_args;

use crate::shared::STANDALONE_MIDI;
use crate::window::{Remembered, STANDALONE};
use crate::LovelySix;

/// The system's own audio, by the name nih-plug has for it.
const BACKEND: &str = if cfg!(target_os = "macos") {
    "core-audio"
} else if cfg!(windows) {
    "wasapi"
} else {
    "alsa"
};

/// Smallest buffer to ask for, in samples.
const PERIOD: u32 = 256;

const HELP: &str = "\
LovelySix

With no options, LovelySix plays through the default audio output at its own sample rate and
listens to every connected MIDI input. Without a MIDI keyboard, click the panel's keys or play
A W S E D F T G Y H U J K on the computer keyboard.

COMMON OPTIONS:
    --list                    show audio outputs and MIDI inputs
    --output-device <NAME>    play through another output
    --midi-input <NAME>       listen to this input only
    --sample-rate <HZ>        default: what the output is set to
    --period-size <SAMPLES>   default: the smallest that works
    --dpi-scale <FACTOR>      default: the display's own scaling and the last window size
    --backend <NAME>          default: the system's own; jack, or dummy for no sound
";

/// Value of `--name value`, `--name=value` or `-n value`.
fn option<'a>(args: &'a [String], long: &str, short: &str) -> Option<&'a str> {
    for (i, a) in args.iter().enumerate() {
        if a == long || (!short.is_empty() && a == short) {
            return Some(args.get(i + 1).map_or("", String::as_str));
        }
        if let Some(v) = a.strip_prefix(long).and_then(|rest| rest.strip_prefix('=')) {
            return Some(v);
        }
    }
    None
}

fn find_output(name: Option<&str>) -> Result<cpal::Device, String> {
    let host = cpal::default_host();
    match name {
        None => host
            .default_output_device()
            .ok_or_else(|| "There is no audio output device.".to_string()),
        Some(name) => host
            .output_devices()
            .map_err(|e| e.to_string())?
            .find(|d| d.name().is_ok_and(|n| n == name))
            .ok_or_else(|| format!("There is no audio output called \"{name}\".")),
    }
}

/// Opens the output for a moment and reports the most samples it ever asks for at once.
fn largest_request(device: &cpal::Device, rate: u32, period: u32) -> Result<u32, String> {
    let config = cpal::StreamConfig {
        channels: 2,
        sample_rate: cpal::SampleRate(rate),
        buffer_size: cpal::BufferSize::Fixed(period),
    };
    let format = device
        .default_output_config()
        .map_err(|e| e.to_string())?
        .sample_format();
    let (send, receive) = mpsc::channel();
    let stream = device
        .build_output_stream_raw(
            &config,
            format,
            move |data, _| {
                data.bytes_mut().fill(0);
                let _ = send.send(data.len() as u32 / 2);
            },
            |_| {},
            None,
        )
        .map_err(|e| e.to_string())?;
    stream.play().map_err(|e| e.to_string())?;
    let mut largest = 0;
    for _ in 0..4 {
        match receive.recv_timeout(Duration::from_millis(500)) {
            Ok(n) => largest = largest.max(n),
            Err(_) => return Err("The audio output does not start.".to_string()),
        }
    }
    Ok(largest)
}

/// Finds a buffer size that the wrapper can request without being given more.
fn settle_period(device: &cpal::Device, rate: u32, wanted: u32) -> Result<u32, String> {
    let mut period = wanted;
    for _ in 0..4 {
        let got = largest_request(device, rate, period)?;
        if got <= period {
            return Ok(period);
        }
        period = got;
    }
    Ok(period * 2)
}

/// Audio settings to add to the command line.
fn choose_audio(args: &[String]) -> Result<Vec<String>, String> {
    let device = find_output(option(args, "--output-device", ""))?;
    let native = device.default_output_config().map_err(|e| e.to_string())?;
    if native.channels() != 2 {
        let name = device.name().unwrap_or_default();
        return Err(format!(
            "\"{name}\" has {} channels and LovelySix needs a stereo output.\n\n\
             Pick a stereo device in the system's sound settings, or start LovelySix with \
             --output-device. Run it with --list to see the names.",
            native.channels()
        ));
    }
    let mut extra = Vec::new();
    let rate = match option(args, "--sample-rate", "-r").and_then(|r| r.parse::<f32>().ok()) {
        Some(rate) => rate as u32,
        None => {
            extra.push(format!("--sample-rate={}", native.sample_rate().0));
            native.sample_rate().0
        }
    };
    if option(args, "--period-size", "-p").is_none() {
        let period = settle_period(&device, rate, PERIOD)?;
        extra.push(format!("--period-size={period}"));
    }
    Ok(extra)
}

/// Opens every MIDI input. Ports that another program has taken are skipped.
fn open_midi() -> Vec<MidiInputConnection<()>> {
    let Ok(finder) = MidiInput::new("LovelySix") else {
        return Vec::new();
    };
    finder
        .ports()
        .iter()
        .filter_map(|port| {
            let mut input = MidiInput::new("LovelySix").ok()?;
            input.ignore(Ignore::All);
            input
                .connect(
                    port,
                    "LovelySix",
                    |_, bytes, _| {
                        if let [status @ 0x80..=0xEF, rest @ ..] = bytes {
                            let at = |i: usize| rest.get(i).copied().unwrap_or(0);
                            STANDALONE_MIDI.push([*status, at(0), at(1)]);
                        }
                    },
                    (),
                )
                .ok()
        })
        .collect()
}

fn list() {
    println!("Audio outputs:");
    if let Ok(devices) = cpal::default_host().output_devices() {
        for d in devices {
            let name = d.name().unwrap_or_default();
            match d.default_output_config() {
                Ok(c) => println!(
                    "  {name}  ({} channels, {} Hz)",
                    c.channels(),
                    c.sample_rate().0
                ),
                Err(_) => println!("  {name}  (unavailable)"),
            }
        }
    }
    println!("MIDI inputs:");
    if let Ok(midi) = MidiInput::new("LovelySix") {
        for port in midi.ports() {
            println!("  {}", midi.port_name(&port).unwrap_or_default());
        }
    }
}

/// Runs the app until its window closes. Returns whether it ended normally.
pub fn run(mut args: Vec<String>) -> bool {
    windows::attach_console();
    if args.iter().any(|a| a == "--help" || a == "-h") {
        print!("{HELP}");
        return true;
    }
    if args.iter().any(|a| a == "--list") {
        list();
        return true;
    }

    let backend = option(&args, "--backend", "-b").map(str::to_lowercase);
    if backend.is_none() {
        // Without this the wrapper would try JACK first.
        args.push(format!("--backend={BACKEND}"));
    }
    if backend.is_none_or(|b| b == BACKEND || b == "auto") {
        match choose_audio(&args) {
            Ok(extra) => args.extend(extra),
            Err(problem) => {
                windows::complain(&problem);
                return false;
            }
        }
    }
    if option(&args, "--dpi-scale", "").is_none() {
        let zoom = Remembered::load().app;
        args.push(format!("--dpi-scale={}", windows::window_scale(zoom)));
    }
    STANDALONE.store(true, Relaxed);
    // Keep the ports open for as long as the app runs.
    let _midi = match option(&args, "--midi-input", "") {
        Some(_) => Vec::new(),
        None => open_midi(),
    };
    nih_export_standalone_with_args::<LovelySix, _>(args)
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::System::Console::{
        AttachConsole, GetStdHandle, ATTACH_PARENT_PROCESS, STD_OUTPUT_HANDLE,
    };
    use windows_sys::Win32::UI::HiDpi::GetDpiForSystem;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        GetSystemMetrics, MessageBoxW, MB_ICONWARNING, MB_OK, SM_CXMAXIMIZED, SM_CYMAXIMIZED,
    };

    use crate::editor::{HEIGHT, WIDTH};

    /// A windowed app has no console of its own. Started from a terminal, use that one.
    pub fn attach_console() {
        // SAFETY: no arguments that could be invalid; failure just means there is no console.
        unsafe {
            // Attaching would throw away output that was redirected to a file.
            if GetStdHandle(STD_OUTPUT_HANDLE).is_null() {
                AttachConsole(ATTACH_PARENT_PROCESS);
            }
        }
    }

    /// Scale for a window `zoom` times the usual size, or less if it would not fit the display.
    pub fn window_scale(zoom: f32) -> f32 {
        use windows_sys::Win32::UI::HiDpi::{
            SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE,
        };
        // SAFETY: plain calls without pointers. The awareness has to be set before asking.
        let (dpi, w, h) = unsafe {
            SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE);
            (
                GetDpiForSystem(),
                GetSystemMetrics(SM_CXMAXIMIZED),
                GetSystemMetrics(SM_CYMAXIMIZED),
            )
        };
        // A maximised window is the room there is. Its frame and title take some of that.
        let scale = dpi as f32 / 96.0;
        let across = (w as f32 - 20.0 * scale) / WIDTH as f32;
        let down = (h as f32 - 48.0 * scale) / HEIGHT as f32;
        (scale * zoom).min(across).min(down).clamp(0.5, 4.0)
    }

    pub fn complain(message: &str) {
        eprintln!("{message}");
        let wide = |s: &str| s.encode_utf16().chain([0]).collect::<Vec<u16>>();
        let (text, title) = (wide(message), wide("LovelySix cannot play"));
        // SAFETY: both strings are null-terminated and outlive the call.
        unsafe {
            MessageBoxW(
                std::ptr::null_mut(),
                text.as_ptr(),
                title.as_ptr(),
                MB_OK | MB_ICONWARNING,
            )
        };
    }
}

#[cfg(not(windows))]
mod windows {
    pub fn attach_console() {}

    pub fn window_scale(zoom: f32) -> f32 {
        zoom
    }

    pub fn complain(message: &str) {
        eprintln!("{message}");
    }
}

#[cfg(test)]
mod tests {
    use super::option;

    #[test]
    fn reads_every_option_style() {
        let args: Vec<String> = ["x", "--sample-rate=44100", "-p", "512", "--midi-input"]
            .map(String::from)
            .to_vec();
        assert_eq!(option(&args, "--sample-rate", "-r"), Some("44100"));
        assert_eq!(option(&args, "--period-size", "-p"), Some("512"));
        assert_eq!(option(&args, "--midi-input", ""), Some(""));
        assert_eq!(option(&args, "--dpi-scale", ""), None);
    }
}
