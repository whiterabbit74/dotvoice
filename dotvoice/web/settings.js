"use strict";
// Страницы настроек: Разговор, Распознавание, Модель, Ночной режим, лимиты трат.
// Значения меняются сразу (сохраняются на колонке), действуют после
// перезапуска dotvoice — кнопка «Применить» в полосе сверху страницы.
// Использует $, el, api, toast из app.js.

const S = { data: null, busy: false };

// Подписи и вид контрола. unit — для ползунков; step — шаг.
const META = {
  "assistant.follow_up_s": { t: $t("Окно после ответа"), s: $t("Сколько секунд слушать продолжение без слова активации, считая от конца ответа. 0 — одна реплика."), unit: $t("с"), step: 1, range: true, fmt: (v) => (v ? v + $t(" с") : $t("выкл")) },
  "assistant.follow_up_question_s": { t: $t("Окно после вопроса"), s: $t("Ответ кончился вопросом («рассказать подробнее?») — ждать дольше, пока вы думаете."), unit: $t("с"), step: 1, range: true },
  "pipeline.silence_ms": { t: $t("Конец фразы после тишины"), s: $t("Меньше — отвечает быстрее, но может обрезать фразу на паузе."), unit: $t("мс"), step: 50, range: true },
  "pipeline.vad_rms": {
    t: $t("Чувствительность к речи"),
    s: $t("Левее — слышит тихую речь, но чаще срабатывает на шум. Правее — нужно говорить громче."),
    step: 0.001,
    range: true,
    fmt: (v) => (v < 0.012 ? $t("очень чуткая") : v < 0.03 ? $t("обычная") : v < 0.08 ? $t("строже") : $t("только громко")),
  },
  "pipeline.max_utterance_s": { t: $t("Самая длинная фраза"), s: $t("Дольше — фраза обрезается и уходит в распознавание."), unit: $t("с"), step: 1, range: true },
  "pipeline.barge_in": { t: $t("Можно перебивать"), s: $t("Заговорили поверх ответа — колонка приглушает себя, проверяет, что это не её эхо, и обрывает ответ. Выключено — ответ доигрывает, а фраза не теряется: ответ на неё сразу после.") },
  "assistant.local_commands": { t: $t("Быстрые команды без модели"), s: $t("Таймер, громкость, радио, музыка, стоп — сразу, без запроса к модели.") },
  "pipeline.stt.prompt": { t: $t("Подсказка распознавателю"), s: $t("Какие слова ждать: имена, исполнители. Пусто — выключена (по умолчанию). Каждое слово подсказки оплачивается при каждой фразе."), prompt: true },
  "pipeline.llm.asr_note": { t: $t("Сказать модели, что текст из распознавания"), s: $t("Модель поправит очевидные ошибки распознавания по смыслу.") },
  "pipeline.llm.system_prompt": { t: $t("Характер и правила"), s: $t("Общий для всех связок: и для сборки из трёх частей, и для Gemini Live и OpenAI Realtime. Длинный промпт — дороже каждый ответ."), area: 14 },
  "pipeline.llm.history_messages": { t: $t("Память разговора"), s: $t("Сколько последних реплик модель помнит внутри звонка."), unit: "", step: 1, range: true, fmt: (v) => v + " " + (v % 10 === 1 && v % 100 !== 11 ? $t("реплика") : v % 10 >= 2 && v % 10 <= 4 && (v % 100 < 12 || v % 100 > 14) ? $t("реплики") : $t("реплик")) },
  "night.enabled": { t: $t("Ночной режим по расписанию"), s: $t("Тише ночью, короче разговор, без уведомлений.") },
  "night.start": { t: $t("Начало ночи"), s: $t("Местное время.") },
  "night.end": { t: $t("Конец ночи"), s: $t("Утром громкость поднимется до дневной, если она задана и сейчас тише.") },
  "night.volume": { t: $t("Громкость ночью"), s: $t("В начале ночи убавляет до этого уровня. Если было тише — не трогает."), unit: $t("из 10"), step: 1, range: true },
  "night.day_volume": { t: $t("Громкость утром"), s: $t("В конце ночи прибавляет до этого уровня. Если было громче — не трогает."), unit: $t("из 10"), step: 1, range: true },
  "night.alarm_volume": { t: $t("Громкость будильника"), s: $t("В любое время суток."), unit: $t("из 10"), step: 1, range: true },
  "night.follow_up_s": { t: $t("Окно после ответа ночью"), s: $t("0 — одна реплика и тишина."), unit: $t("с"), step: 1, range: true, fmt: (v) => (v ? v + $t(" с") : $t("выкл")) },
  "night.ignore_wake": { t: $t("Не слушать слово активации"), s: $t("Ночью отвечает только на кнопку.") },
  "night.quiet_notify": { t: $t("Без уведомлений на телефон"), s: $t("Кроме «где мой телефон».") },
  "budget.enabled": { t: $t("Следить за тратами"), s: $t("При превышении лимита платные связки не используются.") },
  "budget.daily_usd": { t: $t("Лимит в день"), s: $t("В долларах."), unit: "$", step: 0.1 },
  "budget.monthly_usd": { t: $t("Лимит в месяц"), s: $t("В долларах."), unit: "$", step: 1 },
};

const PAGES = {
  setTalk: ["assistant.follow_up_s", "assistant.follow_up_question_s", "pipeline.silence_ms", "pipeline.vad_rms", "pipeline.max_utterance_s", "pipeline.barge_in", "assistant.local_commands"],
  setRecog: ["pipeline.stt.prompt", "pipeline.llm.asr_note"],
  setModel: ["pipeline.llm.system_prompt", "pipeline.llm.history_messages"],
  setNight: ["night.enabled", "night.start", "night.end", "night.volume", "night.day_volume", "night.alarm_volume", "night.follow_up_s", "night.ignore_wake", "night.quiet_notify"],
  setBudget: ["budget.enabled", "budget.daily_usd", "budget.monthly_usd"],
};

const fieldOf = (k) => (S.data ? S.data.fields.find((f) => f.key === k) : null);
const fmtNum = (v, m) => {
  if (v === null || v === undefined) return "—";
  const n = m && m.step && m.step < 0.01 ? Number(v).toFixed(3) : String(Math.round(v * 100) / 100);
  return n.replace(".", ",") + (m && m.unit ? " " + m.unit : "");
};

async function loadSettings() {
  try {
    S.data = await api("GET", "api/settings");
    renderSettings();
  } catch (e) {
    toast(e.message);
  }
  if (!$("tabModel").hidden) loadPromptExtras();
}

// Что код дописывает к промпту для основной связки (только чтение).
async function loadPromptExtras() {
  let d;
  try {
    d = await api("GET", "api/prompt");
  } catch (e) {
    return;
  }
  const box = $("promptExtras");
  box.hidden = false;
  const who = d.bundle ? $t("Основная связка «") + d.bundle + QR : $t("Основная связка");
  if (!d.uses_prompt) {
    $("peNote").textContent = who + $t(" не использует этот промпт: у неё свои правила.");
    $("peList").replaceChildren();
    return;
  }
  $("peNote").textContent =
    who + $t(". К промпту выше при каждом разговоре дописывается вот это. ") +
    $t("Отдельно модель получает описания инструментов: музыка, таймеры, громкость, поиск, умный дом.");
  $("peList").replaceChildren(
    ...(d.extras.length
      ? d.extras.map((x) => {
          const det = el("details", undefined, "pe");
          det.append(el("summary", $t(x.title)), el("p", x.text, "pe-text"));
          return det;
        })
      : [el("p", $t("Ничего: сейчас уходит только промпт выше."), "muted")])
  );
}

async function saveSetting(key, value) {
  S.busy = true;
  try {
    S.data = await api("POST", "api/settings", { [key]: value });
    toast(value === null ? $t("Как в dotvoice.toml") : $t("Сохранено"));
  } catch (e) {
    toast(e.message);
  }
  S.busy = false;
  renderSettings();
}

async function applySettings() {
  if (!confirm($t("Перезапустить колонку, чтобы применить настройки? Это займёт около 5 секунд, идущий разговор прервётся."))) return;
  try {
    await api("POST", "api/restart");
    toast($t("Перезапускаю…"));
    setTimeout(loadSettings, 7000);
  } catch (e) {
    toast(e.message);
  }
}

function control(f, m) {
  const save = (v) => saveSetting(f.key, v);
  if (f.kind === "bool") {
    const lab = el("label", undefined, "switch");
    const i = el("input");
    i.type = "checkbox";
    i.checked = !!f.value;
    i.setAttribute("aria-label", m.t);
    i.onchange = () => save(i.checked);
    lab.append(i, el("span"));
    return lab;
  }
  if (f.kind === "time") {
    // Текстом ЧЧ:ММ: у input type=time в браузере бывает 12-часовой формат.
    const i = el("input", undefined, "hm");
    i.type = "text";
    i.inputMode = "numeric";
    i.maxLength = 5;
    i.placeholder = "23:00";
    i.pattern = "([01]?[0-9]|2[0-3]):[0-5][0-9]";
    i.value = f.value || "";
    i.setAttribute("aria-label", m.t + $t(", ЧЧ:ММ"));
    i.onchange = () => {
      if (!i.checkValidity() || !i.value) return toast($t("Время в виде 23:00"));
      const [h, mi] = i.value.split(":");
      save(String(Number(h)).padStart(2, "0") + ":" + mi);
    };
    return i;
  }
  if (f.kind === "text") {
    const w = el("div", undefined, "set-text-ctl");
    const ta = el("textarea");
    ta.rows = m.area || 3;
    ta.maxLength = f.max || 1000;
    ta.value = f.value || "";
    ta.setAttribute("aria-label", m.t);
    const act = el("div", undefined, "actions");
    const ok = el("button", $t("Сохранить"));
    // Сохранять нечего, пока текст не изменён.
    ok.disabled = true;
    ta.oninput = () => (ok.disabled = ta.value === (f.value || ""));
    ok.onclick = () => save(ta.value);
    act.append(ok);
    if (m.prompt) {
      ta.placeholder = $t("Выключена. Пример: Исполнители: Карандаш, Земфира.");
      if (f.value) {
        const off = el("button", $t("Выключить"), "ghost");
        off.onclick = () => save("");
        act.append(off);
      }
    }
    w.append(ta, act);
    return w;
  }
  // Числа: ползунок или поле.
  const w = el("div", undefined, "set-num");
  const unset = f.value === null || f.value === undefined;
  const out = el("span", unset ? $t("не задано") : m.fmt ? m.fmt(f.value) : fmtNum(f.value, m), "val");
  const i = el("input");
  if (m.range && f.min !== null && f.max !== null) {
    i.type = "range";
    i.min = f.min;
    i.max = f.max;
    i.step = m.step || 1;
    i.oninput = () => {
      w.classList.remove("unset");
      out.textContent = m.fmt ? m.fmt(Number(i.value)) : fmtNum(Number(i.value), m);
    };
  } else {
    i.type = "number";
    i.min = f.min;
    i.max = f.max;
    i.step = m.step || "any";
    i.inputMode = "decimal";
  }
  // Не задано: ползунок в начале и бледный, пока его не тронут.
  i.value = unset ? (i.type === "range" ? f.min : "") : f.value;
  if (unset && i.type === "range") w.classList.add("unset");
  i.setAttribute("aria-label", m.t);
  i.onchange = () => i.value !== "" && save(Number(i.value));
  if (i.type === "number" && m.unit) {
    // Поле с единицей внутри, как «мин» на главной.
    const u = el("span", undefined, "unit-in");
    u.append(i, el("span", m.unit));
    w.append(u);
  } else w.append(i);
  if (i.type === "range") w.append(out);
  return w;
}

function settingRow(key) {
  const f = fieldOf(key);
  const m = META[key] || { t: key, s: "" };
  if (!f) return el("div");
  const r = el("div", undefined, "set-row" + (f.kind === "text" ? " wide" : f.kind === "bool" ? " bool" : ""));
  const t = el("div", undefined, "set-text");
  const title = el("div", m.t, "set-title");
  if (f.changed) {
    const ch = el("span", undefined, "set-chg");
    ch.append($t(" изменено · "));
    const rs = el("button", $t("сбросить"), "linkbtn");
    rs.title = $t("Как в dotvoice.toml: ") + (f.base === null || f.base === undefined ? $t("по умолчанию") : typeof f.base === "boolean" ? (f.base ? $t("да") : $t("нет")) : String(f.base).slice(0, 60));
    rs.onclick = () => saveSetting(key, null);
    ch.append(rs);
    title.append(ch);
  }
  t.append(title, el("div", m.s, "set-sub"));
  r.append(t, control(f, m));
  return r;
}

function renderSettings() {
  if (!S.data) return;
  // Одна кнопка «Применить» в верхней полосе на все страницы.
  const ap = $("tbApply");
  ap.hidden = !S.data.pending;
  ap.onclick = applySettings;
  ap.title = $t("Изменения сохранены и заработают после перезапуска колонки (около 5 секунд)");
  Object.entries(PAGES).forEach(([id, keys]) => {
    const box = $(id);
    if (!box) return;
    const card = el("section", undefined, "card rows");
    // Режим выключен (ночь, слежка за тратами) — остальные строки приглушены (но правятся).
    const sw = { setNight: "night.enabled", setBudget: "budget.enabled" }[id];
    const nf = sw ? fieldOf(sw) : null;
    const off = nf && !nf.value;
    keys.forEach((k, i) => {
      const row = settingRow(k);
      if (off && i > 0) row.classList.add("off");
      card.append(row);
    });
    box.replaceChildren(card);
  });
}
