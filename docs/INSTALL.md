# Installing dotvoice on an Echo Dot 2

[Русская версия](INSTALL.ru.md)

From a boxed Echo Dot to talking with your assistant: ChatGPT Voice, Gemini Live,
OpenAI Realtime or your own speech-to-text, LLM and text-to-speech chain. Plan an
evening; the unlock step is the risky one. Commands run on your computer from the repository folder.

## 0. Check the speaker

- The model on the bottom must be **RS03QR** (Echo Dot 2nd generation, 2016). Anything
  else: stop here.
- **Don't set it up with Alexa and don't put it on Wi-Fi.** It may update itself to a
  build the unlock doesn't support.

## 1. Prepare the computer

- Docker. On a Mac: Docker Desktop 4.34 or newer with Settings → Resources → Network →
  **Enable host networking** (the EchoMuse controller needs it).
- Python 3, [uv](https://docs.astral.sh/uv/), adb and fastboot.
  Mac: `brew install uv android-platform-tools`.
- Chrome or Edge (the EchoMuse setup uses WebUSB).
- For the ChatGPT engines only: the [Codex CLI](https://github.com/openai/codex),
  `npm i -g @openai/codex` or `brew install codex`. It is used once, to sign the
  speaker in to ChatGPT.
- An SSH key: `ls ~/.ssh/id_ed25519.pub`, or make one with `ssh-keygen -t ed25519`.
- This repository: `git clone https://github.com/whiterabbit74/dotvoice.git && cd dotvoice`.

## 2. Unlock the Echo

Follow the EchoMuse unlocking guide (https://github.com/wilbowes/EchoMuse, `docs/`)
and the [firebreak](https://github.com/bboe/firebreak) README. The short version:

```sh
uvx firebreak@latest unlock
```

- Connect the Echo to the computer with the data cable; it is powered from it.
- If the run stops, run the same command again: it continues where it stopped.
- If it fails: `uvx firebreak@latest report` and ask in the EchoMuse Discord.
- On Linux, first: `echo -1 | sudo tee /sys/bus/usb/devices/*/power/autosuspend`.
- **Don't reboot the Echo in a loop** if it doesn't boot: each boot slot has a limited
  number of tries. See the EchoMuse docs (recovery via TWRP: hold **+** while plugging in).

## 3. Install emOS with the EchoMuse controller

```sh
tools/provision.sh up
```

It downloads the EchoMuse controller (pinned version) and starts it in Docker. Then in
Chrome open `http://<this computer's IP>:8768`:

1. Setup wizard, **emOS** flow.
2. At step 3 the wizard gives you the original boot image (escrow). **Save it in two
   places**: it is the way back.
3. Wi-Fi: name and password. WPA2 only, WPA3 doesn't work. If the Echo gets no
   address and your router uses one name for 2.4 and 5 GHz, turn 5 GHz off for a
   while.
4. When the ring pulses white, the Echo waits for approval: **Approve & Add to Fleet**.
5. Config → Wake word → **On this Echo**, word **Hey Jarvis**. The stock models (Hey
   Jarvis, Alexa, Hey Mycroft, Hey Rhasspy) download to the Echo; wait until the
   dashboard says so. Which one the speaker listens for, dotvoice sets in step 6.

Keep the controller running until step 7.

## 4. Get the programs

```sh
tools/fetch-release.sh
```

Downloads `dotvoice-armv7`, `dropbear-armv7` and `shairport-sync-armv7` from the
latest GitHub release into `bin/` and checks their SHA-256. To build them yourself
instead: `tools/build-release.sh all` (Docker, about 10 minutes the first time).

## 5. SSH to the Echo

emOS has no SSH server we can use. With the Echo still on the USB cable:

```sh
python3 tools/bootstrap-ssh.py
```

It types into the Echo's USB console, uploads the dropbear SSH server from
`bin/dropbear-armv7`, adds your SSH key, starts SSH and saves the Echo's IP to
`deploy/local/echo.env`. If the serial port is busy, close the EchoMuse tab in Chrome.
Several ports: pass `--port /dev/cu.usbmodem…`. Safe to run again.

**Reserve this IP in your router** (DHCP reservation for the Echo's MAC address), so
it doesn't change. If the IP changes anyway, edit `deploy/local/echo.env`.

## 6. Config

```sh
tools/provision.sh init
```

- `init` creates `deploy/local/dotvoice.toml` (ChatGPT Voice, Hey Jarvis) and
  `deploy/local/dotvoice.env` (mode 600) with a random token for the web page. git
  ignores `deploy/local/`.
- Open `deploy/local/dotvoice.toml` and set `language` (for example `en-US`, `de-DE`,
  `ru-RU`) and `[assistant] timezone`; for ChatGPT also `timezone` and
  `timezone_offset_min` in `[chatgpt]`.
- **Wake word**: `[edge] wake_model` is `hey_jarvis_v0.1`; `alexa_v0.1`,
  `hey_mycroft_v0.1` and `hey_rhasspy_v0.1` are on the speaker too. The speaker
  listens for one word at a time. A word trained on your own voice:
  [tools/wake/](../tools/wake/), then `NAME.onnx` in `deploy/local/wake/` and
  `wake_model = "NAME"`.
- The engine and its key don't have to be decided now: you set them on the speaker's
  page after install (step 8). If you already know, `tools/provision.sh init
  gemini_live` and the key in `deploy/local/dotvoice.env` do the same from here.

## 7. Install

```sh
tools/provision.sh install
tools/provision.sh down
```

`install` checks the files and the Echo, uploads everything, checks the config on the
Echo, switches the firmware to dotvoice and waits until the firmware connects. Every
line says `ok` or `ERROR` with a hint; on an error it stops before changing anything
on the Echo's startup. `down` stops the EchoMuse controller: the speaker no longer
needs it.

If `install` ends with "the firmware didn't connect": run `tools/provision.sh down`,
unplug the Echo for 5 seconds, then `tools/provision.sh verify`.

## 8. Choose the engine

```sh
tools/provision.sh page
```

It prints the speaker's page link and the password of its Keys tab. Open the link on
your phone or computer (same Wi-Fi); the browser remembers it.

| Engine | What to do |
|---|---|
| ChatGPT Voice (the default) | `tools/chatgpt-login.sh push`: a browser opens, sign in to the ChatGPT account the speaker should use |
| A ChatGPT Dot | the same, then in `deploy/local/dotvoice.toml` `engine = "chatgpt_dot"` and `[chatgpt] dot_id` = the part of the Dot's page address after `/dots/`; `tools/push-echo-config.sh` |
| Grok Bot | `tools/grok-login.sh push`: open the link it prints and sign in to the Grok account the speaker should use; it lists your Bots. Then in `deploy/local/dotvoice.toml` `engine = "grok_bot"` and `[grok_bot] agent_id` = the id of your Bot; `tools/push-echo-config.sh` |
| Gemini Live | page, Keys: `GEMINI_API_KEY` (https://aistudio.google.com/apikey); Engines: make Gemini Live the main one |
| OpenAI Realtime | Keys: `OPENAI_API_KEY` (https://platform.openai.com/api-keys); Engines: OpenAI Realtime |
| Your own chain | Keys: the keys of the providers you use; Engines: speech-to-text, model and voice |

- Keys go straight to the speaker, work at once and are never shown again. The Check
  button uses free endpoints only.
- Engines also sets a fallback: if the main engine doesn't answer, the next one does.
- `chatgpt-login.sh` gives the speaker its own session. Don't copy your
  `~/.codex/auth.json` instead: the speaker and your Codex CLI would keep signing each
  other out. dotvoice renews the session by itself.
- `grok-login.sh` works the same way: one sign-in per speaker. After the upload the
  speaker's copy is the live one; don't use the file on your computer any more.

## 9. Try it

| Do | Expect |
|---|---|
| Say "Hey Jarvis" | The ring lights up at once; start talking |
| Watch the ring | Steady: listening. Running round: thinking. Flickering with the voice: speaking. Dark: no conversation (music does not light it). Blue is the everyday assistant, green is Dots |
| Ask something | The assistant answers within a few seconds |
| Say "Hey Jarvis" while it answers | It stops and listens |
| Stay silent | The ring goes off after about 25 s |
| Press the action button during a conversation | It hangs up |
| Say the wake word during a call to Dots | It hangs up (needs firmware build dot2.4, not published yet; otherwise use the button); with the everyday assistant the wake word means "be quiet" |
| Open the link from `tools/provision.sh page` on your phone (same Wi-Fi) | The speaker's page: volume, radio, alarms, voice settings |
| AirPlay to "Echo" from an iPhone | Music plays; the wake word still works |
| Unplug the Echo and plug it back | The wake word works again within 3 minutes |

## When something is wrong

- Log: `tools/provision.sh logs`; state: `tools/provision.sh verify`.
- **ChatGPT session ended** (password change, "log out of all devices"): run
  `tools/chatgpt-login.sh push`. The next conversation uses the new session.
- **Grok Bot sign-in ended**: run `tools/grok-login.sh`, then `DV_FORCE_PUSH=1
  tools/grok-login.sh push`.
- **An API engine doesn't answer**: check the key on the page, Keys tab, button
  Check. The check uses free endpoints only.
- **Wake word misses or false wakes**: don't drop `wake_threshold` far below 0.5, the
  speaker will start waking up from the TV. A model trained on your voice works much
  better: [tools/wake/](../tools/wake/).
- **Back to EchoMuse**: `tools/provision.sh rollback`, then `tools/provision.sh up`.
  Back to the original Amazon firmware: the escrow image, see the EchoMuse docs.
- After a dotvoice update or a config change: `tools/deploy-echo.sh`,
  `tools/push-echo-config.sh` (both wait until nothing plays).

## What is where on the Echo

| Path | What |
|---|---|
| `/data/local/bin/dotvoice` | the program (previous one: `dotvoice.prev`) |
| `/data/local/etc/dotvoice.toml` | config (previous one: `dotvoice.toml.prev`) |
| `/data/local/etc/dotvoice.env` | keys, mode 600 |
| `/data/local/etc/dotvoice/codex-auth.json` | ChatGPT session, mode 600 |
| `/data/dotvoice/` | state: timers, settings from the page, journal |
| `/tmp/dotvoice.log` | log (cleared on reboot) |
| `/data/local/bin/edge-autostart.sh` | watchdog, started by EchoMuse's `start_server.sh` |
