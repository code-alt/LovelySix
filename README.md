# LovelySix

A binaural hybrid synthesizer for Windows and macOS, as a CLAP plugin, a VST3 plugin and a
standalone app. It recreates the architecture and behaviour of the UDO Super 6 in original code:
digital oscillators and modulation, an analog-style filter and amplifier, and voices that can play in
pairs with the left and right ear running separately.

LovelySix is an independent project. It is not made, endorsed or supported by UDO Audio. It contains no
firmware, samples, wavetables, patches or artwork from the hardware. "Super 6" is mentioned only to say what
inspired it and which files it can read.

![The LovelySix panel with the preset Wide Open Sky](docs/panel.png)

## Install

Download the ZIP for your system from the [releases page](https://github.com/code-alt/LovelySix/releases) and
extract it.

### Windows

| File | Copy to | Used by |
| --- | --- | --- |
| `LovelySix.vst3` (a folder) | `C:\Program Files\Common Files\VST3` | Ableton Live, and any VST3 host |
| `LovelySix.clap` | `C:\Program Files\Common Files\CLAP` | Bitwig Studio, REAPER and other CLAP hosts |
| `LovelySix.exe` | anywhere | runs by itself |

Windows asks for administrator rights for the two system folders. From PowerShell started as
administrator, in the extracted folder:

```powershell
$vst3 = "$env:CommonProgramFiles\VST3"
$clap = "$env:CommonProgramFiles\CLAP"
New-Item -ItemType Directory -Force $vst3, $clap | Out-Null
Remove-Item "$vst3\LovelySix.vst3" -Recurse -Force -ErrorAction SilentlyContinue
Copy-Item LovelySix.vst3 $vst3 -Recurse
Copy-Item LovelySix.clap $clap
```

The files are not signed, so Windows may warn when you first start the app: choose More info, then Run
anyway.

### macOS

For macOS 11 or later, on Apple silicon and Intel. This version is built and tested automatically, but nobody
has played it yet, so reports are welcome.

| File | Copy to |
| --- | --- |
| `LovelySix.app` | `/Applications` |
| `LovelySix.vst3` | `~/Library/Audio/Plug-Ins/VST3` |
| `LovelySix.clap` | `~/Library/Audio/Plug-Ins/CLAP` |

The files are not signed by a registered Apple developer, so macOS blocks them until you allow them. After
copying, run this in Terminal for each one you use:

```sh
xattr -dr com.apple.quarantine ~/Library/Audio/Plug-Ins/VST3/LovelySix.vst3
```

There are no IMPORT buttons on the Mac: drop waveforms and patches on the panel instead.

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

**MPE in Live:** click the … button in the title bar of the LovelySix device and choose Enable MPE Mode. VST3
plugins cannot ask Live for this themselves. The MPE button on the panel then lights up on its own. To have
it on every time, choose Save as Default Configuration in the same menu.

### Standalone

Start `LovelySix.exe`. It plays through the default output at that output's own sample rate and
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
--backend <NAME>          default: the system's own; jack, or dummy for no sound
```

The output has to be stereo. If the system has it set to surround, the app says so and stops.

## Build

You need:

1. [Rust](https://rustup.rs), a recent stable version.
2. On Windows, Visual Studio or its Build Tools with Desktop development with C++. On a Mac, Xcode's
   command line tools.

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
- Drag the corner at the bottom right to resize the panel. It remembers its size.
- `<` and `>` step through the presets, and a click on the preset name opens the list. SAVE asks for a name
  and keeps your own in `Documents\LovelySix\Presets`, as readable JSON files you can share. Set the
  environment variable `LOVELYSIX_PRESETS` to use another folder.
- A new preset silences the old one at once, echoes included. It also empties the sequencer, unless it
  brings a pattern of its own.
- Drag a sequencer step up or down for its note, right-click to empty it. RECORD fills steps from the
  keyboard, and LAST ends the pattern at the selected step.
- Every preset answers to pressure and slide, from an MPE controller or from aftertouch and CC 74.
- In the modulation matrix every cell is an amount: drag up for positive, down for negative. Its columns are
  on three pages: SOUND, ENVELOPES and DEPTHS. A dot marks pages that are in use.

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
keyboard, for FM that stays in tune. DELAY holds its modulation back after a key press and then fades it in.

**LFO 2** set to ON always runs at full depth. As on the hardware, aftertouch then acts as the bender: pressure
bends the notes up by the BEND amount and drives everything the BEND R row of the matrix is set to.

**LEGATO and UNISON** glide only between overlapping keys, and those do not restart the envelopes. SOLO glides
and restarts with every key.

| MIDI | Effect |
| --- | --- |
| Pitch bend, CC 1 | bender and modulation wheel |
| CC 4, CC 11 | expression pedal, the PEDAL row of the matrix |
| CC 64 | sustain pedal |
| CC 69 | holds the delay (freeze) |
| Channel or polyphonic aftertouch | TOUCH row of the matrix |
| CC 74, MPE slide, CLAP brightness | SLIDE row of the matrix |
| CLAP and MPE per-note pitch, pan, volume | the note alone |

**MPE** follows the host or controller: it switches on with the MPE configuration message, or once notes arrive
on three different channels from 2 to 16. The button on the panel does the same by hand, and a click on the
lit button turns MPE off. A bend reaches 48 semitones unless the controller sets another range. Notes from the
arpeggiator and the sequencer do not follow single fingers.

## Factory presets

96 presets in six banks of 16, best first: A to C are the first set, D to F the second. The list on the
panel shows what kind of sound each one is, with a line about it when you point at it. Presets of the kind
Sequence play by themselves: hold one key or a chord, as the description says.

| | Bank A | Bank B | Bank C | Bank D | Bank E | Bank F |
| --- | --- | --- | --- | --- | --- | --- |
| 1 | Wide Open Sky | Opposite Weather | Copper Strings | Aurora Drift | Glass Stairs | Orbit Line |
| 2 | Glass Tide | Super Lead | Deep Floor | Long Drive Home | Velour | Wintering |
| 3 | Northern Lamp | Polar Arp | Torn Sync | Amber Room | Silver Thread | Cassette Keys |
| 4 | Velvet Tines | Felt Hammer | Iron Lotus | Slow Bloom | Kite Strings | Soft Fanfare |
| 5 | Clockwork Garden | Slow Lantern | Far Machinery | Night Singer | Low Cloud | Slow Tar |
| 6 | Two Rooms | Frozen Violins | Hollow Blade | Winter Strings | Moon Train | Thumb Piano |
| 7 | Legato Ribbon | Wide Load | Loose Gears | Firefly Field | Frost Bells | Satellite Garden |
| 8 | Late Quartet | Undertow | Growl Cellar | Weightless | Elastic Floor | Glass Flute |
| 9 | Rain on Glass | Music Box Moon | Breathing Machine | Water Clock | Ember Field | Paper Planes |
| 10 | Choir of Sixes | Paper Kite | Pulse Runner | Distant Horns | Ivory Weather | Granite |
| 11 | Night Bus | Slow Signal | Ring Foundry | Basement Sun | Cloud Organ | Attic Wind |
| 12 | Harbor Brass | Copper Parade | Radio Snow | Midnight Chapel | Comet Tail | Lonely Satellite |
| 13 | Round Bass | Nylon Ghost | Silk Horizon | Deep Current | Whale Road | Paper Bells |
| 14 | Cathedral Fog | Paper Lungs | Velvet Orbit | Snow Globe | Tide Table | Sub Station |
| 15 | Linear Bells | Rubber Circuit | Moth Light | Golden Section | Harp of Wires | Quiet Engine |
| 16 | Drawbar Chapel | Reed Cabinet | Low Tide Bells | Halo | Temple Bowl | Dust Motes |

## Your own waveforms

Click the preset name, then WAVES, then IMPORT FILES or IMPORT FOLDER. Or drop files and folders anywhere on
the panel. LovelySix reads:

- `.wav` files that hold a single cycle, up to 16,384 samples long;
- `.ws6` files, the waveform format of the Super 6.

They are copied to `%APPDATA%\LovelySix\waveforms` (on a Mac, `~/Library/Application Support/LovelySix/waveforms`),
one folder per pack, and stay there for every project
(`LOVELYSIX_WAVES` names another folder). Click one in the list to play it: DDS 1 switches to USER. With DDS 1
on USER, the WAVE position of LFO 1 uses the same waveform. A click on the wave picture in the DDS 1 section
opens the list as well.

A DAW project keeps a copy of the waveform it uses, so it also opens on a PC without the library. A preset
only keeps the waveform's name and fingerprint. If the waveform is missing, the preset is greyed out and says
which one it needs.

## Super 6 patches

LovelySix can convert patches you have from the hardware (`.s6`). None are included.

1. Import the waveforms first, as above.
2. Import the patches: a single file or a whole folder, as many as you like. They appear under IMPORTED,
   grouped by the folder they came in. There are no banks to fill: turn the mouse wheel over the list to see
   more.

A patch that plays a waveform you have not imported is left out, and the message says which waveform is
missing. Import both at once and the order takes care of itself. The converted presets are ordinary files in
`Documents\LovelySix\Presets\Imported`, one folder per collection; importing a patch again replaces its preset.
Patches from older and newer firmware both work.

Expect a relative, not a twin. UDO has not published the format, so it was worked out from the files and from
panel readings other owners have posted, and it was not checked against the hardware by ear:

- Switches, wave choice and most faders carry over directly.
- The octave, the middle of the DDS 2 tuning, and the strength of cross modulation, LFO 1 and DDS 2 modulation
  were inferred from what makes a large set of patches play in tune and in a sensible register.
- Envelope and glide times, the high-pass and the filter's key tracking are estimates.
- The patch volume was not found in the files, so each patch is set to about the loudness of the factory
  presets.
- The modulation matrix carries over, the pedal and both halves of the bender included. The targets for
  portamento, tuning and LFO 2 have not been found in the files. If a patch might use one of them, the preset's
  description says so.
- Sequences are separate files on the hardware and are not read.

## What differs from the hardware

LovelySix follows the published manual, not measurements of a unit. Nobody has compared the two side by
side, so expect the same way of working and a similar character, not an identical sound.

- The 16 waves are original. So are the filter model and its calibration, based on what is publicly known
  about SSI2144-style filters.
- Some controls that share a knob on the hardware have their own: pulse width and its modulation, detune
  and its modulation.
- Added: linear FM, LFO 1 ranges and extra shapes, gate length, drift amount, envelope delay and hold, a
  13 x 34 matrix that is always visible, saving presets as JSON.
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
cargo test --release -p lovelysix-plugin --test resizing -- --ignored # drags a real window's corner
cargo test --release -p lovelysix-plugin --test dropping -- --ignored # drops a file on a real window
```

`tests/collection.rs` imports a folder of real waveforms and patches, named by `LOVELYSIX_COLLECTION`, and lists
what came of it.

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

One case remains outside LovelySix's own code: nih-plug's event queue holds 512 events per block (CLAP) or
1024 (VST3) and grows if a single block brings more. The stress tests of both validators get there. With
that queue enlarged, both run their whole suites without a single allocation in `process()`.

## Licence

GPL-3.0-or-later, see `LICENSE`. nih-plug's VST3 support uses GPLv3 bindings, so a VST3 build has to be
under that licence. If you give the plugin to others, give them the source too.
