# Псевдокод рантайма колонки и поиск багов (09.12.2026)

Задача: свести всё, что крутится на Echo Dot 2 (dotvoice + наши скрипты и шим), к псевдокоду по модулям и по нему искать баги: логика, гонки, необработанные ошибки, утечки, расхождение источников правды, часовые пояса/DST, блокирующие вызовы, износ флеша, безопасность. Находки аудита CBH (docs/AUDIT-BUGHUNTER-2026-12-08*.md) не повторяем.

Файлы: один на модуль, `NN-модуль.md`: псевдокод, затем «Находки» (PS-NN-k, серьёзность, file:line, статус).
Сводка находок: `FINDINGS.md`.

## Ход работы
- [x] 01 запуск, сторож (edge-autostart.sh, main.rs, runtime.rs, edge.rs)
- [x] 02 конвейер wake/VAD/STT/LLM/TTS, перебивание (engine/*)
- [x] 04 медиа и громкость: радио/Spotify/AirPlay, volume.rs, loudness.rs
- [x] 05 будильники/таймеры, часы (timers.rs, clock.rs)
- [x] 06 место/погода (location.rs, weather.rs)
- [x] 07 инструменты, MCP (tools.rs, mcp.rs, intents.rs)
- [x] 08 мониторинг (sysmon.rs, journal.rs, budget.rs)
- [x] 09 веб-API (control.rs, server.rs, auth.rs, settings.rs, state.rs)
