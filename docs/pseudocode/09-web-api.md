# 09. Веб-API и страница

Файлы: `dotvoice/src/control.rs`, `settings.rs`, `state.rs`, `auth.rs`; страница `dotvoice/web/*`.

## Псевдокод

```
control::serve: bind [control] listen (7701); accept_lan (только адреса домашней сети)
  guard: токен управления, Origin/Host, заголовки (nosniff, no-referrer)
  /api/status, mode, engine, bundles, spend, timers, alarms(+preview), volume, media, scene, led,
  radio/*, music/*, mcp/*, clock(+sync), timezones, location(+search), settings, restart, sysmon,
  prompt, journal(+audio); статика из бинаря; /media/sound, /media/live (только serve)
volume POST → DeviceEvent::Volume (источник правды — edge, файл volume-v2.json пишет edge)
restart POST → sysmon.save_on_exit; через 0,5 с exit(0) → сторож перезапустит
state.rs: JSON в state_dir: tmp + fsync + rename (уникальный tmp, замки на settings/loudness)
```

## Находки

| ID | Серьёзность | Где | Суть | Статус |
|---|---|---|---|---|
| PS-09-1 | Низкая | `control.rs:868-890` | `/api/volume` с `device_id` чужой колонки отвечает `ok: true`, а edge молча игнорирует событие: страница показывает успех, громкость не меняется. | см. FINDINGS.md |

Уже в прошлых аудитах: S8-02, S8-03, S8-06..08, CBH-01, CBH-07, CBH-09, CBH-19, CBH-22, CBH-25.
