# Volume

[Русская версия](VOLUME.ru.md)

Code: `dotvoice/src/volume.rs`, applied in `dotvoice/src/edge.rs`; leveling of sources:
`dotvoice/src/loudness.rs`.

## How volume works on the Echo (EchoMuse 2.20.0)

- Level 0..127 is EchoMuse's software volume (`speaker/swvolume.go`): 0.5 dB a step, 127 is
  full, 0 is silence, 1 is −63 dB. The DAC stays at unity gain.
- The Dot 2 uses the "stock sound" profile: volume is applied before the output chain and
  raised by +10 dB (`CeilingDb`), then come speaker EQ (+26 dB at 175 Hz, +12 dB high shelf),
  a multiband compressor and a limiter. So the speaker plays louder than the level suggests.
- The buttons on the case only move between 57 (−35 dB) and 127, 2 levels (1 dB) a press.
  From any level below 57 a press jumps to 57. An explicit `volume_set` command ignores this
  floor and can set any level 0..127.
- `startupVolume` from the firmware config is applied once after the Echo boots.

## The scale

One 0..10 scale (0..1 inside) for the page, voice commands, buttons, night mode, morning,
alarms and scenes. dotvoice is the only source of truth; the volume is kept in
`state_dir/volume-v2.json`.

| Scale | 0 | 0.1 | 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8 | 9 | 10 |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| dB below full | silence | −58 | −48 | −40 | −34 | −28.5 | −23 | −17 | −13 | −8.5 | −4 | 0 |
| Echo level | 0 | 11 | 31 | 47 | 58 | 70 | 82 | 93 | 102 | 110 | 118 | 127 |

- The curve follows decibels, like Android's media volume: about 4 dB a step at the top and
  8–10 dB at the bottom. "Half as loud" is about one step low down and two steps up high.
- "1" is 13 dB quieter than the Echo's button floor; the page slider goes down to −58 dB in
  steps of 0.1.
- After the Echo reboots, dotvoice sends its own level as `startupVolume`, not the value from
  the config.
- Buttons on the case: every change is logged. Below the floor, "quieter, quieter" is
  recognized by the second press (57 → 55 right after the jump to 57): the volume is set 2 dB
  below the previous one for each press. A single "quieter" press at a low volume still jumps
  to 57: that is the firmware.
- The echo of dotvoice's own commands (`volume_state` after its `volume_set`) doesn't count as
  a button press, so an alarm's volume isn't saved as the normal volume.
- Night mode (2) is −40 dB; an alarm (7) is −13 dB.

## Leveling sources

- Music (radio, podcasts, Spotify): a slow automatic gain towards −16 dB RMS after a 100 Hz
  filter (about −16…−18 LUFS). 6 s window, up 1 dB/s, down 4 dB/s, limits +9/−12 dB. Quiet
  blocks (below −45 dB) are ignored, so pauses don't pump the gain. Peaks above −1 dB are
  limited softly; on overload the gain drops 1 dB at once.
- The correction is remembered per station (`state_dir/loudness.json`, key `kind:name`), so
  the next start sounds right away at the right level.
- Spotify: librespot with `--enable-volume-normalisation`, the rest is done by the same gain.
- AirPlay is not leveled: the phone's slider sets the volume. Sleep sounds keep their own
  quiet `sound_gain`.
- The assistant's voice: the same gain, but fast (1.5 s window), target −19 dB RMS,
  remembered per engine (`voice:<engine>`).
- Voice over music: `responseLevel = "medium"` in `[edge.device_config]` makes the Echo raise
  the voice by 6 dB, never above full volume, so the voice ends up about 3 dB louder than the
  music. During a conversation the music is ducked by 18 dB (`duckDb`).

## Not done

- No acoustic measurement: the levels follow the firmware's volume law, not a microphone. The
  Dot 2's compressor and EQ change the real loudness, most of all near the top.
- The targets −16/−19 dB RMS are typical mastering levels, not tuned by ear. Adjust them if
  music sounds quieter or the voice gets lost.
- The server mode hook (`controller-hook/dotvoice_hook.py`) still uses EchoMuse's volume law.
