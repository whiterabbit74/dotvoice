# Installing dotvoice on an Echo Dot 2

[Русская версия](INSTALL.ru.md)

From a boxed Echo Dot to talking with ChatGPT. Plan an evening; the unlock step is the
risky one. Commands run on your computer from the repository folder.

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
- The [Codex CLI](https://github.com/openai/codex): `npm i -g @openai/codex` or
  `brew install codex`. It is used once, to sign the speaker in to ChatGPT.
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
5. Config → Wake word → **On this Echo**, word **Hey Jarvis**. The models download to
   the Echo; wait until the dashboard says so.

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

## 6. Config, keys, ChatGPT session

```sh
tools/provision.sh init
tools/chatgpt-login.sh
```

- `init` creates `deploy/local/dotvoice.toml` (ChatGPT Voice, Hey Jarvis) and
  `deploy/local/dotvoice.env` (mode 600) with a random token for the web page. git
  ignores `deploy/local/`.
- Open `deploy/local/dotvoice.toml` and set `language`, `[assistant] timezone` and, in
  `[chatgpt]`, `timezone` and `timezone_offset_min`.
- `chatgpt-login.sh` opens a browser: sign in to the ChatGPT account the speaker should
  use. The speaker gets its own session in `deploy/local/codex-auth.json`. Don't copy
  your `~/.codex/auth.json` instead: the speaker and your Codex CLI would keep signing
  each other out. dotvoice renews the session by itself.
- For a ChatGPT Dot: `engine = "chatgpt_dot"` and `[chatgpt] dot_id` = the part of
  the Dot's page address after `/dots/`.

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

## 8. Try it

| Do | Expect |
|---|---|
| Say "Hey Jarvis" | The ring lights up at once; start talking |
| Ask something | ChatGPT answers within a few seconds |
| Say "Hey Jarvis" while it answers | It stops and listens |
| Stay silent | The ring goes off after about 25 s |
| Press the action button during a conversation | It hangs up |
| Open the link from `tools/provision.sh page` on your phone (same Wi-Fi) | The speaker's page: volume, radio, alarms, voice settings |
| AirPlay to "Echo" from an iPhone | Music plays; the wake word still works |
| Unplug the Echo and plug it back | The wake word works again within 3 minutes |

## When something is wrong

- Log: `tools/provision.sh logs`; state: `tools/provision.sh verify`.
- **ChatGPT session ended** (password change, "log out of all devices"): run
  `tools/chatgpt-login.sh push`. The next conversation uses the new session.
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
