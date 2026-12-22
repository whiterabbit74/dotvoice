# dotvoice: a voice assistant on an Echo Dot 2

[Русская версия](README.ru.md)

dotvoice turns a second-generation Amazon Echo Dot into a voice assistant that you
choose: ChatGPT Voice with your ChatGPT account, your own Grok Bot, Gemini Live, OpenAI Realtime, or
your own chain of speech-to-text, any LLM and text-to-speech. Say "Hey Jarvis" and
talk. No Alexa, no Amazon cloud, no server at home: everything runs on the speaker
itself. The Echo must first be unlocked and run emOS with the EchoMuse firmware
([EchoMuse](https://github.com/wilbowes/EchoMuse)); dotvoice is the assistant on top.

## Choose how it talks

| `engine` | What | Needs | Voice commands |
|---|---|---|---|
| `chatgpt` | ChatGPT Voice | your ChatGPT account | no, conversation only |
| `chatgpt_dot` | one of your ChatGPT Dots | your ChatGPT account | no, conversation only |
| `grok_bot` | your own Grok Bot, with its memory and tasks | your Grok account | no, only the Bot's own skills |
| `gemini_live` | Gemini Live API | Google AI Studio key (free tier exists) | yes |
| `openai_realtime` | OpenAI Realtime API | OpenAI API key | yes |
| `pipeline` | speech-to-text → LLM → text-to-speech: OpenAI, Claude, ElevenLabs, OpenRouter or local servers | their keys, or none for local servers | yes |

- **Voice commands**: timers, alarms, volume, radio, podcasts, sleep sounds, weather,
  web search, memory, finding your phone, Home Assistant. With ChatGPT the volume
  buttons, the action button and the web page do those.
- Nothing to choose at install time: after it, the speaker's page switches engines,
  takes the keys and sets a fallback (if ChatGPT is down, Gemini answers).
- The action button can start a different engine: say "Hey Jarvis" to talk to
  ChatGPT, press the button for Gemini with voice commands (`[routes] button`).
- Ready-made configs for other providers: [deploy/profiles/](deploy/profiles/). Every
  setting: [deploy/dotvoice.example.toml](deploy/dotvoice.example.toml). Details:
  [docs/ENGINES.md](docs/ENGINES.md).

## Before you start

- **ChatGPT engines are unofficial.** `chatgpt` and `chatgpt_dot` use the same voice
  endpoints as the chatgpt.com web app, signed in with your account. OpenAI can change
  them any day, and they may stop working until this project is updated. Check that
  this use is fine for your account under OpenAI's terms. The API engines use the
  official APIs.
- **The Grok Bot engine is unofficial too.** `grok_bot` uses the same service as the
  Grok Bot apps, signed in with your account. It can stop working any day. Check that
  this use is fine under xAI's and Cursor's terms: Cursor's forbid reverse engineering,
  and an account could be restricted. The sign-in on the speaker opens the whole
  account, and anyone in the room can ask the Bot to use the accounts connected to it.
- **Unlocking can brick the Echo.** Follow the EchoMuse guide closely and keep the
  backup image it gives you.
- Not affiliated with OpenAI, xAI, Cursor, Google, Amazon or EchoMuse.

## What you need

- Echo Dot **2nd generation** (model RS03QR, 2016). Other generations are not supported.
- A micro-USB cable that carries data, not only power.
- A Mac or Linux computer with Docker, Python 3 and Chrome or Edge. For ChatGPT, also
  the [Codex CLI](https://github.com/openai/codex) (`npm i -g @openai/codex`) for the
  sign-in. For Grok Bot, [Rust](https://rustup.rs) (the sign-in runs dotvoice on your
  computer).
- A ChatGPT account with voice, a Grok account with a Bot, or an API key for the engine you pick.
- Wi-Fi with WPA2 (WPA3-only networks don't work).

## Install

The full walkthrough is [docs/INSTALL.md](docs/INSTALL.md). In short:

```sh
uvx firebreak@latest unlock              # 1. unlock the Echo (EchoMuse guide)
tools/provision.sh up                    # 2. EchoMuse controller: install emOS, Wi-Fi, wake word models
tools/fetch-release.sh                   # 3. download the Echo programs
python3 tools/bootstrap-ssh.py           # 4. SSH to the Echo over the USB cable
tools/provision.sh init                  # 5. your config in deploy/local/
tools/provision.sh install               # 6. upload, switch the Echo to dotvoice, verify
tools/provision.sh down                  # 7. the controller is no longer needed
tools/provision.sh page                  # 8. the speaker's page: pick the engine, paste its key
```

ChatGPT needs no key: `tools/chatgpt-login.sh push` signs the speaker in to your
account. Neither does Grok Bot: `tools/grok-login.sh push`, then `[grok_bot] agent_id`.

## Using it

- **"Hey Jarvis"**, then talk. The conversation stays open while you talk and closes
  after 25 s of silence. The speaker listens for one wake word: Hey Jarvis, Alexa,
  Hey Mycroft or Hey Rhasspy (`[edge] wake_model`), or one trained on your own voice
  with [tools/wake/](tools/wake/).
- **Action button** (the dot): starts a conversation; during one, hangs up; stops
  music and alarms.
- **Volume buttons**: volume.
- **Web page** `http://<echo-ip>:7701`: volume, radio, sleep sounds, timers, engine
  and voice choice, keys, logs. `tools/provision.sh page` prints the link with the
  token; open it once and the browser remembers it.
- **AirPlay**: the speaker shows up as "Echo" on iPhone and Mac.
- Reserve the speaker's IP address in your router (DHCP reservation), so the page and
  the tools always find it.

## How it works

```
Echo Dot 2 (emOS)
├─ EchoMuse firmware: microphones, echo cancellation, wake word (openWakeWord), speaker, light ring
│     │ WebSocket on 127.0.0.1:8767: control (JSON) and audio
│     ▼
└─ dotvoice edge: one static ARMv7 binary
      ├─ conversation: microphone → engine → speaker
      ├─ engines: chatgpt, chatgpt_dot, grok_bot, gemini_live, openai_realtime, pipeline, mock
      ├─ radio, sleep sounds, AirPlay (shairport-sync)
      └─ web page and HTTP API on :7701
```

dotvoice plays the EchoMuse controller for the firmware on the speaker itself. A
watchdog (`tools/edge-autostart.sh`) starts it at boot and restarts it within seconds
if it crashes or hangs. Details: [docs/ON-DEVICE.md](docs/ON-DEVICE.md).

## Updating

```sh
tools/fetch-release.sh                   # newer programs into bin/
tools/deploy-echo.sh                     # upload dotvoice, restart when nothing plays
tools/push-echo-config.sh                # upload deploy/local/dotvoice.toml (checked on the Echo first)
```

## Building and testing

```sh
cd dotvoice && cargo test                # tests on your computer
tools/build-release.sh all               # Echo programs in Docker (tools/builder) → bin/
for t in tools/tests/test_*.sh; do sh "$t"; done
```

Releases are built by GitHub Actions from a `v*` tag (`.github/workflows/release.yml`).

## Documents

| Path | What |
|---|---|
| [docs/INSTALL.md](docs/INSTALL.md) | installation, step by step |
| [docs/ENGINES.md](docs/ENGINES.md) | engines and providers |
| [docs/ON-DEVICE.md](docs/ON-DEVICE.md) | how it runs on the Echo: watchdog, firewall, SSH, rollback |
| [docs/CONTROL.md](docs/CONTROL.md) | HTTP API, Home Assistant, iPhone Shortcuts |
| [docs/MEDIA.md](docs/MEDIA.md) | radio, sleep sounds, AirPlay |
| [docs/MUSIC.md](docs/MUSIC.md) | music by voice: Spotify, Apple Music through Music Assistant |
| [docs/VOLUME.md](docs/VOLUME.md) | volume scale, leveling of sources |
| [docs/HARDWARE.md](docs/HARDWARE.md) | Echo Dot 2 hardware, why armv7 |
| [tools/wake/](tools/wake/) | training a wake word model on your own voice |
| [docs/](docs/README.md) | all documents; protocols, roadmap and audits for developers (Russian) |

## License

MIT, see [LICENSE](LICENSE). The release binaries include third-party code, listed in
[THIRD-PARTY.md](THIRD-PARTY.md).
