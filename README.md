# dotvoice: ChatGPT Voice on an Echo Dot 2

[Русская версия](README.ru.md)

dotvoice turns a second-generation Amazon Echo Dot into a ChatGPT Voice speaker.
Say "Hey Jarvis" and talk to ChatGPT with your own ChatGPT account. No Alexa, no
Amazon cloud, no server at home: everything runs on the speaker itself. The Echo
must first be unlocked and run emOS with the EchoMuse firmware
([EchoMuse](https://github.com/wilbowes/EchoMuse)); dotvoice is the assistant on top.

> **ChatGPT mode is conversation only.** ChatGPT Voice and ChatGPT Dot have no
> tools here: you can't set timers, change the volume or start the radio by voice.
> The volume buttons, the action button and the web page do those. If you want voice
> commands, pick an engine that runs on API keys (`gemini_live`, `openai_realtime`,
> `pipeline`); see [docs/ENGINES.md](docs/ENGINES.md).

## Before you start

- **Unofficial.** The `chatgpt` and `chatgpt_dot` engines use the same voice
  endpoints as the chatgpt.com web app, signed in with your account. OpenAI can change
  them any day, and this project may stop working until it is updated. Check that
  this use is fine for your account under OpenAI's terms.
- **Unlocking can brick the Echo.** Follow the EchoMuse guide closely and keep the
  backup image it gives you.
- Not affiliated with OpenAI, Amazon or EchoMuse.
- The speaker's web page and most of the technical docs are in Russian for now.
  The install path (this README, [docs/INSTALL.md](docs/INSTALL.md), the tools'
  messages) is in English.

## What you need

- Echo Dot **2nd generation** (model RS03QR, 2016). Other generations are not supported.
- A micro-USB cable that carries data, not only power.
- A Mac or Linux computer with Docker, Python 3, Chrome or Edge, and the
  [Codex CLI](https://github.com/openai/codex) (`npm i -g @openai/codex`) for the
  ChatGPT sign-in.
- A ChatGPT account with voice.
- Wi-Fi with WPA2 (WPA3-only networks don't work).

## Install

The full walkthrough is [docs/INSTALL.md](docs/INSTALL.md). In short:

```sh
uvx firebreak@latest unlock              # 1. unlock the Echo (EchoMuse guide)
tools/provision.sh up                    # 2. EchoMuse controller: install emOS, Wi-Fi, wake word models
tools/fetch-release.sh                   # 3. download the Echo programs
python3 tools/bootstrap-ssh.py           # 4. SSH to the Echo over the USB cable
tools/provision.sh init                  # 5. your config and keys in deploy/local/
tools/chatgpt-login.sh                   # 6. ChatGPT session for the speaker
tools/provision.sh install               # 7. upload, switch the Echo to dotvoice, verify
tools/provision.sh down                  # 8. the controller is no longer needed
```

## Using it

- **"Hey Jarvis"**, then talk. The conversation stays open while you talk and closes
  after 25 s of silence.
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
      ├─ engines: chatgpt, chatgpt_dot, gemini_live, openai_realtime, pipeline, mock
      ├─ radio, sleep sounds, AirPlay (shairport-sync)
      └─ web page and HTTP API on :7701
```

dotvoice plays the EchoMuse controller for the firmware on the speaker itself. A
watchdog (`tools/edge-autostart.sh`) starts it at boot and restarts it within seconds
if it crashes or hangs. Details: [docs/ON-DEVICE.md](docs/ON-DEVICE.md).

| `engine` | What | Pays with | Voice commands |
|---|---|---|---|
| `chatgpt` | ChatGPT Voice | your ChatGPT account | no |
| `chatgpt_dot` | a ChatGPT Dot | your ChatGPT account | no |
| `gemini_live` | Gemini Live API | Google AI Studio key (free tier exists) | yes |
| `openai_realtime` | OpenAI Realtime API | OpenAI API key | yes |
| `pipeline` | speech-to-text → LLM → text-to-speech, any providers or local servers | keys | yes |
| `mock` | repeats what you say | nothing | no |

Ready-made configs: [deploy/profiles/](deploy/profiles/). Every setting:
[deploy/dotvoice.example.toml](deploy/dotvoice.example.toml).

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
| [docs/ENGINES.md](docs/ENGINES.md) | engines and providers (Russian) |
| [docs/ON-DEVICE.md](docs/ON-DEVICE.md) | how it runs on the Echo: watchdog, firewall, rollback (Russian) |
| [docs/CONTROL.md](docs/CONTROL.md) | HTTP API, Home Assistant, iPhone Shortcuts (Russian) |
| [docs/MEDIA.md](docs/MEDIA.md) | radio, sleep sounds, AirPlay (Russian) |
| [docs/PROTOCOLS.md](docs/PROTOCOLS.md) | EchoMuse and ChatGPT protocols (Russian) |
| [tools/wake/](tools/wake/) | training a wake word model on your own voice |

## License

MIT, see [LICENSE](LICENSE). The release binaries include third-party code, listed in
[THIRD-PARTY.md](THIRD-PARTY.md).
