# LovelySix

A binaural hybrid synthesizer for Windows, as a CLAP plugin, a VST3 plugin and a
standalone app. It recreates the architecture and behaviour of the UDO Super 6 in original code:
digital oscillators and modulation, an analog-style filter and amplifier, and voices that can play in
pairs with the left and right ear running separately.

LovelySix is an independent project. It is not made, endorsed or supported by UDO Audio. It contains no
firmware, samples, wavetables or artwork from the hardware. "Super 6" is mentioned only to say what
inspired it.

![The LovelySix app playing the preset Wide Open Sky](docs/panel.png)

## Install

Build it first (below), or take the three files from `target\bundled`.

| File | Copy to | Used by |
| --- | --- | --- |
| `LovelySix.vst3` (a folder) | `C:\Program Files\Common Files\VST3` | Ableton Live, and any VST3 host |
| `LovelySix.clap` | `C:\Program Files\Common Files\CLAP` | Bitwig Studio, REAPER and other CLAP hosts |
| `LovelySix.exe` | anywhere | runs by itself |

Windows asks for administrator rights for the two system folders. From PowerShell started as
administrator, in the project folder:

```powershell
$vst3 = "$env:CommonProgramFiles\VST3"
$clap = "$env:CommonProgramFiles\CLAP"
New-Item -ItemType Directory -Force $vst3, $clap | Out-Null
Remove-Item "$vst3\LovelySix.vst3" -Recurse -Force -ErrorAction SilentlyContinue
Copy-Item target\bundled\LovelySix.vst3 $vst3 -Recurse
Copy-Item target\bundled\LovelySix.clap $clap
```

### Ableton Live

Live on Windows loads VST2 and VST3 plugins. It
[does not load CLAP](https://www.ableton.com/en/live-manual/12/using-plug-ins/), so use the VST3.

1. Copy `LovelySix.vst3` as above.
2. In Live, open Settings, then Plug-Ins, and turn on Use VST3 Plug-In System Folders.
3. Press Rescan. LovelySix appears in the browser under Plug-Ins, VST3.
4. Drag it onto a MIDI track.

Without administrator rights, put `LovelySix.vst3` in a folder of your own, choose that folder with VST3
Plug-In Custom Folder and rescan
([Ableton's guide](https://help.ableton.com/hc/en-us/articles/209071729-Using-VST-plug-ins-on-Windows)).

For an MPE controller, turn on MPE both for the plugin in Live and with the MPE button on the panel.

### Standalone

Start `LovelySix.exe`. It plays through the default Windows output at that output's own sample rate and
listens to every MIDI input. Without a MIDI keyboard:

- click the keys on the panel (lower on a key plays harder), or
- type: `A W S E D F T G Y H U J K` are the notes from C upwards, `Z` and `X` change the octave. Caps Lock
  has to be off.

If two programs want the same MIDI port, whichever starts first usually gets it. Close LovelySix before
opening a DAW that needs the port.

`LovelySix.exe --list` shows the outputs and MIDI inputs, `--help` the options:

```text
--output-device <NAME>    play through another output
--midi-input <NAME>       listen to this input only
--sample-rate <HZ>        default: what the output is set to
--period-size <SAMPLES>   default: the smallest that works
--dpi-scale <FACTOR>      default: the display's own scaling, or less if the panel would not fit
--backend <NAME>          wasapi (default), jack, or dummy for no sound
```

The output has to be stereo. If Windows has it set to surround, the app says so and stops.

## Build on Windows

You need:

1. [Rust](https://rustup.rs) for `x86_64-pc-windows-msvc` (the default).
2. Visual Studio or its Build Tools with Desktop development with C++.

```powershell
cargo xtask bundle lovelysix-plugin --release
```

The results are in `target\bundled`. The first build downloads its dependencies and takes a few minutes.
Cargo warns about two files called `lovelysix_plugin.pdb`; that is harmless, because the bundler needs
the app and the plugin to share a name and release builds carry no debug symbols.

The code targets x86-64-v2 processors, which covers PCs since about 2009. For your own machine only,
`-C target-cpu=native` in `.cargo\config.toml` can lower the processor load.

## Playing it

Every control is on the panel; there are no menus except the preset list. Point at a control and the
display shows its exact value.

- Drag a fader up or down. Hold Shift for fine steps. The mouse wheel works too.
- Double-click or right-click puts it back to its default.
- `<` and `>` step through the presets, and a click on the preset name opens the list. SAVE asks for a name
  and keeps your own in `Documents\LovelySix\Presets`, as readable JSON files you can share. Set the
  environment variable `LOVELYSIX_PRESETS` to use another folder.
- Drag a sequencer step up or down for its note, right-click to empty it. RECORD fills steps from the
  keyboard, and LAST ends the pattern at the selected step.
- In the modulation matrix every cell is an amount: drag up for positive, down for negative.

**BINAURAL** is the heart of it. Off, there are twelve mono voices, spread between the ears by the
WIDTH fader. On, there are six voices made of a left and a right half, each with its own oscillators, filter
and amplifier. LR PH then sets how far LFO 1 runs apart in the two ears. Use headphones.

**12 VOICES** doubles the count when six notes are not enough: twelve voices in stereo, or 24 in mono, where
the button reads 24 VOICES. Six is the default. Presets leave this setting alone; a DAW saves it with the
project, and the app starts at six.

Twice the voices take about twice the processor time, but only while they sound. On a Ryzen 9 5900XT the
heaviest kind of patch with all twelve held uses about half a core at 4X oversampling and a whole core at
8X, which is too much to play live. Stay at 4X with twelve voices unless the patch is light.

**LFO 1** goes from one cycle in twenty seconds to 20 kHz. RANGE set to TRACK makes it follow the
keyboard, for FM that stays in tune.

| MIDI | Effect |
| --- | --- |
| Pitch bend, CC 1 | bender and modulation wheel |
| CC 64 | sustain pedal |
| CC 69 | holds the delay (freeze) |
| Channel or polyphonic aftertouch | TOUCH row of the matrix |
| CC 74, MPE slide, CLAP brightness | SLIDE row of the matrix |
| CLAP and MPE per-note pitch, pan, volume | the note alone |

## Factory presets

| | Preset | Kind | Shows |
| --- | --- | --- | --- |
| 1 | Wide Open Sky | Pad | Super Wave pad, filters sweeping in opposite directions per ear |
| 2 | Glass Tide | Pad | two copies of a turning wavetable, one per ear |
| 3 | Slow Lantern | Pad | binaural pulse-width breathing |
| 4 | Two Rooms | Pad | tremolo handed from ear to ear |
| 5 | Choir of Sixes | Pad | resonance with late vibrato |
| 6 | Northern Lamp | Pad | a Super Wave stack whose spread is modulated |
| 7 | Paper Lungs | Pad | looping ENV 1 as breath |
| 8 | Cathedral Fog | Pad | vowel waves in a long echo |
| 9 | Opposite Weather | Pad | pulse width and filter half a cycle apart per ear |
| 10 | Ensemble Strings | Strings | twelve mono voices and both choruses |
| 11 | Late Quartet | Strings | velocity, touch and late vibrato |
| 12 | Frozen Violins | Strings | tremolo out of step between the ears |
| 13 | Harbor Brass | Brass | velocity opening the filter |
| 14 | Copper Parade | Brass | a wide stack for short chords |
| 15 | Linear Bells | Keys | linear FM from DDS 2 |
| 16 | Velvet Tines | Keys | electric piano from linear FM |
| 17 | Felt Hammer | Keys | ENV 1 following the keyboard |
| 18 | Music Box Moon | Keys | notes placed from left to right by pitch |
| 19 | Drawbar Chapel | Organ | a rotor on the wheel |
| 20 | Reed Cabinet | Organ | wave slot 2 with a narrow pulse |
| 21 | Copper Strings | Pluck | filter pluck with full key tracking |
| 22 | Rain on Glass | Pluck | a random wave and side for every note |
| 23 | Nylon Ghost | Pluck | a short burst of FM as the attack |
| 24 | Super Lead | Lead | the full Super Wave, seven saws per ear |
| 25 | Torn Sync | Lead | hard sync swept by ENV 1 |
| 26 | Legato Ribbon | Lead | gliding mono lead |
| 27 | Paper Kite | Lead | delayed vibrato on a near-sine |
| 28 | Stacked Fifths | Lead | unison with octave and fifth |
| 29 | Hollow Blade | Lead | touch moving through the wave slots |
| 30 | Round Bass | Bass | sub-oscillator, mono in both ears |
| 31 | Deep Floor | Bass | a sine through the second drive stage |
| 32 | Growl Cellar | Bass | DDS 2 on the filter at audio rate |
| 33 | Wide Load | Bass | beating saws over a steady low end |
| 34 | Pulse Runner | Bass | ENV 1 on the pulse width |
| 35 | Ring Foundry | FM | LFO 1 at audio rate on pitch |
| 36 | Tuned Static | FM | LFO 1 at audio rate on the singing filter |
| 37 | Iron Lotus | FM | LFO 1 as a ring modulator in tune with the keys |
| 38 | Rising Motor | FM | LFO 1 climbing from wobble to audio rate |
| 39 | Rubber Circuit | Sequence | the sequencer with accents and slides; hold one key |
| 40 | Clockwork Garden | Sequence | arpeggio into the synced delay |
| 41 | Night Bus | Sequence | a 16-step line; hold one key |
| 42 | Polar Arp | Sequence | three octaves with swing |
| 43 | Slow Signal | Sequence | two-note steps; hold one key |
| 44 | Loose Gears | Sequence | random arpeggio, random filter |
| 45 | Breathing Machine | Texture | looping ENV 1 and sample and hold |
| 46 | Far Machinery | Texture | cross modulation two octaves down |
| 47 | Radio Snow | Texture | filtered noise drifting past |
| 48 | Undertow | Texture | ENV 1 looping at a different speed per key |

## What differs from the hardware

LovelySix follows the published manual, not measurements of a unit. Nobody has compared the two side by
side, so expect the same way of working and a similar character, not an identical sound.

- The 16 waves are original. So are the filter model and its calibration, based on what is publicly known
  about SSI2144-style filters.
- Some controls that share a knob on the hardware have their own: pulse width and its modulation, detune
  and its modulation.
- Added: linear FM, LFO 1 ranges and extra shapes, gate length, drift amount, envelope delay and hold, a
  10 x 12 matrix that is always visible, saving presets as JSON.
- The high-pass is two-pole. The hardware's slope is not published.
- No audio input, and no dual-layer mode yet. `SynthLayer` holds a complete synthesizer, so a two-layer
  instrument would run two of them.
- Oversampling delays the sound by about 31 samples at 48 kHz (0.6 ms). This is not reported to the
  host.

## The code

| Crate | Contents |
| --- | --- |
| `crates/lovelysix-dsp` | The engine. No dependencies on a host or interface, no `unsafe`, no allocation after start-up. |
| `crates/lovelysix-plugin` | nih-plug wrapper, parameters, presets, MIDI, the panel, the app. |
| `crates/lovelysix-verify` | Measures the engine from the command line. |
| `xtask` | `cargo xtask bundle`. |

```powershell
cargo test --release                             # unit tests, presets, every control on the panel
cargo run --release -p lovelysix-verify -- check  # spectra, tuning, timing, stability, real-time safety
cargo run --release -p lovelysix-verify -- render renders   # WAV files to listen to
cargo run --release -p lovelysix-verify -- speed  # processor load
cargo test --release -p lovelysix-plugin --test typing -- --ignored   # types into a real window
```

The panel tests also save pictures of the panel in `target\panel`. The typing test opens the panel in a
host window that keeps every key for itself, so it needs a desktop and OpenGL.

### Validators

Run against the release build:

- VST3: [pluginval](https://github.com/Tracktion/pluginval) passes at strictness 10, its highest level,
  with the interface tests on.
- CLAP: [clap-validator](https://github.com/free-audio/clap-validator) passes 31 of 44 tests, skips 9 that
  do not apply and fails 4. The four are in nih-plug, whose own `gain` example fails the same ones:
  `state-invalid-random` (it trusts a length in corrupted project data) and three
  `state-reproducibility` tests (it does not ask the host to rescan values after loading).

### Real-time safety

`process()` does not allocate, lock or wait for files. `check` counts heap operations in the engine, and
`--features assert-allocs` in a debug build aborts if the audio callback allocates.

Both validators run their whole suites that way without an allocation in `process()`. One case remains
outside it, in nih-plug: its queue holds 512 events per block (CLAP) or 1024 (VST3) and grows once if a
single block brings more. Only the fuzz tests get there.

## Licence

GPL-3.0-or-later, see `LICENSE`. nih-plug's VST3 support uses GPLv3 bindings, so a VST3 build has to be
under that licence. If you give the plugin to others, give them the source too.
