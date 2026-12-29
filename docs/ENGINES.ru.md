# Движки и провайдеры

[English version](ENGINES.md)

Сверено 2026-12-02 по документации и репозиториям; на настоящих аккаунтах и ключах проверено 09.12.2026.
Движок выбирается в `dotvoice.toml` (`engine = ...`). Шаблон: `deploy/dotvoice.example.toml`. Готовые профили: `deploy/profiles/`.

## NOT DONE / NEEDS ATTENTION

1. Владелец проверил все движки на настоящих аккаунтах и ключах (09.12.2026). Пункты ниже — то, что сверено только по документации.
2. `chatgpt` и `chatgpt_dot` неофициальные: эндпоинты веб-сессии могут поменяться в любой день. Шаг 0 владельца: `ROADMAP.md`, A3–A4.
3. Модель LLM по умолчанию `gpt-5-mini` не сверена со списком моделей аккаунта. Перед запуском проверить и поменять `[pipeline.llm] model`.
4. OpenRouter TTS: частота `pcm` в документации дана не для всех моделей (Azure MAI-Voice 24 кГц, HeyGen 44.1 кГц). `wav` есть только у Gemini TTS. Задавать `[pipeline.tts] sample_rate` под выбранную модель.
5. Имена моделей OpenRouter в профиле (`google/gemini-3.8-flash-lite-tts`, `openai/gpt-5-mini`) взяты из документации и не проверены запросом к каталогу.
6. Лимиты голоса ChatGPT для тарифа владельца не проверены. Справка: https://help.openai.com/en/articles/20001274-chatgpt-voice
7. GPT-Live (`wss://api.openai.com/v1/live/sessions`) не реализован: задача `ROADMAP.md` G2.
8. `gemini_live`: id Gemini 4 Live — `gemini-4-live` (страница модели AI Studio, «Last updated December 2026», прочитана 05.12; в changelog записи ещё нет). `model = "auto"` выбирает её из списка моделей ключа; без списка — `gemini-3.8-live`. На настоящем ключе не проверено. Бесплатные лимиты на проект видны только в AI Studio владельца.
17. Gemini 4 Live сверено по странице модели 05.12, на живом ключе не проверено: уровень размышлений, NON_BLOCKING, поиск Google, голос в `speechConfig.voiceConfig.voice`.
9. Kokoro-FastAPI: поддержка `pcm` не подтверждена, в профилях `format = "wav"`.
10. Цены в `[budget.prices]` — примерные значения по умолчанию, не сверены с прайсами провайдеров.
11. Поиск в интернете и Claude проверены только на заглушках, без настоящих ключей: `claude-haiku-5-5`, серверный `web_search_20250305`, `openrouter:web_search` в `/chat/completions`, `googleSearch` в Gemini Live, Responses API, Exa, Brave.
12. Цену Brave Search не сверял. Поиск Google в Gemini Live: 5000 запросов в месяц бесплатно, дальше 14 $ за 1000 (страница цен Gemini API); бесплатный остаток колонка не считает. В `[budget.prices] web_search_per_1k` по умолчанию 10 $ за 1000 для всех.
13. ElevenLabs: работают ли теги интонации в русской речи, документация не говорит. Проверить на живом голосе. Двусторонний WebSocket v4 Turbo не сделан: текст уходит в синтез по фразам HTTP-потоком.
14. Поиск голосом ChatGPT (`chatgpt`, `chatgpt_dot`) на нашем движке не проверен: по объявлению OpenAI от 2024-12-16 голос ищет сам.
15. `stability = 0.5` по умолчанию взят по пресету Natural у `eleven_v3`; для v4 значения пресетов в документации не нашёл. Подобрать на живом голосе.
16. Подсказки моделей и голосов на вкладке «Голос и модели» (OpenAI, ChatGPT, Gemini, OpenRouter) не сверены со списками провайдеров: поле модели и голоса можно ввести вручную.

## Какой движок выбрать

| `engine` | Оплата | Задержка | Перебивание | Умный дом голосом | Где работает | Поиск в интернете |
|---|---|---|---|---|---|---|
| `mock` | — | — | да | — | везде, проверка звука | — |
| `chatgpt` | подписка ChatGPT | ~1 с, полный дуплекс | голосом | нет | Echo | сам ChatGPT, на стороне OpenAI |
| `chatgpt_dot` | подписка ChatGPT (Dot) | ~1 с | голосом | нет | Echo | сам ChatGPT, на стороне OpenAI |
| `grok_bot` | ваш тариф Grok Bot | ~1 с | голосом (VAD xAI) | только то, что умеет сам Бот | Echo | сам Бот, как задача |
| `openai_realtime` | API-ключ, за минуты | ~1 с | голосом (VAD OpenAI) | да, инструмент `home_assistant` | Echo | свой инструмент `web_search` |
| `pipeline` | ключи провайдеров или локальные серверы | 2–4 с | кнопкой; голосом при `barge_in = true` | да, инструмент `home_assistant` | Echo | Claude и OpenRouter сами; иначе свой `web_search` |
| `gemini_live` | ключ AI Studio, есть бесплатный уровень | ~1 с | голосом (VAD Google) | да, инструмент `home_assistant` | Echo | Google Search, сам Gemini |

Таймеры, будильники, громкость, память, музыка и переключение движка есть как инструменты в `pipeline`, `openai_realtime`, `gemini_live`; в `pipeline` ещё и локальными командами без LLM (`Toolbox::local_intent`). Realtime-движкам (`openai_realtime`, `gemini_live`) звук уходит сразу в модель, текста до модели нет, поэтому там те же действия выполняет та же `Toolbox` по вызову инструмента. Разобрать фразу до движка для них можно только своим распознаванием на каждую реплику, а это лишняя секунда задержки, поэтому так не делаем. У `grok_bot` инструменты самого Бота, а не dotvoice. В `chatgpt`/`chatgpt_dot` инструментов нет: повесь кнопку на `pipeline` (`[routes] button`).

Рекомендация: сначала `mock`, потом `chatgpt` (подписка). Если веб-голос сломается или нужен умный дом голосом — `openai_realtime` или `pipeline`.

## chatgpt — ChatGPT Voice по подписке

- Веб-сессия владельца (`auth_file`), `POST /realtime/{wm|vps|vp}`, WebRTC, Opus, DataChannel `oai-events`.
- `mode`: `wingman` (веб-интерфейс сейчас), `standard`, `advanced`.
- Протокол: `PROTOCOLS.md`, раздел 4.

## chatgpt_dot — ChatGPT Dot по подписке (как в agent-bridge)

- Тот же WebRTC, другой сигналинг: `POST /backend-api/tbo/{dot_id}/voice/calls` (JSON), затем `attach` и `stop`.
- `dot_id` = часть адреса страницы Dot после `/dots/`, вид `<account_id>~<dot_id>`. Снимает владелец в своём браузере.
- «Позвони dots» («соедини с dots», «включи режим dots»): колонка отвечает «Звоню» и отдаёт этот же разговор Dot, постоянный движок не меняется. Работает из `pipeline`, `gemini_live`, `openai_realtime` (инструмент `call_dots`), если задан `dot_id`. Положить трубку — кнопка, минута тишины или кодовое слово (во время звонка его слушает только своя сборка прошивки dot2.4, она пока не опубликована) (`[assistant] follow_up.chatgpt_dot`, секунды), не дольше `[edge] max_dot_call_s` (2 часа).
- Вход у колонки свой: `tools/chatgpt-login.sh push` создаёт отдельную сессию, браузер и Codex CLI на компьютере её не трогают. Входить надо в тот аккаунт ChatGPT, где живёт Dot.
- Протокол: `PROTOCOLS.md`, раздел 6. Код agent-bridge не копировался (его клиент — патч к Alisa без лицензии).

Поиск в `chatgpt` и `chatgpt_dot`: голос ChatGPT ищет в интернете сам, на стороне OpenAI (объявление 2024-12-16 «Search with Advanced Voice»). Включить или выключить его из dotvoice нельзя.

## grok_bot — ваш собственный Grok Bot

- Разговор с Ботом, который у вас уже есть: его инструкции, память, голос, навыки и подключённые аккаунты. От себя колонка добавляет только дату и время.
- Свой вход для колонки (`tools/grok-login.sh`): тот же сервис, что у приложений Grok Bot, затем WebSocket `wss://api.x.ai/v1/realtime`, PCM 24 кГц (dotvoice пересэмплирует).
- `[grok_bot] agent_id` — какой Бот; `tools/grok-login.sh` печатает ваших Ботов и их id. `voice`, `language`, `speed` по умолчанию пустые: как задано Боту в приложении.
- Неофициально: xAI и Cursor могут поменять сервис в любой день. Если в логе отказ по версии клиента, задайте `[grok_bot] client_version`.
- Вход dotvoice продлевает сам. Один вход — одна колонка: продление заменяет старый, и две копии выкидывали бы друг друга.
- Протокол: `PROTOCOLS.md`, раздел 10.

### Задачи

- На что голос не может ответить сразу, становится задачей для Бота («Какие новости о…»). Бот работает в фоне и рассказывает результат в том же звонке.
- Пока задача выполняется, звонок держится до минуты, микрофон включён; кнопка действия кладёт трубку. Более поздний результат остаётся в чате Бота.
- Задача отправляется один раз и не повторяется, даже если ответ на запрос потерялся.
- Бот действует через подключённые к нему аккаунты для любого, кто говорит с колонкой.

## openai_realtime — OpenAI Realtime API по ключу

- `wss://api.openai.com/v1/realtime?model=gpt-realtime-2.1`, `Authorization: Bearer`.
- PCM 24 кГц; dotvoice пересэмплирует 16→24 и 24→48 кГц.
- Голоса: alloy, ash, ballad, coral, echo, sage, shimmer, verse, marin, cedar. Голос нельзя сменить после первого ответа.
- `vad`: `semantic_vad` или `server_vad`. Сессия до 60 минут.
- Протокол: `PROTOCOLS.md`, раздел 7.
- Встроенного поиска у Realtime API нет: типы инструментов только `function` и `mcp`, встроенный `web_search` не работает (подтверждение сотрудника OpenAI на форуме). Поэтому даём свой инструмент `web_search` из `[web_search]` (`web_search = true`). Он выполняется отдельной задачей: звук и события в это время не стоят.

## gemini_live — Gemini Live API по ключу AI Studio

- `wss://generativelanguage.googleapis.com/ws/google.ai.generativelanguage.v1beta.GenerativeService.BidiGenerateContent?key=…`.
- Первое сообщение `setup`: `model: "models/<модель>"`, `responseModalities: ["AUDIO"]`, `systemInstruction`, `tools: [{googleSearch: {}}, {functionDeclarations}]`; поиск Google выполняет сам Gemini (`google_search = true`, по умолчанию включён); ждём `setupComplete` (до него звонок считается «не поднялся» и уходит в запасной).
- Вход: `realtimeInput.audio` PCM 16 кГц (`audio/pcm;rate=16000`) — микрофон Echo без пересэмплирования. Выход: `serverContent.modelTurn.parts[].inlineData` PCM 24 кГц.
- Перебивание: `serverContent.interrupted`. Инструменты: `toolCall.functionCalls` → `toolResponse.functionResponses`.
- `[gemini_live.setup_extra]` кладёт поля в `setup` как есть, если Google поменяет формат.

### Модель: `model = "auto"` (по умолчанию)

- Перед звонком `GET {api_base}/models` с ключом (`x-goog-api-key`). Берём модели с методом `bidiGenerateContent` и `live` в имени, без `translate`, `transcri`, `tts`. Побеждает наибольшая версия в имени (`gemini-4-…` > `gemini-3.8-…`), при равенстве — самое короткое имя. Ответ живёт сутки.
- Список не получен или в нём нет Live-моделей — `fallback_model` (`gemini-3.8-live`). Своя модель: `model = "gemini-3.8-live"` или `"gemini-3.8-live-extended-thinking"`.
- Gemini 4 Live (анонс 2026-12-02), id `gemini-4-live`: на странице модели версия Stable, вход 131 072 токенов, выход 65 536, первый звук ~0,39 с, 2000+ готовых голосов. Есть: функции, поиск Google. Нет: выполнение кода, Maps, URL context, кэш контекста. `auto` берёт её, как только она есть в списке моделей ключа.

### Размышления, инструменты, голос

- `thinking_level = "low" | "medium" | "high"` → `setup.generationConfig.thinkingConfig.thinkingLevel` (`LOW`…). Пусто = быстрый режим модели (у `gemini-4-live` это `MINIMAL`). `gemini-3.8-live` и `gemini-3.1-flash-live-preview` уровень не принимают — для них не отправляем. На странице: «Голос и модели» → Gemini Live → «Уровень размышлений».
- Режим глубоких размышлений (`*-extended-thinking` или уровень у `gemini-4-live`): блокирующие функции запрещены, `scheduling` в ответе не поддерживается. Колонка тогда всегда ставит `behavior: "NON_BLOCKING"` и шлёт ответ без `scheduling`.
- Быстрый режим + `async_tools = true` → `NON_BLOCKING`, ответ с `scheduling: "WHEN_IDLE"` (модель скажет результат, когда договорит). Пусто = блокирующие.
- Голос: имя готового голоса (`Kore`, `Puck`…) → `speechConfig.voiceConfig.prebuiltVoiceConfig.voiceName`; id своего голоса (`voice_…`, `voicekey_…`) → `speechConfig.voiceConfig.voice`. Каталог: `GET {api_base}/voices` (`page_size` до 1000, `page_token`, фильтр `language_code`; поля `id`, `display_name`, `type`, у своего голоса без хранения — `key`). Сначала свои голоса, потом готовые. Страница берёт его через `GET /api/voices/gemini`: сначала запрос с `language_code=ru-RU`, потом весь каталог; ключ наружу не уходит.

### Цены (страница цен Gemini API, 2026-12-02)

Одна таблица на `gemini-3.8-live`, `gemini-3.8-live-extended-thinking`, `gemini-3.1-flash-live-preview`. Страница `gemini-4-live` (05.12) даёт те же цены; выход включает токены размышлений. Поиск Google на платном уровне — не больше 1500 запросов в день.

| Платный уровень | Цена |
|---|---|
| Вход: текст | 0,75 $ / 1M токенов |
| Вход: звук | 3,00 $ / 1M токенов (0,005 $ / мин) |
| Вход: картинка, видео | 1,00 $ / 1M токенов (0,002 $ / мин) |
| Выход: текст | 4,50 $ / 1M токенов |
| Выход: звук | 12,00 $ / 1M токенов (0,018 $ / мин) |
| Поиск Google | 5000 запросов в месяц бесплатно, дальше 14 $ / 1000 |
| Бесплатный уровень | бесплатно, лимиты на проект |

Минута разговора на платном уровне: до 0,023 $ (микрофон 0,005 + речь модели 0,018 в худшем случае). `[budget.prices] gemini_live_per_min` по умолчанию `0.023`, так лимит расходов сразу ограничивает Gemini Live; на бесплатном уровне можно поставить 0.

## pipeline — STT → LLM → TTS, любая комбинация

| Звено | `provider` | Эндпоинт | Модели (примеры) | Ключ |
|---|---|---|---|---|
| STT | `openai` | `POST {base}/audio/transcriptions`, multipart | `gpt-4o-mini-transcribe`, `gpt-4o-transcribe`, `whisper-1` | Bearer |
| STT | `elevenlabs` | `POST https://api.elevenlabs.io/v1/speech-to-text`, multipart `file`, `model_id`, `language_code` | `scribe_v3` (`scribe_v2`, `scribe_v1`) | `xi-api-key` |
| STT | `openrouter` | `POST https://openrouter.ai/api/v1/audio/transcriptions`, JSON `input_audio {data, format: "wav"}`, `language` | `openai/whisper-1`, `openai/gpt-4o-transcribe`, `microsoft/mai-transcribe-2` | Bearer |
| LLM | `openai` (любой OpenAI-совместимый) | `POST {base}/chat/completions`, `stream: true`, `tools` | OpenAI; OpenRouter (`vendor/model`); Ollama; LM Studio; vLLM | Bearer |
| LLM | `anthropic` | `POST https://api.anthropic.com/v1/messages`, `stream: true`, `anthropic-version: 2023-06-01`, `output_config.effort` | `claude-haiku-5-5` (по умолчанию) | `x-api-key` |
| TTS | `openai` | `POST {base}/audio/speech`, `response_format: pcm` (24 кГц) | `gpt-4o-mini-tts` (+ `instructions`), `tts-1` | Bearer |
| TTS | `elevenlabs` | `POST /v1/text-to-speech/{voice_id}/stream?output_format=pcm_{8000..48000}`, `voice_settings` | `eleven_v4_turbo` (~100 мс, теги), `eleven_v4` (лучше, медленнее, теги), `eleven_flash_v2_5` (дешевле, без тегов) | `xi-api-key` |
| TTS | `piper` | `POST {base}/synthesize` JSON `{text, voice, length_scale}` → WAV (piper1-gpl `python3 -m piper.http_server`) | голоса `ru_RU-irina-medium`, `en_US-amy-medium` | нет |
| TTS | `command` | программа: текст в stdin, сырой PCM s16le в stdout (`command = ["piper", "--model", "/voices/{voice}.onnx", "--output-raw"]`) | любая локальная | нет |
| TTS | `openrouter` | `POST https://openrouter.ai/api/v1/audio/speech`, `response_format: pcm` (по умолчанию) или `wav` | `google/gemini-3.8-flash-lite-tts` (голос `Kore`), `mistralai/voxtral-mini-tts-2603`; список: `GET /api/v1/audio/speech/models` | Bearer |

- Провайдер `openai` в STT и TTS подходит любому OpenAI-совместимому серверу: задай `base_url` (faster-whisper-server/speaches, Kokoro-FastAPI, Groq). Профили без облака: `pipeline-local.toml` (Kokoro), `pipeline-offline.toml` (Piper, язык auto).
- `language = "auto"`: STT без языка, язык фразы определяется по словам (кириллица/латиница), ответ и голос (`[pipeline.tts] voices`) — на языке вопроса.
- Ключи только в окружении: в конфиге пишется имя переменной (`api_key_env`).
### Claude (`provider = "anthropic"`)

- Не отправляем `temperature`, `top_p`, `top_k`: новые модели отвечают 400. Размышление не выключаем, глубину задаёт `effort` (по умолчанию `low`). `max_tokens` включает размышление: в профиле 2000.
- Поиск: серверный инструмент `{"type": "web_search_20250305", "name": "web_search", "max_uses": 3}` рядом с нашими. Блоки `server_tool_use` и `web_search_tool_result` мы не выполняем, а возвращаем в историю как есть, вместе с `thinking`. `stop_reason: pause_turn` — продолжаем ход тем же запросом. Ссылки и цитаты не озвучиваются.
- Цена: Haiku 5.5 — 0,10 $ / 0,50 $ за 1 млн токенов (вход/выход), поиск — 10 $ за 1000 поисков плюс токены результатов. Профиль: `pipeline-claude.toml`.

### Поиск в интернете

| Где | Как | Цена поиска |
|---|---|---|
| Claude | серверный `web_search_20250305`, `search_max_uses` | 10 $ / 1000 |
| OpenRouter LLM | `{"type": "openrouter:web_search", "parameters": {"engine", "max_results"}}` в `tools`; цикл поиска на сервере OpenRouter. Плагин `web` устарел | Exa 0,007 $ за запрос (до 10 результатов); native — по цене модели |
| Gemini Live | `{googleSearch: {}}` | 5000 в месяц бесплатно, дальше 14 $ / 1000 |
| OpenAI Realtime, OpenAI/локальная LLM | свой инструмент `web_search`, `[web_search] provider` | `openai`: Responses API + `web_search`, 10 $ / 1000 плюс токены; `exa`: `/answer`, 5 $ / 1000; `brave`: не сверено |

Свой инструмент даётся модели, только если есть ключ провайдера поиска (по умолчанию тот же `OPENAI_API_KEY`). Модели уходит короткий текст без ссылок (до 1500 символов).

### Голос ElevenLabs v4 и интонации

- `eleven_v4_turbo` — для разговора (~100 мс до первого звука), `eleven_v4` — лучше и медленнее. Обе знают русский.
- Теги интонации в квадратных скобках (`[chuckles]`, `[sighs]`, `[whispers]`) понимают `eleven_v3` и `eleven_v4*`. Для них в системный промпт LLM добавляется подсказка: эмоции и теги везде, где уместно по смыслу, сила естественная и средняя, без перебора и без выкручивания на максимум. Это рекомендация модели, не запрет.
- Для остальных TTS (OpenAI, OpenRouter/Gemini, Piper, Kokoro, command) теги вырезаются до синтеза. Из истории, логов и веб-страницы — всегда. Резка на фразы не рвёт тег.
- Настройки `[pipeline.tts]`: `expressiveness` (`medium` по умолчанию / `low`) — примеры тегов в подсказке и `stability` по умолчанию (0,5, как пресет Natural / 0,65); `allowed_tags` (пусто = любые, иначе остальные вырезаются); `max_tags_per_reply` (пусто = без лимита); `audio_tags` (пусто = по модели).
- `voice_settings`: `stability` (выше — ровнее, ниже — выразительнее), `similarity` → `similarity_boost` (ближе к образцу голоса, но может звучать менее естественно), `style` (у v4 нет, только старые модели), `speed` (0,7–1,2). SSML-паузы `<break>` v4 не понимает.

- Настройки: `vad_rms`, `silence_ms`, `min_speech_ms`, `max_utterance_s`, `barge_in`, `system_prompt`, `temperature`, `max_tokens`, `history_messages`, `voice`, `speed`, `instructions`, `sample_rate`, `format`.

## Умный дом

- Встроенная связка EchoMuse ↔ Home Assistant не трогается. `tools/mode.sh off` возвращает её целиком, без перезапуска.
- `DOTVOICE_HA_TRIGGERS=button`: кнопка идёт в HA, голос — нашему ассистенту. Ход, который начал сам HA (`start_conversation`), всегда идёт в HA.
- Для `openai_realtime` и `pipeline` есть инструмент `home_assistant`: модель передаёт команду в HA Conversation API (`POST /api/conversation/process`, long-lived token). Включается `[home_assistant] enabled = true`.

## Связки на странице (вкладка «Связки»)

- Две связки: основная и запасная. Связка — «голос целиком» (ChatGPT Voice, ChatGPT Dot, Grok Bot, OpenAI Realtime, Gemini Live) или «сборка»: распознавание → модель → озвучка, у каждой части свой сервис, модель, голос, поиск.
- Хранятся в `state_dir/bundles.json` и заменяют `engine` и `fallback` из toml. Без файла основная = `engine`, запасная = первый `fallback`. «Вернуть как в конфиге» удаляет файл.
- Со страницы нельзя задать адрес, имя ключа, id Grok Bot и команду озвучки: только в toml. `local` (LLM) и `command` (TTS) доступны, если заданы в toml. Ключи показываются как «есть / нет ключа X», значение не уходит на страницу.
- Запасная включается сама: ошибка до готовности, нет ключа, лимит провайдера (429, quota) или лимит трат, у сборки — первый ход не удался или два подряд. Статус на странице: кто отвечает и почему переключилась.
- «Проверить» проверяет несохранённую форму: у сборки фраза озвучивается, распознаётся, модель отвечает, ответ играет в браузере; у «голоса целиком» — подключение и отключение. «Сохранить» действует со следующего разговора, без перезапуска.
- API: `GET/POST/DELETE /api/bundles`, `POST /api/bundles/check`, `GET /api/voices/elevenlabs`.

## Запасные движки, маршруты, лимит трат

- `fallback = ["openai_realtime", "pipeline"]`: основной не поднялся (ошибка до готовности, 401/403, истекла сессия) — колонка говорит «основной ассистент недоступен, отвечает запасной», звонок идёт в следующий. Упавший движок `fallback_cooldown_s` секунд пробуется последним. На телефон — оповещение (`[notify]`).
- `[routes]`: кнопка, wake word (по имени модели `owwModel`) и колонка — каждый на свой движок. Несколько слов на одной Echo EchoMuse не умеет (одна модель на колонку), см. ROADMAP K6.
- `[budget]`: счёт трат по ценам из конфига (STT за минуту, LLM за токены, TTS за символы, realtime за минуту). Лимит дня или месяца превышен — платные движки пропускаются, бесплатные (mock, локальные, gemini при цене 0) работают; без бесплатных колонка говорит об отказе.

## Почему нет других подписок

- Gemini: неофициального голосового клиента по подписке нет. Официальный Gemini Live API — по ключу (`gemini_live`).
- Claude: голоса по подписке вне приложения нет. Claude по API-ключу — в `pipeline` (`provider = "anthropic"`).

## Источники (2026-12-02)

- OpenAI Realtime: https://developers.openai.com/api/docs/guides/realtime-conversations и https://developers.openai.com/api/docs/guides/realtime-websocket
- OpenRouter STT: https://openrouter.ai/docs/guides/overview/multimodal/stt
- OpenRouter TTS: https://openrouter.ai/docs/guides/overview/multimodal/tts
- ElevenLabs TTS stream: https://elevenlabs.io/docs/api-reference/text-to-speech/stream
- ElevenLabs v4 и модели: https://elevenlabs.io/v4 , https://elevenlabs.io/docs/overview/models.md , https://elevenlabs.io/docs/overview/capabilities/text-to-speech/eleven-v4
- Теги ElevenLabs: https://elevenlabs.io/docs/help-center/product/core-capabilities/text-to-speech/how-do-audio-tags-work-with-eleven-v3-and-v4
- Claude web search: https://platform.claude.com/docs/en/agents-and-tools/tool-use/web-search-tool
- OpenRouter поиск: https://openrouter.ai/docs/guides/features/server-tools/web-search и https://openrouter.ai/docs/guides/features/server-tools/overview.md
- Gemini Live tools: https://aistudio.google.com/docs/live-api/tools.md
- Realtime + MCP (нет web_search): https://developers.openai.com/api/docs/guides/realtime-mcp.md ; форум: https://community.openai.com/t/does-the-built-in-web-search-tool-work-with-realtime-speech-api/1361699
- ChatGPT voice search (2024-12-16): https://searchenginejournal.com/chatgpt-update-free-web-search-new-voice-maps-features/535481
- Exa: https://exa.ai/docs/reference/answer.md , https://exa.ai/docs/reference/pricing.md ; Brave: https://api-dashboard.search.brave.com/app/documentation/web-search
- agent-bridge: https://github.com/RakhimovY/agent-bridge (`7f05622`)
- codex-voice (GPT-Live): https://github.com/dmmeteo/codex-voice
- EchoMuse: https://github.com/wilbowes/EchoMuse (`bf38d85`)
- Gemini Live API: https://ai.google.dev/gemini-api/docs/live ; размышления и неблокирующие инструменты: https://ai.google.dev/gemini-api/docs/live-api/thinking , https://ai.google.dev/gemini-api/docs/live-api/tools ; голоса: https://ai.google.dev/api/voices ; цены: https://ai.google.dev/gemini-api/docs/pricing
- Gemini 4 Live: https://aistudio.google.com/docs/models/gemini-4-live ; https://blog.google/innovation-and-ai/models-and-research/gemini-models/gemini-4-live-gemini-4-live-translate/ ; карточка модели: https://deepmind.google/models/model-cards/gemini-4-audio ; SKU: https://www.testingcatalog.com (2026-12-02)
- Piper (piper1-gpl) HTTP: https://github.com/OHF-Voice/piper1-gpl/blob/main/docs/API_HTTP.md
- ntfy: https://docs.ntfy.sh/publish/ ; Pushover: https://pushover.net/api
