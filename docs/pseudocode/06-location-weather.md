# 06. Место и погода

Файлы: `dotvoice/src/location.rs`, `weather.rs`, `runtime.rs` (location, set_location, set_timezone).

## Псевдокод

```
location(): state.json location (со страницы) или [weather] latitude/longitude из toml
set_location(loc|None): validate (имя 1–120, широта/долгота, пояс IANA) → state.json
  у места есть пояс и он другой → set_timezone(пояс) (таймеры, бюджет, движки пересобрать)
search(query) → Open-Meteo geocoding → [Location{name, lat, lon, timezone}]
weather.report(loc, days): GET forecast (timezone=auto, 10 с) → «Сейчас N°, …; днём от … до …; осадки ≥ 30 %»
  days > 1 → «Завтра…, Пятница, 12: …»
промпт: prompt_note(location) в контекст всех движков
```

## Находки

| ID | Серьёзность | Где | Суть | Статус |
|---|---|---|---|---|
| PS-06-1 | Низкая | `weather.rs` (`describe`, `describe_days`) | `{:.0}` от −0,3 даёт «-0»: голос говорит «минус ноль градусов». | исправлено, коммит c6a56b4 (тест `no_minus_zero_degrees`) |
| PS-06-2 | Низкая | `runtime.rs:450-471` | Два источника правды для пояса: `location.timezone` и `control.timezone`. Сброс места к toml (`set_location(None)`) оставляет пояс прежнего места; смена пояса на странице часов не меняет место. Будильники и «сейчас» могут жить в поясе города, которого уже нет в настройках. | см. FINDINGS.md |
| PS-06-3 | Низкая | `weather.rs:150-171` | `reqwest::Client::new()` на каждый запрос погоды (на Echo это TLS-контекст и пул заново). | принято (запросов мало) |
