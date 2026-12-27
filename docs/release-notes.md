A binaural hybrid synthesizer with a hardware-style panel, as a VST3 plugin, a CLAP plugin and an app.

**New in 0.2.0: closer to the hardware**

- The modulation matrix has the sources and targets that were missing. New sources: expression pedal (CC 4 or 11), bender left, bender right. New targets: envelope times and sustain, glide, modulation depths, LFO 2, the delay.
- With LFO 2 set to ON, aftertouch acts as the bender.
- LEGATO and UNISON glide only between overlapping keys, and UNISON no longer restarts the envelopes there.
- SUPER at half has quieter outer oscillators instead of half the detune, and at full all seven are equally loud. GATE+R fades for about two seconds.
- Super 6 patches convert much more faithfully: detune and LFO 1 phase were swapped, and most modulation was missing. Import your patches again to get the better versions. This replaces the old ones, so save any you have edited under another name first.
- Your own presets that use SUPER at half, GATE+R, or LEGATO or UNISON with glide will sound a little different.

**What it is**

- Six stereo voices (or twelve), with a separate left and right half in each
- 96 presets in six banks
- Sequencer, arpeggiator, two LFOs, a modulation matrix, chorus and delay
- Import your own waveforms, and convert Super 6 patches you have (none are included)

**Windows:** download `LovelySix-0.2.0-windows.zip`, extract it, and start `LovelySix.exe` or copy the plugin where `INSTALL.txt` says. Windows may warn about an unknown publisher: choose More info, then Run anyway.

**macOS 11 or later (Apple silicon and Intel):** download `LovelySix-0.2.0-macos.zip` and follow `INSTALL.txt`. The files are not signed, so they need one Terminal command each before macOS lets them run. This version has only been tested automatically, so reports are welcome.

LovelySix is an independent project, not made or endorsed by UDO Audio.
