"use strict";
// Траты по сервисам и моделям (карточка «Траты» на главной).
// Использует $, el, api, toast из app.js. Текст с сервера — только textContent.
const SP = { period: "7d" };

const SP_KIND = {
  stt: [$t("Распознавание"), "#ff9f0a"],
  llm: [$t("Модель"), "#0a84ff"],
  tts: [$t("Голос"), "#bf5af2"],
  realtime: ["OpenAI Realtime", "#30b0c7"],
  gemini_live: ["Gemini Live", "#32d74b"],
  search: [$t("Поиск"), "#8e8e93"],
  other: [$t("Прочее"), "#636366"],
};
const SP_SERVICE = { openai: "OpenAI", elevenlabs: "ElevenLabs", openrouter: "OpenRouter", anthropic: "Anthropic", google: "Google" };

const num = (v, d = 1) => v.toLocaleString(LOC, { maximumFractionDigits: d });
const thousands = (v) => (v >= 1000 ? num(v / 1000) + $t(" тыс.") : String(v));

function spVolume(l) {
  const p = [];
  if (l.secs) p.push(l.secs >= 90 ? num(l.secs / 60) + $t(" мин") : num(l.secs, 0) + $t(" с"));
  if (l.tok_in || l.tok_out) p.push(thousands(l.tok_in || 0) + $t(" ток. вх / ") + thousands(l.tok_out || 0) + $t(" вых"));
  if (l.chars) p.push(thousands(l.chars) + $t(" симв."));
  if (l.kind === "search") p.push(l.count + $t(" запр."));
  else if (l.count) p.push(l.count + $t(" раз"));
  return p.join(" · ");
}

async function loadSpend() {
  try {
    renderSpendReport(await api("GET", "api/spend?period=" + SP.period));
  } catch (e) {
    toast(e.message);
  }
}

function renderSpendReport(d) {
  const r = d.report || { lines: [], days: [], hours: [], total_usd: 0 };
  const total = Math.max(0, r.total_usd || 0);
  const dm = (d) =>
    LANG === "ru" ? d.slice(5).split("-").reverse().join(".") : new Date(d + "T12:00").toLocaleDateString(LOC, { month: "short", day: "numeric" });
  const isToday = SP.period === "today" || (r.from && r.from === r.to);
  const hours = Array.isArray(r.hours) ? r.hours : [];
  $("spTotal").textContent =
    money(total) + (r.from === r.to ? $t(" за сегодня") : $t(" за ") + dm(r.from) + " – " + dm(r.to));
  if ($("spHeading")) {
    $("spHeading").textContent = isToday ? $t("По часам и сервисам") : $t("По дням и сервисам");
  }

  // Столбики по часам (для «Сегодня» показываем всегда 00..23) или по дням.
  const days = $("spDays");
  days.replaceChildren();
  days.classList.toggle("hourly", isToday);
  days.classList.remove("dense");
  if (isToday) {
    const have = Object.fromEntries(hours.map((x) => [x.hour, x]));
    const nowH = typeof r.now_hour === "number" ? r.now_hour : null;
    const all = Array.from({ length: 24 }, (_, h) => have[h] || { hour: h, usd: 0, by_kind: {} });
    days.hidden = false;
    days.setAttribute("aria-label", $t("Траты по часам за сегодня"));
    const max = Math.max(...all.map((x) => x.usd), 1e-9);
    for (const slot of all) {
      const hh = String(slot.hour).padStart(2, "0");
      const nextHh = String((slot.hour + 1) % 24).padStart(2, "0");
      const cls = nowH === null ? "" : slot.hour === nowH ? "now" : slot.hour > nowH ? "fut" : "";
      const col = el("div", undefined, cls || undefined);
      const parts = Object.entries(slot.by_kind)
        .sort((a, b) => b[1] - a[1])
        .map(([k, v]) => (SP_KIND[k] || SP_KIND.other)[0] + " " + money(v));
      col.title = hh + ":00–" + nextHh + ":00: " + money(slot.usd) + (parts.length ? " (" + parts.join(", ") + ")" : "");
      for (const [k, v] of Object.entries(slot.by_kind)) {
        const i = el("i");
        i.style.height = (100 * v) / max + "%";
        i.style.background = (SP_KIND[k] || SP_KIND.other)[1];
        col.append(i);
      }
      col.append(el("b", hh));
      days.append(col);
    }
  } else {
    // Сервер присылает только дни с тратами: дополняем пустыми весь период.
    const have = Object.fromEntries((r.days || []).map((x) => [x.day, x]));
    const all = [];
    if (r.from && r.to) {
      for (let t = new Date(r.from + "T12:00:00"); t <= new Date(r.to + "T12:00:00") && all.length < 62; t.setDate(t.getDate() + 1)) {
        const k = t.getFullYear() + "-" + String(t.getMonth() + 1).padStart(2, "0") + "-" + String(t.getDate()).padStart(2, "0");
        all.push(have[k] || { day: k, usd: 0, by_kind: {} });
      }
    } else all.push(...(r.days || []));
    // Пустой график ничего не говорит: при нуле остаётся только строка «трат нет».
    days.hidden = all.length < 2 || !(total > 0);
    // Месяц: подписи каждого пятого дня, иначе цифры налезают друг на друга.
    days.classList.toggle("dense", all.length > 14);
    days.setAttribute("aria-label", $t("Траты по дням"));
    const max = Math.max(...all.map((x) => x.usd), 1e-9);
    for (const day of all) {
      const col = el("div");
      col.title = day.day + ": " + money(day.usd);
      for (const [k, v] of Object.entries(day.by_kind)) {
        const i = el("i");
        i.style.height = (100 * v) / max + "%";
        i.style.background = (SP_KIND[k] || SP_KIND.other)[1];
        col.append(i);
      }
      col.append(el("b", day.day.slice(8)));
      days.append(col);
    }
  }

  // Легенда: доля каждого вида.
  const kinds = {};
  r.lines.forEach((l) => (kinds[l.kind] = (kinds[l.kind] || 0) + l.usd));
  $("spLegend").replaceChildren(
    ...Object.entries(kinds)
      .sort((a, b) => b[1] - a[1])
      .map(([k, v]) => {
        const [name, c] = SP_KIND[k] || SP_KIND.other;
        const s = el("span", name + " " + (r.total_usd > 0 ? Math.round((100 * v) / r.total_usd) : 0) + "%");
        s.style.setProperty("--c", c);
        return s;
      })
  );

  // Таблица: сервис, под ним модели.
  const t = $("spTable");
  t.replaceChildren();
  const by = {};
  r.lines.forEach((l) => (by[l.service] = by[l.service] || []).push(l));
  const top = Math.max(...r.lines.map((l) => l.usd), 1e-9);
  Object.entries(by)
    .sort((a, b) => b[1].reduce((s, l) => s + l.usd, 0) - a[1].reduce((s, l) => s + l.usd, 0))
    .forEach(([svc, lines]) => {
      const g = el("tr", undefined, "g");
      g.append(el("td", SP_SERVICE[svc] || svc), el("td", money(lines.reduce((s, l) => s + l.usd, 0)), "n"));
      t.append(g);
      for (const l of lines) {
        const [name, c] = SP_KIND[l.kind] || SP_KIND.other;
        const tr = el("tr");
        const a = el("td");
        a.append(el("div", l.model + " · " + name.toLowerCase()), el("div", spVolume(l), "sub"));
        const bar = el("div", undefined, "mb");
        bar.style.setProperty("--c", c);
        bar.style.width = Math.max(2, (100 * l.usd) / top) + "%";
        a.append(bar);
        tr.append(a, el("td", money(l.usd), "n"));
        t.append(tr);
      }
    });
  const tz = d.timezone || window.dvTz || "";
  if ($("spendTzChip") && tz && !$("spendTzChip").textContent) {
    $("spendTzChip").textContent = tz;
    $("spendTzChip").hidden = false;
  }
  const tzNote = isToday && tz ? $t(" Часовой пояс: ") + tz + "." : "";
  $("spNote").textContent =
    (r.lines.length
      ? isToday && !hours.length
        ? $t("Почасовая разбивка пишется после обновления — новые запросы появятся на графике по часам.")
        : $t("OpenRouter — сумма из ответа провайдера, остальные сервисы — оценка по ценам из настроек.")
      : isToday
        ? $t("За сегодня трат пока нет — столбцы появятся по часам после первых запросов.")
        : $t("За этот период трат нет.")) + tzNote;
}

document.querySelectorAll("#spPeriod button").forEach(
  (b) =>
    (b.onclick = () => {
      SP.period = b.dataset.p;
      document.querySelectorAll("#spPeriod button").forEach((x) => (x.className = x === b ? "on" : ""));
      loadSpend();
    })
);
