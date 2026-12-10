# Control without a terminal: voice, web page, Home Assistant, iPhone

[Русская версия](CONTROL.ru.md)

The speaker's page and its HTTP API live on port 7701. Plain HTTP without TLS: only
local network addresses plus a token get in. Don't forward port 7701 to the internet;
from outside your home use a VPN (WireGuard, Tailscale).

## What you can switch

Voice commands work with `gemini_live`, `openai_realtime` and `pipeline` (not with
the ChatGPT engines), in any language the model speaks.

| What | By voice (examples) | Home Assistant | iPhone Shortcuts / API |
|---|---|---|---|
| Assistant on/off | "turn the assistant off" (it can't be turned on by voice: off, it doesn't listen) | `switch.dotvoice_assistant` | `POST /api/mode` |
| Engine | "switch to Gemini / ChatGPT / the pipeline / realtime", "switch back" | `input_select.dotvoice_engine` | `POST /api/engine` |
| Timer, alarm | "a timer for 10 minutes", "wake me at 7:30" | `rest_command.dotvoice_timer` | `POST /api/timers` |
| Volume | "louder", "volume 5" | `rest_command.dotvoice_volume` | `POST /api/volume` |
| Radio, podcast, sleep sounds | "play jazz radio for 30 minutes", "play the podcast …", "rain sounds for an hour", "stop" | `rest_command` on `/api/media` | `POST /api/media` |
| Scene | "good morning", "good night" | — | `POST /api/scene` |
| Find the phone | "where is my phone" | — | `POST /api/find-phone` |

## The page

Address: `http://<speaker IP>:7701/`. `tools/provision.sh page` prints the link with
the token and the password of the Keys tab. The page is built into the binary, with no
CDN.

- The first visit keeps the token in the browser's `localStorage`; "Sign out" removes
  it.
- Tabs: Home (on/off, volume, what plays, timers), Alarms, Radio, Music, Engines (main
  and fallback engine), Conversation, Recognition, Model (prompt), Night mode, Spending,
  Log, Resources, System, Keys.
- Keys: write-only. A key goes straight to the speaker's `dotvoice.env` (mode 600),
  works at once, and is never shown again (only "set", the last 4 characters and the
  change time). Check uses free provider endpoints only. The tab asks for its own
  password (`DOTVOICE_KEYS_PASSWORD` in `dotvoice.env`, made at the first start).
- Light and dark theme follow the phone.
- The page opens only from private addresses; without the token the API answers 401.
  Strict CSP (no inline scripts), `nosniff`, `X-Frame-Options: DENY`.

iPhone home screen icon: Safari → the speaker's address → Share → Add to Home Screen.

## HTTP API

On by default on the speaker: `[control] enabled = true` and
`DOTVOICE_CONTROL_TOKEN` in `dotvoice.env` (`tools/provision.sh init` makes one).
Without a token the control server doesn't start. Every request: header
`Authorization: Bearer <token>`, from a private address (192.168.x, 10.x,
172.16–31.x, fd00::/8, 127.0.0.1).

| Request | Body | Answer |
|---|---|---|
| `GET /api/status` | — | `mode`, `engine{engine,default,available}`, `spend`, `budget`, `timers`, `volume` (0..10, null if unknown), `media.now.track`, `down`, `errors` (last 20), `settings` |
| `GET /api/config` | — | settings by layer: `toml`, `page` (changes from the page), `merged`, `env` (variable → set or not, no values), `bundles`, `runtime` |
| `GET /api/mode`, `POST /api/mode` | `{"mode":"on"\|"off"\|"toggle"}` | `{"mode":"on"}` |
| `GET /api/engine`, `POST /api/engine` | `{"engine":"pipeline"}` or `{"engine":"auto"}` | the engine; 400 if it isn't configured |
| `GET/POST/DELETE /api/timers` | `{"seconds":600,"label":"tea"}` or `{"time":"07:30","daily":true}`; `device_id` optional | the list / `{"cancelled":N}` |
| `DELETE /api/timers/{id}` | — | `{"cancelled":1}`; 404 if none. `DELETE /api/timers?kind=timer`: timers only |
| `GET/POST /api/alarms` | `{"time":"06:45","days":[0,1,2,3,4],"label":"Work","tone":"chime"}` (0 = Monday; no days = once) | `{"alarms":[…],"tones":[{id,title}],"preview","tz"}` |
| `PUT/DELETE /api/alarms/{id}` | any of `time`, `days`, `label`, `tone`, `enabled` | as GET; 404 if none |
| `POST /api/alarms/preview` | `{"tone":"chime"}` | 6 s of the tone on the speaker |
| `POST /api/volume` | `{"level":0..10}` (step 0.1) or `{"change":"up"\|"down"}` | `{"ok":true}` |
| `GET /api/spend` | — | spending for the day and the month, limits |
| `GET /api/media` | — | what plays, stations, podcasts, sounds, `airplay` |
| `POST /api/media` | `{"action":"radio"\|"podcast","name":"…","minutes":30}`, `{"action":"sound","name":"rain"\|"white"\|"pink"\|"brown"\|"ocean"\|"fan","minutes":45}`, `{"action":"stop"}` | `{"said":"…","now":{…}}` |
| `POST /api/scene` | `{"name":"morning"}` | `{"said":"…"}`; 404 if none |
| `POST /api/find-phone` | — | `{"ok":true}`; 400 without `[notify]` |
| `POST /api/led` | `{"pattern":"pulse"\|"solid"\|"spin"\|"off","color":[r,g,b],"seconds":N}` | `{"ok":true}` |
| `GET/POST/DELETE /api/bundles` | `{"primary":{…},"backup":{…}\|null}` | engines, status with `problems`, which keys are set (no values) |
| `POST /api/bundles/check` | `{"bundle":{…}}` | `{"ok","steps","audio"?}`: a test call with the answer's sound and time to first sound |
| `GET /api/models/{part}/{provider}` | — | the provider's models (cached 10 min) |
| `GET /api/voices/{part}/{provider}?model=&search=` | — | the provider's voices |
| `POST /api/voices/preview` | `{"part","provider","model"?,"voice"?,"settings"?,"text"?}` | `audio/wav` or `audio/mpeg`, at most one synthesis per 2 s |
| `GET/PUT/DELETE /api/radio` | `{"stations":[{name,url,aliases}]}` | the station list; DELETE restores the built-in one |
| `GET /api/radio/search?q=…` | — | stations from the radio-browser.info catalog (no HLS) |
| `POST /api/radio/play` | `{"name","url","minutes"?}` | `{"said","now"}` |
| `GET/POST /api/keys`, `POST /api/keys/check`, `POST /api/keys/rollback` | header `X-Keys-Password` as well | keys: set or not, last 4 characters, change time; never the values |

From a computer:

```sh
curl -s -H "Authorization: Bearer $DOTVOICE_CONTROL_TOKEN" http://192.168.1.20:7701/api/status
```

## Home Assistant

The package `deploy/homeassistant/dotvoice.yaml`; the steps are in its header. It adds
an assistant switch, the engine choice, spending and failed-engine sensors, timer and
volume commands, and a music script.

For voice commands to Home Assistant through the assistant, see the `home_assistant`
tool in [ENGINES.md](ENGINES.md#smart-home).

## iPhone Shortcuts

"Speaker assistant on/off":

1. Shortcuts → + → Add Action → Get Contents of URL.
2. URL: `http://192.168.1.20:7701/api/mode` (your speaker's address).
3. Show More: Method `POST`.
4. Headers → Add new header: key `Authorization`, value `Bearer <token>`.
5. Request Body: JSON → Add new field → Text: key `mode`, value `toggle`.
6. Add Get Dictionary Value: key `mode`.
7. Add Show Notification: "Assistant: " + Dictionary Value.
8. Name it "Speaker assistant". Siri runs it: "Hey Siri, speaker assistant".

"Speaker engine": Choose from Menu with `auto`, `chatgpt`, `pipeline`, `gemini_live`,
`openai_realtime`; in each item Get Contents of URL
`http://192.168.1.20:7701/api/engine`, `POST`, the same header, JSON `engine` = the
item's name.

"Speaker timer": Ask for Input (number, minutes) → Calculate ×60 → Get Contents of URL
`POST /api/timers`, JSON `seconds` = the result.

They work only on your home Wi-Fi or over a VPN to home.
