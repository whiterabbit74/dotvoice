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
  ["America/Los_Angeles", $t("Лос-Анджелес / Сан-Франциско"), "калифорния pacific pt pst pdt san francisco california"],
  ["America/Denver", $t("Денвер"), "mountain mt mst mdt"],
  ["America/Chicago", $t("Чикаго"), "central ct cst cdt"],
  ["America/New_York", $t("Нью-Йорк / Майами"), "eastern et est edt miami boston washington"],
  ["America/Toronto", $t("Торонто"), "канада canada"],
  ["America/Vancouver", $t("Ванкувер"), "канада canada"],
  ["America/Sao_Paulo", $t("Сан-Паулу"), "бразилия brazil"],
  ["Europe/London", $t("Лондон"), "великобритания uk gmt bst"],
  ["Europe/Lisbon", $t("Лиссабон"), "португалия portugal"],
  ["Europe/Madrid", $t("Мадрид"), "испания spain barcelona барселона"],
  ["Europe/Paris", $t("Париж"), "франция france cet"],
  ["Europe/Berlin", $t("Берлин"), "германия germany cet cest"],
  ["Europe/Amsterdam", $t("Амстердам"), "нидерланды netherlands"],
  ["Europe/Warsaw", $t("Варшава"), "польша poland"],
  ["Europe/Prague", $t("Прага"), "чехия czech"],
  ["Europe/Belgrade", $t("Белград"), "сербия serbia"],
  ["Europe/Kyiv", $t("Киев"), "украина ukraine kiev"],
  ["Europe/Istanbul", $t("Стамбул"), "турция turkey"],
  ["Asia/Jerusalem", $t("Тель-Авив / Иерусалим"), "израиль israel tel aviv"],
  ["Europe/Moscow", $t("Москва / Санкт-Петербург"), "россия мск спб питер russia msk spb"],
  ["Europe/Kaliningrad", $t("Калининград"), "россия russia"],
  ["Europe/Samara", $t("Самара"), "россия russia"],
  ["Asia/Tbilisi", $t("Тбилиси"), "грузия georgia"],
  ["Asia/Yerevan", $t("Ереван"), "армения armenia"],
  ["Asia/Baku", $t("Баку"), "азербайджан azerbaijan"],
  ["Asia/Dubai", $t("Дубай"), "оаэ uae"],
  ["Asia/Yekaterinburg", $t("Екатеринбург"), "россия урал russia"],
  ["Asia/Tashkent", $t("Ташкент"), "узбекистан uzbekistan"],
  ["Asia/Almaty", $t("Алматы / Астана"), "казахстан kazakhstan astana"],
  ["Asia/Omsk", $t("Омск"), "россия russia"],
  ["Asia/Novosibirsk", $t("Новосибирск"), "россия сибирь russia"],
  ["Asia/Krasnoyarsk", $t("Красноярск"), "россия russia"],
  ["Asia/Irkutsk", $t("Иркутск"), "россия russia"],
  ["Asia/Bangkok", $t("Бангкок"), "таиланд thailand"],
  ["Asia/Singapore", $t("Сингапур"), "singapore"],
  ["Asia/Tokyo", $t("Токио"), "япония japan"],
  ["Asia/Seoul", $t("Сеул"), "корея korea"],
  ["Asia/Vladivostok", $t("Владивосток"), "россия russia"],
  ["Australia/Sydney", $t("Сидней"), "австралия australia"],
  ["Pacific/Auckland", $t("Окленд"), "новая зеландия new zealand"],
  ["UTC", $t("UTC (всемирное время)"), "gmt greenwich гринвич"],
];

const POPULAR_MAP = Object.fromEntries(POPULAR_TZ.map(([id, label, kw]) => [id, { label, kw }]));

const REGION_RU = {
  America: $t("Америка"),
  Europe: $t("Европа"),
  Asia: $t("Азия"),
  Australia: $t("Австралия"),
  Pacific: $t("Тихий океан"),
  Atlantic: $t("Атлантика"),
  Africa: $t("Африка"),
  Indian: $t("Индийский океан"),
  Antarctica: $t("Антарктика"),
  Arctic: $t("Арктика"),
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
  if (d < 45) return $t("только что");
  if (d < 3600) return Math.round(d / 60) + $t(" мин назад");
  if (d < 86400) return Math.round(d / 3600) + $t(" ч назад");
  return Math.round(d / 86400) + $t(" дн назад");
}

function fmtOffsetMs(ms) {
  if (ms === null || ms === undefined) return "";
  const abs = Math.abs(ms);
  if (abs < 1000) return "±" + (abs / 1000).toFixed(2).replace(".", ",") + $t(" с");
  const sign = ms > 0 ? "+" : "−";
  return sign + (abs / 1000).toFixed(1).replace(".", ",") + $t(" с");
}

function speakerNow() {
  return new Date(Date.now() + CLK.deltaMs);
}

function formatInTz(date, opts) {
  const tz = window.dvTz;
  try {
    return new Intl.DateTimeFormat(LOC, tz ? Object.assign({ timeZone: tz }, opts) : opts).format(date);
  } catch (e) {
    return new Intl.DateTimeFormat(LOC, opts).format(date);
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
    chip.title = $t("Часовой пояс колонки: ") + window.dvTz + $t(". Нажмите, чтобы изменить.");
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
    g.label = $t("Популярные");
    popMatches.forEach((id) => g.append(makeOpt(id)));
    sel.append(g);
    count += popMatches.length;
  }

  const byRegion = {};
  for (const id of all) {
    if (popSet.has(id) || !match(id)) continue;
    const slash = id.indexOf("/");
    const reg = slash > 0 ? REGION_RU[id.slice(0, slash)] || id.slice(0, slash) : $t("Другие");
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
    g.label = $t("Текущий");
    g.append(makeOpt(current));
    sel.prepend(g);
    count += 1;
  }

  if (count === 0) {
    const o = el("option", $t("Ничего не найдено"));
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
    spendChip.title = $t("Часовой пояс колонки. Нажмите, чтобы изменить.");
    spendChip.hidden = false;
  }

  const nightTz = $("nightTz");
  if (nightTz && tz) {
    nightTz.hidden = false;
    nightTz.replaceChildren($t("Расписание работает по поясу "), el("b", label), " · ");
    const btn = el("button", $t("изменить"), "linkbtn");
    btn.type = "button";
    btn.onclick = () => openTimezonePicker();
    nightTz.append(btn);
  }

  const btz = browserTimezone();
  const note = $("tzBrowserNote");
  if (note) {
    if (btz && btz !== tz) {
      note.textContent = $t("В этом браузере выбран пояс ") + btz + $t(" — можно нажать «Как в браузере».");
      note.hidden = false;
    } else if (btz) {
      note.textContent = $t("Совпадает с часовым поясом этого браузера (") + btz + ").";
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
    parts.push($t("Синхронизировано"));
    if (c.source) parts.push(c.source);
    if (c.last_sync_at) parts.push(fmtRelAgo(c.last_sync_at));
    if (c.offset_ms !== null && c.offset_ms !== undefined) {
      parts.push($t("точность ") + fmtOffsetMs(c.offset_ms));
    }
  } else if (c.auto_sync) {
    parts.push($t("Ожидает синхронизации по NTP (при старте и каждый час)"));
  } else {
    parts.push($t("Автосинхронизация выключена"));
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
    if (rs && c.base_timezone) rs.title = $t("Вернуть из dotvoice.toml: ") + c.base_timezone;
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
    toast(msg || $t("Часовой пояс: ") + c.timezone);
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
        toast(on ? $t("Автосинхронизация включена") : $t("Автосинхронизация выключена"));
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
      syncBtn.textContent = $t("Синхронизирую…");
      try {
        const c = await api("POST", "api/clock/sync");
        renderClock(c);
        if (c.error) {
          toast(c.error);
        } else if (c.stepped) {
          toast($t("Часы переведены (") + fmtOffsetMs(c.last_step_ms) + ")");
        } else {
          toast($t("Время точно") + (c.source ? " · " + c.source : ""));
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
      if (!val) return toast($t("Выберите часовой пояс"));
      applyTimezone(val);
    };
  }

  const det = $("tzDetect");
  if (det) {
    det.onclick = () => {
      const btz = browserTimezone();
      if (!btz) return toast($t("Браузер не сообщил часовой пояс"));
      applyTimezone(btz, $t("Часовой пояс как в браузере: ") + btz);
    };
  }

  const reset = $("tzReset");
  if (reset) {
    reset.onclick = () => applyTimezone(null, $t("Часовой пояс из dotvoice.toml"));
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
    if (!loc) now.textContent = $t("Не выбрано: модель будет спрашивать город.");
    else if (d.source === "toml") now.textContent = $t("Координаты из dotvoice.toml: ") + loc.name;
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
  if (q.length < 2) return toast($t("Введите название города"));
  const btn = $("placeFind");
  btn.disabled = true;
  try {
    const d = await api("GET", "api/location/search?q=" + encodeURIComponent(q));
    const res = d.results || [];
    list.replaceChildren();
    if (!res.length) {
      list.append(el("li", $t("Ничего не найдено"), "sub"));
    }
    for (const r of res) {
      const li = el("li");
      const txt = el("div");
      txt.append(el("div", r.name));
      txt.append(el("div", r.latitude.toFixed(3) + ", " + r.longitude.toFixed(3) + (r.timezone ? " · " + r.timezone : ""), "sub"));
      const b = el("button", $t("Выбрать"), "secondary");
      b.type = "button";
      b.onclick = () => savePlace(r, $t("Место колонки: ") + r.name);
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
  if (reset) reset.onclick = () => savePlace(null, $t("Место сброшено"));
});
