# On the speaker only (edge mode, no home server)

[Русская версия](ON-DEVICE.ru.md)

`dotvoice edge` runs on the Echo Dot 2 itself and acts as the EchoMuse controller on
`127.0.0.1:8767`. The firmware connects to it like to any controller. Engines, radio
and podcasts reach the internet straight from the Echo. Installing: [INSTALL.md](INSTALL.md).

## How it is built

| Question | Answer | Where |
|---|---|---|
| Preparing the Echo without a permanent server | The full EchoMuse controller runs in Docker once: its wizard installs emOS, Wi-Fi and the wake word models. The models stay in `/data/local/share/echomuse/oww`; `/data` survives reboots. Then the controller is switched off | `tools/provision.sh` |
| Autostart | One line marked `# dotvoice-autostart` in EchoMuse's `start_server.sh`, before `# ── Retry loop`. Nothing else in EchoMuse changes. The script adds and removes the line, and puts it back after a firmware update (checked every 30 s) | `tools/edge-autostart.sh` |
| Watchdog | The same script starts dotvoice once the firmware server and enough memory are there, and restarts it within seconds after a crash or a hang (a heartbeat file in `/tmp`) | `tools/edge-autostart.sh` |
| emOS firewall | emOS drops incoming traffic by default and resets the rules when the network restarts. Every 30 s the script opens the ports from `DV_FW_TCP` / `DV_FW_UDP` (iptables and ip6tables) | `tools/edge-autostart.sh` |
| TLS | edge listens only on `127.0.0.1`, without TLS. The firmware with a `ca.pem` speaks only `wss`, so `edge-mode.sh on` sets `ca.pem` aside and `off` puts it back | `tools/edge-mode.sh` |
| Clock | emOS boots in 2010 and the controller used to set the time; without it TLS to the cloud fails. dotvoice sets the clock by SNTP (time.cloudflare.com, pool.ntp.org, time.google.com), falling back to the HTTP Date header, when it is 30 s or more off; again every 6 hours | `dotvoice/src/clock.rs` |
| 3.5 mm jack | emOS switches the output by itself | — |

## What works on the Echo

| Feature | On the speaker (`edge`) | Through a server (`serve`) |
|---|---|---|
| Assistant, all engines | yes | yes |
| Timers, alarms, volume, night mode, follow-up, scenes, ring | yes | yes (through the hook) |
| Radio, podcasts | yes: mp3, AAC, m4a, ogg; not HLS, not m4a with the index at the end | yes: the EchoMuse player, any format it plays |
| Sleep sounds | yes | yes, needs `[media] public_url` |
| Finding the phone (ntfy, Pushover) | yes | yes |
| AirPlay | AirPlay 1 (shairport-sync for armv7) | AirPlay 2 (shairport-sync in Docker) |
| Home Assistant, Music Assistant | optional, over the network | optional |
| BLE, firmware OTA, the EchoMuse dashboard | no: they need the full controller (`edge-mode.sh off`) | yes |

## Resources

EchoMuse reports about 293 MB of free RAM on its devices with the firmware server running,
and 221–374 MB free on `/data`. The budget below was measured in qemu-arm, with qemu's own
overhead:

| What | Flash | RAM (qemu) |
|---|---|---|
| dotvoice edge, idle | 15 MB | ~24 MB |
| + sleep sound | — | ~25 MB |
| + mp3 radio 128 kbit/s | — | ~34 MB peak |
| + AirPlay | — | ~34 MB peak |
| shairport-sync (AirPlay 1) | 0.8 MB | ~8 MB |
| In all, with headroom | ~17 MB of 221 | ~45 MB of ~293 |

On a real Echo Dot 2 (12.2026) the numbers are lower: dotvoice 3–7 MB RSS, shairport-sync
0.3 MB, the EchoMuse server 36–38 MB, and 410–440 MB of 481 MB free.

## How it fits together

```
Echo Dot 2 (emOS)
 ├─ init → start_server.sh ─┬─ EchoMuse firmware server ── ws://127.0.0.1:8767 ──► dotvoice edge
 │                          └─ [dotvoice-autostart line] → edge-autostart.sh run (waits for the server
 │                               and memory, restarts dotvoice, restores the line after OTA, opens ports)
 ├─ dotvoice edge → internet: engines, radio, RSS, ntfy/Pushover, SNTP
 │    └─ shairport-sync ([airplay] command) → fifo → music plane
 └─ controller.json: [127.0.0.1:8767] (+ a home controller, if set)
```

## Switching

```sh
sh /data/local/bin/edge-mode.sh on       # edge + autostart; HOME_CONTROLLER=IP:8767 as a fallback
sh /data/local/bin/edge-mode.sh off      # back to the full controller, autostart removed
sh /data/local/bin/edge-mode.sh status
sh /data/local/bin/edge-autostart.sh status
```

From the computer: `tools/provision.sh rollback` does `off`, `tools/provision.sh install`
does `on`.

A home controller fallback in edge mode (`HOME_CONTROLLER`) goes without TLS: the
EchoMuse token is visible on the network. Use it only on a trusted network.

## SSH (dropbear)

emOS has no SSH server of its own, so dotvoice brings a static Dropbear
(`tools/build-dropbear-arm.sh` → `bin/dropbear-armv7`, one file: dropbear, dropbearkey,
scp). Key login only, passwords off. `tools/bootstrap-ssh.py` installs it over the USB
console the first time.

- Binary: `/data/local/bin/dropbearmulti`. Keys:
  `/data/local/etc/dropbear/root/.ssh/authorized_keys`, one per line. The host key is
  made by itself: `/data/local/etc/dropbear/dropbear_ed25519_host_key`.
- `edge-autostart.sh` starts it at boot and after every firewall refresh. The root
  filesystem lives in RAM, so root's `/etc/passwd` entry (home
  `/data/local/etc/dropbear/root`, shell `/system/bin/sh`) is written again after every
  boot. Port 22 (`DV_SSH_PORT`) is open in the firewall. No `authorized_keys`, no SSH.
- By hand: `sh /data/local/bin/edge-autostart.sh ssh` / `status`.
- From a Mac or Linux:
  - log in: `ssh root@ECHO_IP`;
  - copy: only `scp -O file root@ECHO_IP:/data/local/bin/` (new scp uses SFTP by
    default, and there is none here);
  - reboot: `busybox reboot` (`/system/bin/reboot` doesn't work).

## Wake word: model and threshold

The rule: **don't lower the threshold much to fix misses.** The threshold keeps the
speaker from waking up to the radio, the TV and ordinary talk. If the word is missed,
fix the model (training data, a model trained on your voice, the microphone), not the
threshold. Move the threshold only with a margin checked on held-out recordings with
zero false wakes.

- `[edge] wake_model`: one of the stock models (`hey_jarvis_v0.1`, `alexa_v0.1`,
  `hey_mycroft_v0.1`, `hey_rhasspy_v0.1`) or your own (`NAME.onnx` in
  `deploy/local/wake/`, see [tools/wake/](../tools/wake/)). One model per speaker.
- `[edge] wake_threshold` (0.5 by default). During music and answers the firmware uses
  `[edge.device_config] bargeInThreshold`; `owwMinFrames` is how many frames in a row
  must pass the threshold.

## EchoMuse firmware

EchoMuse v2.20.0 or newer is recommended: it has the microphone clock fix and the
`owwMinFrames` setting that cut false wakes. The firmware server keeps two slots on the
Echo (`server_a`, `server_b`) and goes back to the other one after three quick crashes.

## The speaker's config

The working `/data/local/etc/dotvoice.toml` comes from `deploy/local/dotvoice.toml` on
your computer (git ignores it; the shared template is `deploy/dotvoice.toml`). Edit it
there, then `tools/push-echo-config.sh`: it checks the config with the speaker's own
binary, keeps a `.prev` copy and restarts dotvoice once nothing plays.
`tools/push-echo-config.sh diff` shows the difference with the speaker, `pull` fetches
the speaker's config if it was edited there. The result together with the page's
changes: `GET /api/config`.

## Sources

- EchoMuse: https://github.com/wilbowes/EchoMuse (`device/internal/discovery/static.go`,
  `emos/init/init.c`, `controller/device_payloads/start_server.sh`).
- shairport-sync: https://github.com/mikebrady/shairport-sync
- Docker host network on a Mac: https://docs.docker.com/engine/network/drivers/host/
