# Engines and providers

[Русская версия](ENGINES.ru.md)

The engine is how the speaker talks: who hears you and who answers. Pick it on the
speaker's page (Engines tab) or in `dotvoice.toml` (`engine = …`). Every setting:
[deploy/dotvoice.example.toml](../deploy/dotvoice.example.toml). Ready-made
configs: [deploy/profiles/](../deploy/profiles/).

## Which engine

| `engine` | Pays for it | Latency | Interrupting | Smart home by voice | Web search |
|---|---|---|---|---|---|
| `chatgpt` | ChatGPT subscription | ~1 s, full duplex | by voice | no | ChatGPT itself, on OpenAI's side |
| `chatgpt_dot` | ChatGPT subscription (Dot) | ~1 s | by voice | no | ChatGPT itself, on OpenAI's side |
| `grok_bot` | your Grok Bot plan | ~1 s | by voice (xAI's VAD) | only what your Bot can do itself | the Bot itself, as a task |
| `gemini_live` | AI Studio key, free tier exists | ~1 s | by voice (Google's VAD) | yes, `home_assistant` tool | Google Search, by Gemini itself |
| `openai_realtime` | API key, per minute | ~1 s | by voice (OpenAI's VAD) | yes, `home_assistant` tool | dotvoice's `web_search` tool |
| `pipeline` | provider keys, or local servers for free | 2–4 s | by the button; by voice with `barge_in = true` | yes, `home_assistant` tool | Claude and OpenRouter themselves; otherwise dotvoice's `web_search` |
| `mock` | — | — | yes | — | — (repeats what you said: a sound check) |

Timers, alarms, volume, memory, music and switching engines are tools of
`gemini_live`, `openai_realtime` and `pipeline`; `pipeline` also runs simple
commands locally, without the LLM. `chatgpt` and `chatgpt_dot` have no tools: they
only talk. `grok_bot` uses the Bot's own tools, not dotvoice's. To get commands too, put another engine on the action button
(`[routes] button = "gemini_live"`).

## chatgpt: ChatGPT Voice with your subscription

- Uses the speaker's own ChatGPT session (`tools/chatgpt-login.sh`): the same voice
  endpoints as chatgpt.com, WebRTC with Opus.
- `[chatgpt] mode`: `wingman` (what the web app uses now), `standard`, `advanced`.
- Unofficial: OpenAI can change these endpoints at any time.
- ChatGPT voice searches the web by itself; dotvoice can't turn that on or off.
- Protocol: [PROTOCOLS.md](PROTOCOLS.md), section 4.

## chatgpt_dot: one of your ChatGPT Dots

- The same WebRTC, another signalling: `POST /backend-api/tbo/{dot_id}/voice/calls`,
  then `attach` and `stop`.
- `[chatgpt] dot_id` is the part of the Dot's page address after `/dots/`, in the form
  `<account_id>~<dot_id>`.
- "Call Dots" ("connect me to Dots"): the speaker says it is calling and hands this same
  conversation to the Dot; the everyday engine stays as it is. Works from `pipeline`,
  `gemini_live` and `openai_realtime` (tool `call_dots`) once `dot_id` is set. Hang up with
  the button, a minute of silence or the wake word (during the call only the author's firmware
  build dot2.4 listens for it, and that build is not published yet) (`[assistant] follow_up.chatgpt_dot`, seconds); the longest
  call is `[edge] max_dot_call_s` (2 hours).
- The speaker has its own sign-in: `tools/chatgpt-login.sh push` makes a separate session
  that your browser and Codex CLI don't touch. Sign in to the account that owns the Dot.
- Protocol: [PROTOCOLS.md](PROTOCOLS.md), section 6.

## grok_bot: your own Grok Bot

- Talks to a Bot you already have: its instructions, memory, voice, skills and
  connected accounts. The speaker adds only the date and time.
- Uses the speaker's own sign-in (`tools/grok-login.sh`): the same service as the Grok
  Bot apps, then a WebSocket to `wss://api.x.ai/v1/realtime`, 24 kHz PCM (dotvoice
  resamples).
- `[grok_bot] agent_id` picks the Bot; `tools/grok-login.sh` prints your Bots and their
  ids. `voice`, `language` and `speed` are empty by default: as set for the Bot in its
  app.
- Unofficial: xAI and Cursor can change this service at any time. If the log says the
  client version is refused, set `[grok_bot] client_version`.
- dotvoice renews the sign-in by itself. Keep one sign-in per speaker: a renewal
  replaces the old one, so two copies would sign each other out.
- Protocol: [PROTOCOLS.md](PROTOCOLS.md), section 10.

### Tasks

- What the voice can't answer at once becomes a task for the Bot ("What's the latest
  news about…"). The Bot works in the background and tells the result in the same call.
- A running task keeps the call open for up to a minute, with the microphone on; the
  action button hangs up. A result that comes later stays in the Bot's chat.
- A task is sent once and never repeated, even if the answer to the request is lost.
- The Bot acts with the accounts connected to it, for anyone who talks to the speaker.

## gemini_live: Gemini Live API with an AI Studio key

- Key: `GEMINI_API_KEY`, from https://aistudio.google.com/apikey. There is a free
  tier with per-project limits (shown in AI Studio).
- WebSocket `BidiGenerateContent`. The microphone goes in as 16 kHz PCM as is; the
  answer comes back as 24 kHz PCM. Interrupting and tool calls are Gemini's own.
- Google Search runs inside Gemini (`google_search = true`, on by default).
- `[gemini_live.setup_extra]` adds fields to the `setup` message as is, in case Google
  changes the format.

### Model: `model = "auto"` (default)

- Before a call dotvoice asks the key's model list (`GET {api_base}/models`) and takes
  the newest Live model (`gemini-4-…` over `gemini-3.8-…`). The list is kept for a day.
- No list, or no Live model in it: `fallback_model` (`gemini-3.8-live`). Your own:
  `model = "gemini-3.8-live"` or `"gemini-3.8-live-extended-thinking"`.
- Gemini 4 Live (`gemini-4-live`, December 2026): first sound in about 0.4 s, over
  2000 ready voices, function calls and Google Search.

### Thinking, tools, voice

- `thinking_level = "low" | "medium" | "high"`. Empty = the model's fast mode.
  `gemini-3.8-live` doesn't take a level, so none is sent to it. On the page: Engines →
  Gemini Live → Thinking level.
- With deep thinking (`*-extended-thinking`, or a level on `gemini-4-live`) Gemini
  allows only non-blocking functions; dotvoice sends them so.
- Fast mode with `async_tools = true`: non-blocking functions, and the model tells the
  result when it finishes speaking.
- `voice`: a ready voice name (`Kore`, `Puck`…) or the id of your own voice. The page
  lists the key's voice catalog; the key never goes to the page.

### Prices (Gemini API pricing page, December 2026)

| Paid tier | Price |
|---|---|
| Input: audio | $3.00 / 1M tokens ($0.005 / min) |
| Input: text | $0.75 / 1M tokens |
| Output: audio | $12.00 / 1M tokens ($0.018 / min) |
| Output: text | $4.50 / 1M tokens |
| Google Search | 5000 queries a month free, then $14 / 1000 |
| Free tier | free, per-project limits |

A minute of talk on the paid tier costs up to $0.023.
`[budget.prices] gemini_live_per_min` is `0.023` by default, so the spending limit
covers Gemini Live; on the free tier you can set it to 0.

## openai_realtime: OpenAI Realtime API with a key

- Key: `OPENAI_API_KEY`, from https://platform.openai.com/api-keys.
- `wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1`, 24 kHz PCM (dotvoice
  resamples).
- Voices: alloy, ash, ballad, coral, echo, sage, shimmer, verse, marin, cedar. The voice
  can't change after the first answer.
- `vad`: `semantic_vad` or `server_vad`. A session lasts up to 60 minutes.
- The Realtime API has no built-in web search, so dotvoice gives the model its own
  `web_search` tool (`[web_search]`). It runs as a separate task: sound doesn't stop
  meanwhile.
- Protocol: [PROTOCOLS.md](PROTOCOLS.md), section 7.

## pipeline: speech-to-text → LLM → text-to-speech, any mix

| Part | `provider` | Models (examples) | Key |
|---|---|---|---|
| Speech-to-text | `openai` (or any OpenAI-compatible server) | `gpt-4o-mini-transcribe`, `gpt-4o-transcribe`, `whisper-1` | `OPENAI_API_KEY` |
| Speech-to-text | `elevenlabs` | `scribe_v3` | `ELEVENLABS_API_KEY` |
| Speech-to-text | `openrouter` | `openai/whisper-1`, `openai/gpt-4o-transcribe`, `microsoft/mai-transcribe-2` | `OPENROUTER_API_KEY` |
| LLM | `openai` (any OpenAI-compatible API) | OpenAI; OpenRouter (`vendor/model`); Ollama; LM Studio; vLLM | as the server needs |
| LLM | `anthropic` | `claude-haiku-5-5` (default) | `ANTHROPIC_API_KEY` |
| Text-to-speech | `openai` | `gpt-4o-mini-tts` (with `instructions`), `tts-1` | `OPENAI_API_KEY` |
| Text-to-speech | `elevenlabs` | `eleven_v4_turbo` (~100 ms, tags), `eleven_v4` (better, slower, tags), `eleven_flash_v2_5` (cheaper, no tags) | `ELEVENLABS_API_KEY` |
| Text-to-speech | `openrouter` | `google/gemini-3.8-flash-lite-tts` (voice `Kore`), `mistralai/voxtral-mini-tts-2603` | `OPENROUTER_API_KEY` |
| Text-to-speech | `piper` | Piper HTTP server (`python3 -m piper.http_server`), voices like `en_US-amy-medium` | none |
| Text-to-speech | `command` | any local program: text on stdin, raw s16le PCM on stdout | none |

- The `openai` provider works with any OpenAI-compatible server: set `base_url`
  (faster-whisper-server/speaches, Kokoro-FastAPI, Groq). Configs without the cloud:
  `pipeline-local.toml` (Kokoro), `pipeline-offline.toml` (Piper).
- `language = "auto"`: speech-to-text without a language, the language of each phrase
  is guessed from its words, and the answer and the voice (`[pipeline.tts] voices`)
  follow it. Only Russian and English are told apart this way.
- Keys live only in `dotvoice.env` (or the page's Keys tab); the config names the
  variable (`api_key_env`).
- Settings: `vad_rms`, `silence_ms`, `min_speech_ms`, `max_utterance_s`, `barge_in`,
  `system_prompt`, `temperature`, `max_tokens`, `history_messages`, `voice`, `speed`,
  `instructions`, `sample_rate`, `format`.

### Claude (`provider = "anthropic"`)

- No `temperature`, `top_p` or `top_k`: new models reject them. Thinking stays on,
  `effort` sets its depth (`low` by default). `max_tokens` includes thinking: 2000 in
  the profile.
- Web search: Anthropic's server tool `web_search_20250305` next to dotvoice's tools.
  Links and citations aren't read aloud.
- Price: Haiku 5.5 is $0.10 / $0.50 per 1M tokens (input / output), search $10 per
  1000 searches plus the result tokens. Profile: `pipeline-claude.toml`.

### Web search

| Where | How | Search price |
|---|---|---|
| Claude | server tool `web_search_20250305`, `search_max_uses` | $10 / 1000 |
| OpenRouter LLM | `openrouter:web_search` server tool | Exa $0.007 per query; native search at the model's price |
| Gemini Live | Google Search | 5000 a month free, then $14 / 1000 |
| OpenAI Realtime, OpenAI or local LLM | dotvoice's `web_search` tool, `[web_search] provider` | `openai`: Responses API, $10 / 1000 plus tokens; `exa`: $5 / 1000; `brave` |

dotvoice's own tool is given to the model only if the search provider's key is there
(`OPENAI_API_KEY` by default). The model gets a short text without links, up to 1500
characters.

### ElevenLabs v4 voices and audio tags

- `eleven_v4_turbo` for conversation (~100 ms to the first sound), `eleven_v4` is
  better and slower.
- Audio tags in square brackets (`[chuckles]`, `[sighs]`, `[whispers]`) work with
  `eleven_v3` and `eleven_v4*`. For them the LLM's prompt gets a hint to use emotions
  and tags where they fit, at a natural strength.
- For every other voice the tags are cut out before synthesis; they never reach the
  history, the logs or the page.
- `[pipeline.tts]`: `expressiveness` (`medium` by default, or `low`), `allowed_tags`
  (empty = any), `max_tags_per_reply`, `audio_tags` (empty = by the model).
- `voice_settings`: `stability` (higher is steadier, lower is more expressive),
  `similarity` (closer to the voice sample), `speed` (0.7–1.2). v4 ignores `style` and
  SSML `<break>`.

## Smart home

- The `home_assistant` tool (`gemini_live`, `openai_realtime`, `pipeline`) passes a
  command to the Home Assistant Conversation API (`POST /api/conversation/process`,
  long-lived token `HA_TOKEN`). On with `[home_assistant] enabled = true`.
- More: [CONTROL.md](CONTROL.md).

## Engines on the page

- The Engines tab keeps a library of setups and picks the main one and a fallback. A
  setup is either a whole voice engine (ChatGPT Voice, ChatGPT Dot, Grok Bot, OpenAI
  Realtime, Gemini Live) or a chain: speech-to-text → model → voice, each with its own service,
  model, voice and search.
- They are stored in `state_dir/bundles.json` and take the place of `engine` and
  `fallback` from the config. "Back to the config" deletes the file.
- Addresses, key names, the Grok Bot id and the voice command are set only in the config. Keys show as
  "key X is set / missing"; their values never reach the page.
- The fallback takes over by itself: an error before the call is ready, a missing key,
  a provider limit (429, quota) or the spending limit; for a chain also a failed first
  turn or two in a row. The page shows who answers and why it switched.
- Check tries the unsaved form: a chain speaks a phrase, recognises it, the model
  answers and the answer plays in the browser; a voice engine connects and hangs up.
  Save works from the next conversation, without a restart.
- API: `GET/POST/DELETE /api/bundles`, `POST /api/bundles/check`.

## Fallbacks, routes, spending limit

- `fallback = ["openai_realtime", "pipeline"]`: if the main engine doesn't come up
  (error before ready, 401/403, an expired session), the speaker says the main
  assistant is unavailable and the call goes to the next one. A failed engine is tried
  last for `fallback_cooldown_s` seconds. A phone notification goes out too
  (`[notify]`).
- `[routes]`: the action button, the wake word model and the speaker (`device_id`) can
  each go to their own engine. EchoMuse runs one wake word model per speaker, so
  `wake` routes tell speakers apart, not words on one speaker.
- `[budget]`: spending counted by the prices in the config (speech-to-text per minute,
  LLM per token, text-to-speech per character, realtime per minute). Over the daily or
  monthly limit, paid engines are skipped and free ones (mock, local, Gemini at price
  0) still answer; with none, the speaker says so.

## Sources (December 2026)

- OpenAI Realtime: https://developers.openai.com/api/docs/guides/realtime-conversations ,
  https://developers.openai.com/api/docs/guides/realtime-websocket
- Realtime has no built-in web search: https://developers.openai.com/api/docs/guides/realtime-mcp.md
- Gemini Live API: https://ai.google.dev/gemini-api/docs/live ; thinking and tools:
  https://ai.google.dev/gemini-api/docs/live-api/thinking ,
  https://ai.google.dev/gemini-api/docs/live-api/tools ; voices:
  https://ai.google.dev/api/voices ; prices: https://ai.google.dev/gemini-api/docs/pricing
- Gemini 4 Live: https://aistudio.google.com/docs/models/gemini-4-live
- OpenRouter speech-to-text and text-to-speech:
  https://openrouter.ai/docs/guides/overview/multimodal/stt ,
  https://openrouter.ai/docs/guides/overview/multimodal/tts ; web search:
  https://openrouter.ai/docs/guides/features/server-tools/web-search
- ElevenLabs: https://elevenlabs.io/docs/api-reference/text-to-speech/stream ,
  https://elevenlabs.io/docs/overview/models.md ; audio tags:
  https://elevenlabs.io/docs/help-center/product/core-capabilities/text-to-speech/how-do-audio-tags-work-with-eleven-v3-and-v4
- Claude web search: https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool
- Exa: https://exa.ai/docs/reference/answer.md ; Brave: https://api-dashboard.search.brave.com/app/documentation/web-search
- Piper HTTP: https://github.com/OHF-Voice/piper1-gpl/blob/main/docs/API_HTTP.md
- EchoMuse: https://github.com/wilbowes/EchoMuse
