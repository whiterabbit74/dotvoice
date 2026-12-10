# Своя модель «Hey Jarvis» под голос хозяина

[English version](README.md)

**Сейчас на колонке `hey_jarvis_dot2v1.onnx`** (с 2026-12-09 04:16): то же, что ниже, но проверка включается, только если основная модель ≥ 0.1 (значение по умолчанию у openWakeWord, `python verifier.py 0.1 0.001`). При пороге 0.005 проверка работала как узнавание твоего голоса и срабатывала на обычную речь (04:10, оценка 0.995). Откат: `dotvoice.toml.prev-dot2v`.

До этого: `hey_jarvis_dot2v.onnx` (с 2026-12-09 01:42): стандартная основная модель hey_jarvis
плюс наша проверка голоса вместо встроенной (рецепт openWakeWord custom verifier: StandardScaler +
LogisticRegression C=0.001 на окнах 16×96). Выход: если основная модель ≥ 0.005, то оценка проверки,
иначе оценка основной модели. Порог 0.9 и при музыке 0.9. Обучение и сравнение: `python verifier.py 0.005 0.001`
(пишет `hey_jarvis_dot2v.onnx` в WAKE_DATA). Откат на прошлую модель: `/data/local/etc/dotvoice.toml.prev-dot2`.

Ниже про первую попытку `hey_jarvis_dot2` (дообучение всей модели). Она давала ложные срабатывания
на музыку и голос колонки: 10 минут негативов мало, а в позитивах были синтезированные голоса.


`hey_jarvis_dot2.onnx` — дообученный классификатор openWakeWord (тот же вход `x.1` [1,16,96],
выход `53` [1,1], opset 13), что и стандартный `hey_jarvis_v0.1`, но без встроенного
«проверяльщика» (verifier), который резал оценки нашего голоса до 0,49.

На колонке: `/data/local/share/echomuse/oww/hey_jarvis_dot2.onnx`,
в `/data/local/etc/dotvoice.toml`: `[edge] wake_model = "hey_jarvis_dot2"`, `wake_threshold = 0.9`,
`[edge.device_config] bargeInThreshold = 0.9`. Откат: `dotvoice.toml.prev-model`.

Данные (записи 9 микрофонов, синтетика ElevenLabs, радио для негативов, модели openWakeWord)
лежат вне репозитория в `~/Work/dot2-wake-data` (или `WAKE_DATA`).

    python build.py            # ds.npz из записей
    python train.py            # обучение + сравнение со стандартной моделью на второй записи
    python train.py export     # то же + экспорт hey_jarvis_dot2.onnx в WAKE_DATA

Нужны numpy, onnx, onnxruntime, torch.
