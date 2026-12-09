"use strict";
// Время, автосинхронизация NTP и выбор часового пояса колонки.
// Использует $, el, api, toast, refresh из app.js. Текст с сервера — только textContent.

const CLK = {
  data: null,
  deltaMs: 0,
  zones: null,
  zonesLoading: false,
  syncing: false,
  dirty: false,
  query: "",
  tickHandle: null,
};

// Популярные часовые пояса: IANA, русская подпись, доп. слова для поиска.
const POPULAR_TZ = [
  ["America/Los_Angeles", "Лос-Анджелес / Сан-Франциско", "калифорния pacific pt pst pdt san francisco california"],
  ["America/Denver", "Денвер", "mountain mt mst mdt"],
  ["America/Chicago", "Чикаго", "central ct cst cdt"],
  ["America/New_York", "Нью-Йорк / Майами", "eastern et est edt miami boston washington"],
  ["America/Toronto", "Торонто", "канада canada"],
  ["America/Vancouver", "Ванкувер", "канада canada"],
  ["America/Sao_Paulo", "Сан-Паулу", "бразилия brazil"],
  ["Europe/London", "Лондон", "великобритания uk gmt bst"],
  ["Europe/Lisbon", "Лиссабон", "португалия portugal"],
  ["Europe/Madrid", "Мадрид", "испания spain barcelona барселона"],
  ["Europe/Paris", "Париж", "франция france cet"],
  ["Europe/Berlin", "Берлин", "германия germany cet cest"],
  ["Europe/Amsterdam", "Амстердам", "нидерланды netherlands"],
  ["Europe/Warsaw", "Варшава", "польша poland"],
  ["Europe/Prague", "Прага", "чехия czech"],
  ["Europe/Belgrade", "Белград", "сербия serbia"],
  ["Europe/Kyiv", "Киев", "украина ukraine kiev"],
  ["Europe/Istanbul", "Стамбул", "турция turkey"],
  ["Asia/Jerusalem", "Тель-Авив / Иерусалим", "израиль israel tel aviv"],
  ["Europe/Moscow", "Москва / Санкт-Петербург", "россия мск спб питер russia msk spb"],
  ["Europe/Kaliningrad", "Калининград", "россия russia"],
  ["Europe/Samara", "Самара", "россия russia"],
  ["Asia/Tbilisi", "Тбилиси", "грузия georgia"],
  ["Asia/Yerevan", "Ереван", "армения armenia"],
  ["Asia/Baku", "Баку", "азербайджан azerbaijan"],
  ["Asia/Dubai", "Дубай", "оаэ uae"],
  ["Asia/Yekaterinburg", "Екатеринбург", "россия урал russia"],
  ["Asia/Tashkent", "Ташкент", "узбекистан uzbekistan"],
  ["Asia/Almaty", "Алматы / Астана", "казахстан kazakhstan astana"],
  ["Asia/Omsk", "Омск", "россия russia"],
  ["Asia/Novosibirsk", "Новосибирск", "россия сибирь russia"],
  ["Asia/Krasnoyarsk", "Красноярск", "россия russia"],
  ["Asia/Irkutsk", "Иркутск", "россия russia"],
  ["Asia/Bangkok", "Бангкок", "таиланд thailand"],
  ["Asia/Singapore", "Сингапур", "singapore"],
  ["Asia/Tokyo", "Токио", "япония japan"],
  ["Asia/Seoul", "Сеул", "корея korea"],
  ["Asia/Vladivostok", "Владивосток", "россия russia"],
  ["Australia/Sydney", "Сидней", "австралия australia"],
  ["Pacific/Auckland", "Окленд", "новая зеландия new zealand"],
  ["UTC", "UTC (всемирное время)", "gmt greenwich гринвич"],
];

const POPULAR_MAP = Object.fromEntries(POPULAR_TZ.map(([id, label, kw]) => [id, { label, kw }]));

const REGION_RU = {
  America: "Америка",
  Europe: "Европа",
  Asia: "Азия",
  Australia: "Австралия",
  Pacific: "Тихий океан",
  Atlantic: "Атлантика",
  Africa: "Африка",
  Indian: "Индийский океан",
  Antarctica: "Антарктика",
  Arctic: "Арктика",
};

const _offsetCache = {};
function tzOffset(tz) {
  if (_offsetCache[tz]) return _offsetCache[tz];
  try {
    const parts = new Intl.DateTimeFormat("en-US", {
      timeZone: tz,
      timeZoneName: "shortOffset",
    }).formatToParts(new Date());
    const raw = (parts.find((p) => p.type === "timeZoneName") || {}).value || "";
    const out = raw === "GMT" ? "UTC+0" : raw.replace("GMT", "UTC").replace("-", "−");
    _offsetCache[tz] = out;
    return out;
  } catch (e) {
    return "";
  }
}

function tzDisplay(tz) {
  const off = tzOffset(tz);
  const pop = POPULAR_MAP[tz];
  if (pop) return pop.label + (off ? " (" + off + ")" : "") + " · " + tz;
  return tz.replace(/_/g, " ") + (off ? " (" + off + ")" : "");
}

function browserTimezone() {
  try {
    return Intl.DateTimeFormat().resolvedOptions().timeZone || "";
  } catch (e) {
    return "";
  }
}

function fmtRelAgo(unixSec) {
  if (!unixSec) return "";
  const nowSec = Math.floor((Date.now() + CLK.deltaMs) / 1000);
  const d = Math.max(0, nowSec - unixSec);
  if (d < 45) return "только что";
  if (d < 3600) return Math.round(d / 60) + " мин назад";
  if (d < 86400) return Math.round(d / 3600) + " ч назад";
  return Math.round(d / 86400) + " дн назад";
}

function fmtOffsetMs(ms) {
  if (ms === null || ms === undefined) return "";
  const abs = Math.abs(ms);
  if (abs < 1000) return "±" + (abs / 1000).toFixed(2).replace(".", ",") + " с";
  const sign = ms > 0 ? "+" : "−";
  return sign + (abs / 1000).toFixed(1).replace(".", ",") + " с";
}

function speakerNow() {
  return new Date(Date.now() + CLK.deltaMs);
}

function formatInTz(date, opts) {
  const tz = window.dvTz;
  try {
    return new Intl.DateTimeFormat("ru-RU", tz ? Object.assign({ timeZone: tz }, opts) : opts).format(date);
  } catch (e) {
    return new Intl.DateTimeFormat("ru-RU", opts).format(date);
  }
}

function tickSpeakerClock() {
  const c = CLK.data;
  if (!c) return;
  const now = speakerNow();
  const timeEl = $("clkTime");
  if (timeEl) {
    const hms = formatInTz(now, { hour: "2-digit", minute: "2-digit", second: "2-digit", hourCycle: "h23" });
    timeEl.textContent = hms;
    timeEl.dateTime = now.toISOString();
  }
  const dateEl = $("clkDate");
  if (dateEl) {
    const ds = formatInTz(now, { weekday: "long", day: "numeric", month: "long", year: "numeric" });
    dateEl.textContent = ds.charAt(0).toUpperCase() + ds.slice(1);
  }
  const chip = $("mainTzChip");
  if (chip && window.dvTz) {
    const hm = formatInTz(now, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
    chip.textContent = hm + " · " + (c.offset_label || window.dvTz);
    chip.title = "Часовой пояс колонки: " + window.dvTz + ". Нажмите, чтобы изменить.";
    chip.hidden = false;
  }
}

function ensureTick() {
  if (!CLK.tickHandle) {
    CLK.tickHandle = setInterval(() => {
      if (!document.hidden) tickSpeakerClock();
    }, 1000);
  }
}

function allZonesList() {
  if (CLK.zones && CLK.zones.length) return CLK.zones;
  if (typeof Intl !== "undefined" && typeof Intl.supportedValuesOf === "function") {
    try {
      const supported = Intl.supportedValuesOf("timeZone");
      if (supported && supported.length) return supported.includes("UTC") ? supported : [...supported, "UTC"];
    } catch (e) {}
  }
  return POPULAR_TZ.map(([id]) => id);
}

function populateTzSelect(keepValue) {
  const sel = $("tzSelect");
  if (!sel) return;
  const current = keepValue !== undefined ? keepValue : sel.value || (CLK.data && CLK.data.timezone) || "UTC";
  const q = CLK.query.trim().toLowerCase();
  const all = allZonesList();
  const popSet = new Set(POPULAR_TZ.map(([id]) => id));
  const match = (id) => {
    if (!q) return true;
    const pop = POPULAR_MAP[id];
    const off = tzOffset(id).toLowerCase();
    const hay = (id + " " + id.replace(/_/g, " ") + " " + (pop ? pop.label + " " + pop.kw : "") + " " + off + " " + off.replace("−", "-")).toLowerCase();
    return hay.includes(q);
  };

  sel.replaceChildren();
  const makeOpt = (id) => {
    const o = el("option", tzDisplay(id));
    o.value = id;
    return o;
  };

  let count = 0;
  const popMatches = POPULAR_TZ.map(([id]) => id).filter((id) => (all.includes(id) || id === current) && match(id));
  if (popMatches.length) {
    const g = el("optgroup");
    g.label = "Популярные";
    popMatches.forEach((id) => g.append(makeOpt(id)));
    sel.append(g);
    count += popMatches.length;
  }

  const byRegion = {};
  for (const id of all) {
    if (popSet.has(id) || !match(id)) continue;
    const slash = id.indexOf("/");
    const reg = slash > 0 ? REGION_RU[id.slice(0, slash)] || id.slice(0, slash) : "Другие";
    (byRegion[reg] = byRegion[reg] || []).push(id);
  }
  for (const reg of Object.keys(byRegion).sort((a, b) => a.localeCompare(b, "ru"))) {
    const g = el("optgroup");
    g.label = reg;
    byRegion[reg].forEach((id) => g.append(makeOpt(id)));
    sel.append(g);
    count += byRegion[reg].length;
  }

  // Если текущий пояс колонки не попал в список (редкая зона / алиас) и нет фильтра — добавим.
  if (current && !q && !Array.from(sel.options).some((o) => o.value === current)) {
    const g = el("optgroup");
    g.label = "Текущий";
    g.append(makeOpt(current));
    sel.prepend(g);
    count += 1;
  }

  if (count === 0) {
    const o = el("option", "Ничего не найдено");
    o.value = "";
    o.disabled = true;
    sel.append(o);
    $("tzSave").disabled = true;
    return;
  }
  $("tzSave").disabled = false;

  if (current && Array.from(sel.options).some((o) => o.value === current)) {
    sel.value = current;
  } else if (sel.options.length) {
    sel.selectedIndex = 0;
  }
}

async function loadTimezones() {
  if (CLK.zones || CLK.zonesLoading) return;
  CLK.zonesLoading = true;
  try {
    const d = await api("GET", "api/timezones");
    if (Array.isArray(d.timezones) && d.timezones.length) {
      CLK.zones = d.timezones;
      const keep = CLK.dirty ? $("tzSelect").value : CLK.data && CLK.data.timezone;
      populateTzSelect(keep);
    }
  } catch (e) {
    // Останется встроенный список популярных + Intl.supportedValuesOf.
  } finally {
    CLK.zonesLoading = false;
  }
}

async function loadClockTab() {
  loadTimezones();
  loadPlace();
  try {
    const c = await api("GET", "api/clock");
    renderClock(c);
  } catch (e) {
    toast(e.message);
  }
}

function updateTzHints(c) {
  const tz = c.timezone || "";
  const off = c.offset_label || tzOffset(tz);
  const label = off ? tz + " (" + off + ")" : tz;

  const badge = $("clkTzBadge");
  if (badge) badge.textContent = label || "—";

  const spendChip = $("spendTzChip");
  if (spendChip && tz) {
    spendChip.textContent = label;
    spendChip.title = "Часовой пояс колонки. Нажмите, чтобы изменить.";
    spendChip.hidden = false;
  }

  const nightTz = $("nightTz");
  if (nightTz && tz) {
    nightTz.hidden = false;
    nightTz.replaceChildren("Расписание работает по поясу ", el("b", label), " · ");
    const btn = el("button", "изменить", "linkbtn");
    btn.type = "button";
    btn.onclick = () => openTimezonePicker();
    nightTz.append(btn);
  }

  const btz = browserTimezone();
  const note = $("tzBrowserNote");
  if (note) {
    if (btz && btz !== tz) {
      note.textContent = "В этом браузере выбран пояс " + btz + " — можно нажать «Как в браузере».";
      note.hidden = false;
    } else if (btz) {
      note.textContent = "Совпадает с часовым поясом этого браузера (" + btz + ").";
      note.hidden = false;
    } else {
      note.hidden = true;
    }
  }
}

function renderSyncMeta(c) {
  const meta = $("clkSyncMeta");
  if (!meta) return;
  const parts = [];
  if (c.synced) {
    parts.push("Синхронизировано");
    if (c.source) parts.push(c.source);
    if (c.last_sync_at) parts.push(fmtRelAgo(c.last_sync_at));
    if (c.offset_ms !== null && c.offset_ms !== undefined) {
      parts.push("точность " + fmtOffsetMs(c.offset_ms));
    }
  } else if (c.auto_sync) {
    parts.push("Ожидает синхронизации по NTP (при старте и каждый час)");
  } else {
    parts.push("Автосинхронизация выключена");
  }
  if (c.error) {
    meta.textContent = parts.join(" · ") + " — " + c.error;
    meta.classList.add("err");
  } else {
    meta.textContent = parts.join(" · ");
    meta.classList.remove("err");
  }
}

function renderClock(c) {
  if (!c) return;
  const prevTz = window.dvTz;
  CLK.data = c;
  if (typeof c.unix_ms === "number") {
    CLK.deltaMs = c.unix_ms - Date.now();
  }
  if (c.timezone) {
    window.dvTz = c.timezone;
  }
  ensureTick();
  tickSpeakerClock();
  updateTzHints(c);
  renderSyncMeta(c);

  const auto = $("clkAuto");
  if (auto && document.activeElement !== auto) {
    auto.checked = !!c.auto_sync;
  }

  const chg = $("tzChg");
  if (chg) {
    chg.hidden = !c.timezone_changed;
    const rs = $("tzReset");
    if (rs && c.base_timezone) rs.title = "Вернуть из dotvoice.toml: " + c.base_timezone;
  }

  const sel = $("tzSelect");
  if (sel && !CLK.dirty && document.activeElement !== sel && document.activeElement !== $("tzSearch")) {
    if (!sel.options.length || !Array.from(sel.options).some((o) => o.value === c.timezone)) {
      populateTzSelect(c.timezone);
    } else {
      sel.value = c.timezone;
    }
  }

  if (prevTz && prevTz !== window.dvTz) {
    if (typeof loadSpend === "function" && !$("tabSpend").hidden) loadSpend();
    if (typeof renderJournal === "function" && !$("tabJournal").hidden) renderJournal();
  }
}

function openTimezonePicker() {
  showTab("system");
  setTimeout(() => {
    const el = $("tzSelect");
    if (el) {
      el.scrollIntoView({ behavior: "smooth", block: "center" });
      el.focus();
    }
  }, 50);
}

async function applyTimezone(tz, msg) {
  const saveBtn = $("tzSave");
  const detBtn = $("tzDetect");
  if (saveBtn) saveBtn.disabled = true;
  if (detBtn) detBtn.disabled = true;
  try {
    const c = await api("POST", "api/clock", { timezone: tz });
    CLK.dirty = false;
    CLK.query = "";
    if ($("tzSearch")) $("tzSearch").value = "";
    populateTzSelect(c.timezone);
    renderClock(c);
    toast(msg || "Часовой пояс: " + c.timezone);
    refresh();
    if (typeof loadSpend === "function") loadSpend();
  } catch (e) {
    toast(e.message);
  } finally {
    if (saveBtn) saveBtn.disabled = false;
    if (detBtn) detBtn.disabled = false;
  }
}

document.addEventListener("DOMContentLoaded", () => {
  populateTzSelect("UTC");

  const auto = $("clkAuto");
  if (auto) {
    auto.onchange = async () => {
      const on = auto.checked;
      try {
        const c = await api("POST", "api/clock", { auto_sync: on });
        renderClock(c);
        toast(on ? "Автосинхронизация включена" : "Автосинхронизация выключена");
      } catch (e) {
        auto.checked = !on;
        toast(e.message);
      }
    };
  }

  const syncBtn = $("clkSyncBtn");
  if (syncBtn) {
    syncBtn.onclick = async () => {
      if (CLK.syncing) return;
      CLK.syncing = true;
      syncBtn.disabled = true;
      const old = syncBtn.textContent;
      syncBtn.textContent = "Синхронизирую…";
      try {
        const c = await api("POST", "api/clock/sync");
        renderClock(c);
        if (c.error) {
          toast(c.error);
        } else if (c.stepped) {
          toast("Часы переведены (" + fmtOffsetMs(c.last_step_ms) + ")");
        } else {
          toast("Время точно" + (c.source ? " · " + c.source : ""));
        }
      } catch (e) {
        toast(e.message);
        loadClockTab();
      } finally {
        CLK.syncing = false;
        syncBtn.disabled = false;
        syncBtn.textContent = old;
      }
    };
  }

  const search = $("tzSearch");
  if (search) {
    search.oninput = () => {
      CLK.query = search.value;
      CLK.dirty = true;
      populateTzSelect($("tzSelect").value);
    };
  }

  const sel = $("tzSelect");
  if (sel) {
    sel.onchange = () => {
      CLK.dirty = true;
    };
  }

  const form = $("tzForm");
  if (form) {
    form.onsubmit = (ev) => {
      ev.preventDefault();
      const val = $("tzSelect").value;
      if (!val) return toast("Выберите часовой пояс");
      applyTimezone(val);
    };
  }

  const det = $("tzDetect");
  if (det) {
    det.onclick = () => {
      const btz = browserTimezone();
      if (!btz) return toast("Браузер не сообщил часовой пояс");
      applyTimezone(btz, "Часовой пояс как в браузере: " + btz);
    };
  }

  const reset = $("tzReset");
  if (reset) {
    reset.onclick = () => applyTimezone(null, "Часовой пояс из dotvoice.toml");
  }

  const mainChip = $("mainTzChip");
  if (mainChip) mainChip.onclick = openTimezonePicker;

  const spendChip = $("spendTzChip");
  if (spendChip) spendChip.onclick = openTimezonePicker;
});

// ---------- место колонки ----------

function renderPlace(d) {
  const now = $("placeNow");
  const loc = d && d.location;
  if (now) {
    if (!loc) now.textContent = "Не выбрано: модель будет спрашивать город.";
    else if (d.source === "toml") now.textContent = "Координаты из dotvoice.toml: " + loc.name;
    else now.textContent = loc.name + (loc.timezone ? " · " + loc.timezone : "");
  }
  const chg = $("placeChg");
  if (chg) chg.hidden = !(d && d.source === "saved");
}

async function loadPlace() {
  try {
    renderPlace(await api("GET", "api/location"));
  } catch (e) {
    toast(e.message);
  }
}

async function savePlace(loc, msg) {
  try {
    const d = await api("POST", "api/location", loc);
    renderPlace(d);
    const list = $("placeResults");
    if (list) {
      list.hidden = true;
      list.replaceChildren();
    }
    if ($("placeSearch")) $("placeSearch").value = "";
    toast(msg);
    loadClockTab();
    if (typeof refresh === "function") refresh();
  } catch (e) {
    toast(e.message);
  }
}

async function findPlace() {
  const q = ($("placeSearch").value || "").trim();
  const list = $("placeResults");
  if (q.length < 2) return toast("Введите название города");
  const btn = $("placeFind");
  btn.disabled = true;
  try {
    const d = await api("GET", "api/location/search?q=" + encodeURIComponent(q));
    const res = d.results || [];
    list.replaceChildren();
    if (!res.length) {
      list.append(el("li", "Ничего не найдено", "sub"));
    }
    for (const r of res) {
      const li = el("li");
      const txt = el("div");
      txt.append(el("div", r.name));
      txt.append(el("div", r.latitude.toFixed(3) + ", " + r.longitude.toFixed(3) + (r.timezone ? " · " + r.timezone : ""), "sub"));
      const b = el("button", "Выбрать", "secondary");
      b.type = "button";
      b.onclick = () => savePlace(r, "Место колонки: " + r.name);
      li.append(txt, b);
      list.append(li);
    }
    list.hidden = false;
  } catch (e) {
    toast(e.message);
  } finally {
    btn.disabled = false;
  }
}

document.addEventListener("DOMContentLoaded", () => {
  const form = $("placeForm");
  if (form) {
    form.onsubmit = (ev) => {
      ev.preventDefault();
      findPlace();
    };
  }
  const reset = $("placeReset");
  if (reset) reset.onclick = () => savePlace(null, "Место сброшено");
});
