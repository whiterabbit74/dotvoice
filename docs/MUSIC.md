# Music by voice: Spotify and Apple Music

[Русская версия](MUSIC.ru.md)

What plays on the speaker with nothing else: radio, podcasts, sleep sounds and AirPlay from
an iPhone or a Mac (any app, Spotify and Apple Music included). See [MEDIA.md](MEDIA.md).
This page is about asking for music by voice: Spotify through its Web API, and Apple Music
through Home Assistant and Music Assistant.

The Apple Music path has been checked against the code and docs of EchoMuse and Music
Assistant, not on a real setup. The Apple Music provider in Music Assistant is unofficial: it
needs a paid subscription and a sign-in on Music Assistant's own page, and its token lasts
about 180 days. Sendspin in EchoMuse is marked Early Access.

## What EchoMuse has

| What | Is it there? | How to turn it on |
|---|---|---|
| Apple Music directly | no | — |
| Music Assistant player (Sendspin) | yes, Early Access | EchoMuse `sendspinEnabled` (its `docs/configuration.md`, section 07). The Echo shows up as a player in Music Assistant |
| `media_player` in Home Assistant with `play_media` | yes, sound through the controller's ffmpeg | works when the Echo is connected to HA through EchoMuse's ESPHome integration |
| Bluetooth speaker (phone → Echo over BT) | no | EchoMuse's Bluetooth proxy is BLE only |

## What dotvoice adds

1. **Voice commands** (`[music]` in `dotvoice.toml`): "play Queen", "play the album …",
   "pause", "next", "stop the music".
   - A local command in `pipeline` without the LLM, and the tools `play_music` /
     `music_control` for `pipeline`, `openai_realtime` and `gemini_live`.
   - dotvoice calls `music_assistant.play_media` (`entity_id`, `media_id`, `media_type`) or
     `media_player.media_pause|media_play|media_stop|media_next_track` in Home Assistant.
   - The speaker's player: `players = { "<device_id>" = "media_player.…" }` or
     `default_player`.
   - Test: `dotvoice/tests/stage4.rs`, `music_through_home_assistant`.
2. **A script for the HA dashboard**: `deploy/homeassistant/dotvoice.yaml`,
   `script.dotvoice_play_music`.

## Apple Music by voice, step by step

1. Install Music Assistant in Home Assistant (the integration and the server).
2. Turn on Sendspin in EchoMuse (`sendspinEnabled`). The Echo should appear as a player in
   Music Assistant and as a `media_player.…` entity in HA.
3. Add the Apple Music provider in Music Assistant and sign in on its page
   (`http://<MA>:8095`).
4. In HA: Developer tools → Actions → `music_assistant.play_media` with the speaker's
   `entity_id` and `media_id: Queen`. Music should play on the Echo.
5. In `dotvoice.toml`: `[home_assistant] enabled = true`, `[music] enabled = true`,
   `default_player = "<entity_id from step 4>"`.
6. `dotvoice check-config` shows that music is on. Say "play Queen" to the speaker.

## Spotify by voice

With a Spotify Connect receiver on the speaker (see [MEDIA.md](MEDIA.md)), voice commands
("play Queen", "pause", "resume", "next", "back", "what's playing") go through the Spotify
Web API (`dotvoice/src/spotify.rs`); the same works through `POST /api/media`.

1. Create an app in the Spotify developer dashboard with the redirect URI
   `http://127.0.0.1:8888/callback` (Spotify doesn't accept the name `localhost`).
2. `python3 tools/spotify-login.py`: signs in in the browser and writes `SPOTIFY_CLIENT_ID`,
   `SPOTIFY_CLIENT_SECRET` and `SPOTIFY_REFRESH_TOKEN` into `dotvoice.env` (mode 600; the
   values are never printed). `--check` tests the refresh token.
3. `[spotify] enabled = true` in `dotvoice.toml`, `name` = the speaker's name in Spotify
   Connect.

The receiver is not in the release. `tools/build-librespot-arm.sh` builds `librespot`, but
Spotify refuses audio keys to newer accounts in every librespot version (librespot issue
#1649); the official Spotify Soloist works but has to be obtained separately. Without a
receiver, play Spotify on the phone and send it to the speaker over AirPlay.

## Sources

- EchoMuse: https://github.com/wilbowes/EchoMuse, `docs/configuration.md` sections 07
  (Sendspin) and Bluetooth.
- Music Assistant, Apple Music: https://www.music-assistant.io/music-providers/apple-music/
- Home Assistant, Music Assistant `play_media`:
  https://www.home-assistant.io/integrations/music_assistant/
