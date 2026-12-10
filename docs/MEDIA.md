# Speaker features: radio, podcasts, sleep, night, scenes, ring, phone, AirPlay

[Русская версия](MEDIA.ru.md)

They work on the speaker itself (`dotvoice edge`) and through a home server
(`dotvoice serve` with the EchoMuse hook). Settings:
[deploy/dotvoice.example.toml](../deploy/dotvoice.example.toml). Voice commands need
an engine with tools (`gemini_live`, `openai_realtime`, `pipeline`); the page and the
[HTTP API](CONTROL.md) work with any engine.

## What it does

| Feature | By voice (examples) | Settings | On the speaker (`edge`) | Through a server (`serve`) |
|---|---|---|---|---|
| Radio | "play Radio Paradise", "play some techno", "… for 30 minutes" | built-in list, Radio tab, `[[media.radio]]` (.m3u/.pls are unpacked), radio-browser.info catalog | decoded on the speaker: mp3, AAC, m4a, ogg/vorbis | URL to the EchoMuse player |
| Podcasts | "play the podcast …" (latest episode) | `[[media.podcasts]]` url = RSS | the same | the same |
| Sleep sounds | "rain sounds for an hour", "white noise", "stop" | `sleep_minutes`, `sound_gain`, `fade_s` | made on the speaker: white, pink, brown, rain, ocean, fan | WAV from `/media/sound/{kind}`; needs `[media] public_url` |
| Night mode | — | `[night]` start, end, volume, day_volume, ignore_wake, quiet_notify, follow_up_s, alarm_volume | yes | yes |
| Follow-up | a question right after the answer, without the wake word | `[assistant] follow_up_s`, `follow_up = { engine = N }` | yes | yes |
| Scenes | a phrase from `phrases` | `[[scenes]]`: volume → say → weather → calendar → ha → radio/podcast/sound | yes | yes |
| Ring | — | `[led]` missed, timer_running, night, errors | yes | if the speaker supports it and isn't listening |
| Find the phone | "where is my phone" | `[notify]` ntfy or Pushover | yes | yes |
| 3.5 mm jack | — | — | emOS switches it | emOS switches it |
| AirPlay | from the phone | `[airplay]` | AirPlay 1 (shairport-sync) | AirPlay 2 in Docker (`deploy/airplay/`) |

While the assistant answers, music ducks; an alarm ducks music and rings at
`alarm_volume`. "Stop" by voice, Stop on the page and
`POST /api/media {"action":"stop"}` silence any sound.

Limits on the speaker: no HLS (`.m3u8` with segments) and no m4a with the `moov` index
at the end of the file. "Where is my phone" on a silent iPhone is loud only with
Pushover and Critical Alerts on in its app; ntfy on iOS has no critical alerts.

## Radio

How a phrase finds a station:

1. Stations from `[[media.radio]]` in `dotvoice.toml`.
2. The list on the Radio tab (`state_dir/radio.json`). Until you change it, the
   built-in list below (`builtin_radio = true`).
3. The radio-browser.info catalog (`radio_catalog = true`): by name, then by genre
   ("techno" → tag techno). The most popular match, MP3/AAC/OGG only, no HLS.
4. Music Assistant, if it is on.

The words "radio", "station" and "some" don't count. The longest match wins.

The Radio tab: the station list (play, name, link, voice aliases, delete), catalog
search (listen, add), add by link, back to the default list. `.m3u8` (HLS) links are
refused.

### Built-in list

Direct streams (not HLS), checked on 2 December 2026:

- Radio Record channels (AAC 96 kbit/s, `https://radiorecord.hostingradio.ru/<channel>96.aacp`):
  Record, Deep, Progressive, Trancemission, Techno, Trance Hits, A State of Trance,
  Hardstyle, Chill-Out, Minimal, Ambient, Pirate Station (drum and bass), Neurofunk,
  Future House, Synthwave, Lo-Fi, VIP House, Russian Mix, Phonk, Superdiscoteca 90s.
  The other 100+ Record channels: catalog search or a link `…/<channel>96.aacp`.
- Russkoye Radio, DFM, Mayak, Vesti FM.
- SomaFM Groove Salad, Radio Paradise.

The list leans Russian because the project started there; any station from the
catalog or by link works the same. Add yours on the Radio tab.

## How sound flows

- On the speaker: media → 48 kHz mono PCM → the firmware's music plane, if the
  firmware reports `audio_mix`; otherwise the voice plane, and a conversation stops the
  music.
- Through a server: dotvoice sends the URL to the EchoMuse player; sleep sounds and
  AirPlay go to it as WAV over `public_url` (local network only).

## AirPlay

1. iPhone → shairport-sync (AirPlay) → fifo `[airplay] pipe` (s16le 44.1 kHz stereo).
2. dotvoice keeps the fifo open: data starts the "AirPlay" stream, silence longer than
   `idle_s` ends it. Mixed to mono, resampled to 48 kHz.
3. "Stop" mutes AirPlay until the next pause on the phone, so it doesn't come back by
   itself.
4. On the speaker `command = "/data/local/bin/shairport-sync"`: dotvoice starts and
   restarts it, and it stops with dotvoice. Ports: TCP 5000, UDP 6001–6011
   (`DV_FW_TCP`, `DV_FW_UDP` in `dotvoice.env`), mDNS 5353.
5. Through a server: `docker compose -f docker-compose.yml -f airplay/docker-compose.airplay.yml up -d`.
6. The build for the Echo: `tools/build-airplay-arm.sh` (zig, static; no ALSA, Avahi or
   D-Bus; built-in mDNS). About 0.8 MB.

## Spotify (on the speaker)

1. A Spotify Connect receiver (the official Spotify Soloist with a FIFO shim, or
   `librespot`) writes s16le 44.1 kHz stereo PCM to its own fifo `[spotify] pipe`.
2. dotvoice reads it the same way as AirPlay. The wake word ducks Spotify like AirPlay
   and radio.
3. AirPlay and Spotify at once: the one that started later plays; the other waits for
   a pause.
4. Voice control ("play Queen", "pause", "next", "what's playing") goes through the
   Spotify Web API: [MUSIC.md](MUSIC.md).

## Apple Music

- Over AirPlay: pick the "Echo" speaker in Apple Music on an iPhone or Mac.
- By voice ("play Queen"): only through Music Assistant with its Apple Music provider,
  see [MUSIC.md](MUSIC.md).

## Sources

- shairport-sync: https://github.com/mikebrady/shairport-sync
- Pushover priorities and Critical Alerts: https://pushover.net/api#priority
- ntfy and iOS critical alerts: https://github.com/binwiederhier/ntfy/issues/332
- Open-Meteo (weather in scenes, no key): https://open-meteo.com/
- Radio Record channels: https://www.radiorecord.ru/api/stations/
- radio-browser.info API: https://api.radio-browser.info/
