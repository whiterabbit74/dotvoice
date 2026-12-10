"use strict";
// Веб-интерфейс dotvoice. Данные только через /api/* с токеном в заголовке.
// Текст с сервера вставляется через textContent, не innerHTML.
i18nPage();
const KEY = "dotvoice.token";
const $ = (id) => document.getElementById(id);
let token = (() => {
  const m = location.hash.match(/(?:^#|&)token=([^&]+)/);
  if (m) {
    const t = decodeURIComponent(m[1]).trim();
    if (t) {
      localStorage.setItem(KEY, t);
      history.replaceState(null, "", location.pathname + location.search);
      return t;
    }
  }
  return localStorage.getItem(KEY) || "";
})();
let timer = null;

function el(tag, text, cls) {
  const e = document.createElement(tag);
  if (text !== undefined) e.textContent = text;
  if (cls) e.className = cls;
  return e;
}

function toast(msg) {
  const t = $("toast");
  t.textContent = msg;
  t.hidden = false;
  clearTimeout(toast.h);
  toast.h = setTimeout(() => (t.hidden = true), 2500);
}

async function api(method, path, body) {
  const opt = { method, headers: { Authorization: "Bearer " + token } };
  if (body !== undefined) {
    opt.headers["Content-Type"] = "application/json";
    opt.body = JSON.stringify(body);
  }
  let r;
  try {
    r = await fetch(path, opt);
  } catch (e) {
    $("conn").className = "dot bad";
    throw new Error($t("нет связи с колонкой"));
  }
  $("conn").className = "dot ok";
  if (r.status === 401) {
    showLogin($t("Неверный токен"));
    throw new Error($t("неверный токен"));
  }
  const data = await r.json().catch(() => ({}));
  if (!r.ok) throw new Error(data.error || $t("ошибка ") + r.status);
  return data;
}

function renderMcp(list) {
  $("mcpOff").hidden = list.length > 0;
  $("mcpServers").replaceChildren(
    ...list.map((m) => {
      const wrap = el("div", undefined, "mcp-srv");
      const head = el("div", undefined, "status");
      const t = el("div");
      t.append(
        el("h2", m.name),
        el("p", m.ok ? $t("Подключён · инструментов: ") + m.tools : $t("Нет связи"), "muted"),
        el("p", m.url + " · " + m.mode, "hint")
      );
      if (m.error) t.append(el("p", m.error, "err"));
      head.append(el("span", undefined, "dot " + (m.ok ? "ok" : "bad")), t);
      wrap.append(head);
      const tools = m.tool_list || [];
      if (tools.length) {
        const d = el("details", undefined, "more");
        d.append(el("summary", $t("Список инструментов")));
        const ul = el("ul", undefined, "list");
        tools.forEach((x) => {
          const li = el("li");
          const c = el("div");
          c.append(el("div", x.name), el("div", x.description, "sub"));
          li.append(c);
          ul.append(li);
        });
        d.append(ul);
        wrap.append(d);
      }
      return wrap;
    })
  );
}

function showLogin(err) {
  stop();
  $("app").hidden = true;
  $("tabs").hidden = true;
  $("login").hidden = false;
  $("loginErr").hidden = !err;
  $("loginErr").textContent = err || "";
}

function showApp() {
  $("login").hidden = true;
  $("app").hidden = false;
  $("tabs").hidden = false;
  refresh();
  stop();
  timer = setInterval(() => document.hidden || refresh(), 5000);
}

function stop() {
  if (timer) clearInterval(timer);
  timer = null;
}

const fmtTime = (unix) => {
  const opts = { hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
  if (window.dvTz) opts.timeZone = window.dvTz;
  try {
    return new Date(unix * 1000).toLocaleTimeString(LOC, opts);
  } catch (e) {
    return new Date(unix * 1000).toLocaleTimeString(LOC, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  }
};

const fmtDateTime = (unix) => {
  const opts = { hourCycle: "h23" };
  if (window.dvTz) opts.timeZone = window.dvTz;
  try {
    return new Date(unix * 1000).toLocaleString(LOC, opts);
  } catch (e) {
    return new Date(unix * 1000).toLocaleString(LOC, { hourCycle: "h23" });
  }
};

// «сегодня», «завтра», «в пн» — день срабатывания в поясе колонки.
function alarmDay(unix) {
  const tz = window.dvTz ? { timeZone: window.dvTz } : {};
  const fmt = (d, o) => {
    try {
      return new Date(d * 1000).toLocaleDateString(o.loc, { ...o.opt, ...tz });
    } catch (e) {
      return new Date(d * 1000).toLocaleDateString(o.loc, o.opt);
    }
  };
  const day = (d) => fmt(d, { loc: "en-CA", opt: {} });
  const now = Date.now() / 1000;
  if (day(unix) === day(now)) return $t("сегодня");
  if (day(unix) === day(now + 86400)) return $t("завтра");
  return $t("в ") + fmt(unix, { loc: LOC, opt: { weekday: "short" } });
}

// «сегодня в 07:30», «в пн в 07:30».
const alarmWhen = (unix) => alarmDay(unix) + $t(" в ") + fmtTime(unix);

function left(unix) {
  const s = Math.max(0, Math.round(unix - Date.now() / 1000));
  if (s < 60) return s + $t(" с");
  if (s < 3600) return Math.floor(s / 60) + $t(" мин ") + (s % 60) + $t(" с");
  return Math.floor(s / 3600) + $t(" ч ") + Math.floor((s % 3600) / 60) + $t(" мин");
}

// Деньги одинаково везде: доллары и центы ($1.23, $0.05, $0.00); до 4 знаков
// только когда иначе вышло бы $0.00 ($0.0042).
const money = (v) => {
  v = Number(v || 0);
  if (v <= 0 || v >= 0.005) return "$" + v.toFixed(2);
  return v < 0.0001 ? "<$0.0001" : "$" + v.toFixed(4);
};
const usd = money;
const plural = (n, f) => {
  if (LANG !== "ru") return f[Math.abs(n) === 1 ? 0 : 2];
  const a = Math.abs(n) % 100, b = a % 10;
  return f[a > 10 && a < 20 ? 2 : b === 1 ? 0 : b >= 2 && b <= 4 ? 1 : 2];
};

function render(s) {
  if (s.clock && typeof renderClock === "function") renderClock(s.clock);
  if (typeof renderHealth === "function") renderHealth(s.health);
  const on = s.mode === "on";
  $("mode").checked = on;
  $("modeText").textContent = on
    ? $t("Включён: отвечает на слово активации и кнопку.")
    : $t("Выключен: колонка работает как обычный EchoMuse и Home Assistant.");

  const sel = $("engine");
  const e = s.engine || {};
  const opts = ["auto"].concat(e.available || []);
  if (document.activeElement !== sel) {
    sel.replaceChildren(
      ...opts.map((k) => {
        const o = el("option", k === "auto" ? $t("Авто: основная, при сбое запасная") : engineName(k));
        o.value = k;
        return o;
      })
    );
    sel.value = e.engine || "auto";
  }
  if (typeof renderVoiceStatus === "function") renderVoiceStatus(s.bundles || {});

  const ul = $("timers");
  const all = s.timers || [];
  const items = all.filter((t) => t.kind !== "alarm");
  ul.replaceChildren(
    ...(items.length
      ? items.map((t) => {
          const li = el("li");
          const box = el("div");
          box.append(el("div", $t("Таймер") + (t.label ? " " + quo(t.label) : "")));
          box.append(el("div", $t("в ") + fmtTime(t.due) + $t(", через ") + left(t.due), "sub"));
          const b = el("button", $t("Отменить"), "small");
          b.onclick = () => act(() => api("DELETE", "api/timers/" + t.id), $t("Отменено"));
          li.append(box, b);
          return li;
        })
      : [el("li", $t("Нет таймеров"), "sub")])
  );
  // Будильники — на своей странице; здесь только ближайший.
  const alOn = all.filter((t) => t.kind === "alarm" && t.enabled !== false).sort((a, b) => a.due - b.due);
  const nAll = all.filter((t) => t.kind === "alarm").length;
  if (alOn.length) {
    const a = alOn[0];
    const more = alOn.length > 1 ? $t(" · ещё ") + (alOn.length - 1) : "";
    $("alarmsNext").textContent =
      $t("Ближайший ") + alarmWhen(a.due) + (a.label ? " — " + a.label : "") + more;
  } else {
    $("alarmsNext").textContent = nAll ? $t("Все выключены") : $t("Нет будильников. Нажмите, чтобы добавить");
  }
  $("clearTimers").hidden = items.length < 2;

  const sp = s.spend || {};
  const lim = s.budget || {};
  const box = $("spend");
  box.replaceChildren();
  const grid = el("div", undefined, "sp-now");
  box.append(grid);
  [[$t("Сегодня"), sp.day_usd, lim.daily_usd], [$t("Этот месяц"), sp.month_usd, lim.monthly_usd]].forEach(([n, v, l]) => {
    const c = el("div");
    c.append(el("span", n, "muted"), el("b", money(v)));
    if (lim.enabled) c.append(el("span", $t("из ") + money(l), "muted"));
    grid.append(c);
    if (lim.enabled && l > 0) {
      const bar = el("div", undefined, "bar");
      const p = Math.min(100, (100 * (v || 0)) / l);
      const i = el("i", undefined, p >= 100 ? "bad" : p >= 80 ? "warn" : "");
      i.style.width = p + "%";
      bar.append(i);
      c.append(bar);
    }
  });

  renderMcp(s.mcp || []);

  const er = s.errors || [];
  $("errors").replaceChildren(
    ...(er.length
      ? er.map((x) => {
          const li = el("li");
          const d = el("div");
          d.append(el("div", x.engine + ": " + x.message), el("div", fmtDateTime(x.at), "sub"));
          li.append(d);
          return li;
        })
      : [el("li", $t("Ошибок нет"), "sub")])
  );

  const st = s.settings || {};
  const dl = $("settings");
  dl.replaceChildren();
  const add = (k, v) => dl.append(el("dt", k), el("dd", v));
  add($t("Язык"), st.language || "—");
  add($t("Кнопка"), st.button || $t("как движок по умолчанию"));
  const w = Object.entries(st.wake || {});
  add($t("Слова"), w.length ? w.map(([a, b]) => a + " → " + b).join(", ") : $t("как движок по умолчанию"));
  const mcps = s.mcp || [];
  if (mcps.length) {
    add(
      "MCP",
      mcps
        .map((m) => m.name + (m.ok ? " (" + m.tools + $t(" инстр.)") : $t(" (ошибка: ") + (m.error || $t("нет связи")) + ")"))
        .join(", ")
    );
  }
}

const KIND = { radio: $t("Радио"), podcast: $t("Подкаст"), sound: $t("Звук для сна"), spotify: "Spotify", airplay: "AirPlay" };

function sleepLeft(until) {
  const m = Math.max(1, Math.round((until - Date.now() / 1000) / 60));
  return m >= 60 ? Math.floor(m / 60) + $t(" ч ") + (m % 60 ? (m % 60) + $t(" мин") : "") : m + $t(" мин");
}

function renderSleep(until, playing) {
  $("sleepLeft").textContent = until ? $t("выключу в ") + fmtTime(until) + $t(", через ") + sleepLeft(until) : $t("выключен");
  $("sleepOff").hidden = !until;
  // Таймер сна нужен, только когда что-то играет (или уже заведён).
  $("sleepBox").hidden = !playing && !until;
}

$("sleepBtns").onclick = (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  const minutes = Number(b.dataset.m);
  act(() => api("POST", "api/media", { action: "sleep", minutes }).then((r) => r.said && toast(r.said)));
};
let soundsFilled = false;

function buttons(box, names, onClick) {
  box.replaceChildren(
    ...names.map((n) => {
      const b = el("button", n);
      b.onclick = () => onClick(n);
      return b;
    })
  );
  box.hidden = !names.length;
}

function renderExtras(s) {
  const n = s.night || {};
  $("nightText").hidden = !n.enabled;
  $("nightText").textContent = $t("Ночной режим ") + n.start + "–" + n.end + (n.now ? $t(", сейчас ночь") : "");

  const m = s.media || {};
  const now = m.now;
  $("mediaStop").hidden = !now;
  $("nowKind").textContent = now ? $t("Играет · ") + (KIND[now.kind] || now.kind) : $t("Ничего не играет");
  // Spotify и AirPlay сами по себе не название: показываем трек вместо них.
  const trackAsTitle = now && now.track && (now.kind === "spotify" || now.kind === "airplay");
  const title = now ? (trackAsTitle ? now.track : now.title) : $t("Скажите «включи радио» или выберите ниже");
  const track = now && now.track && !trackAsTitle ? now.track : "";
  $("nowText").textContent = title;
  $("nowText").title = now ? title : "";
  $("nowTrack").textContent = track;
  $("nowTrack").title = track;
  $("nowTrack").hidden = !track;
  $("mediaCard").classList.toggle("playing", !!now);
  renderSleep(m.sleep_until, !!now);
  window.dvNow = now ? { title: now.title, label: track ? now.title + " · " + track : title, sleep: m.sleep_until } : null;
  if (typeof window.dvSetVol === "function") window.dvSetVol(s.volume);
  window.dvSleep = m.sleep_until || null;
  $("mediaCard").hidden = !m.enabled;
  $("radioCard").hidden = !m.enabled;
  const play = (action, name, minutes) =>
    act(() => api("POST", "api/media", { action, name, minutes }).then((r) => r.said && toast(r.said)));
  const radio = m.radio || [];
  const logos = m.radio_logos || {};
  // Быстрые станции плитками: играющая — первой и подсвечена.
  const playingName = now && now.kind === "radio" ? now.title : "";
  const favs = (m.radio_favorites || []).filter((n) => radio.includes(n));
  const top = [...new Set([playingName, ...favs, ...radio].filter(Boolean))].slice(0, Math.max(6, Math.min(favs.length + 1, 12)));
  $("radio").replaceChildren(
    ...top.map((n) => {
      const li = el("li", undefined, "st" + (n === playingName ? " on" : ""));
      const b = el("button", undefined, "st-play");
      b.type = "button";
      if (logos[n]) {
        const img = document.createElement("img");
        img.className = "st-logo";
        img.src = logos[n];
        img.alt = "";
        img.width = 32;
        img.height = 32;
        img.loading = "lazy";
        b.append(img);
      } else {
        b.innerHTML = '<span class="st-logo st-nologo"><svg class="i"><use href="#i-play"/></svg></span>';
      }
      const tx = el("span", undefined, "st-tx");
      tx.append(el("b", n));
      if (favs.includes(n)) tx.append(el("small", $t("★ избранное"), "st-favmark"));
      b.append(tx);
      b.onclick = () => play("radio", n);
      li.append(b);
      return li;
    })
  );
  $("radioAll").textContent = radio.length > top.length ? $t("Все ") + radio.length + " ›" : $t("Станции и поиск ›");
  buttons($("podcasts"), (m.podcasts || []).map((p) => "▶ " + p), (n) => play("podcast", n.slice(2)));
  $("soundsBox").hidden = !m.sounds_ok;
  if (!soundsFilled && m.sounds) {
    $("sound").replaceChildren(
      ...m.sounds.map((x) => {
        const o = el("option", $t(x.title));
        o.value = x.id;
        return o;
      })
    );
    $("soundMin").value = m.sleep_minutes || 60;
    soundsFilled = true;
  }
  $("soundPlay").onclick = () => play("sound", $("sound").value, Number($("soundMin").value) || undefined);

  const sc = s.scenes || [];
  $("scenesCard").hidden = !sc.length;
  buttons($("scenes"), sc, (name) =>
    act(() => api("POST", "api/scene", { name }).then((r) => r.said && toast(r.said)))
  );
  $("phoneCard").hidden = !s.find_phone;
}

async function refresh() {
  try {
    const s = await api("GET", "api/status");
    render(s);
    renderExtras(s);
  } catch (e) {
    if (!$("app").hidden) toast(e.message);
  }
}

async function act(fn, ok) {
  try {
    await fn();
    if (ok) toast(ok);
  } catch (e) {
    toast(e.message);
  }
  refresh();
}

$("loginForm").onsubmit = async (ev) => {
  ev.preventDefault();
  token = $("token").value.trim();
  try {
    await api("GET", "api/status");
    localStorage.setItem(KEY, token);
    $("token").value = "";
    showApp();
  } catch (e) {
    showLogin(e.message);
  }
};
$("logout").onclick = () => {
  localStorage.removeItem(KEY);
  token = "";
  showLogin();
};
$("mode").onchange = (ev) => act(() => api("POST", "api/mode", { mode: ev.target.checked ? "on" : "off" }));
$("engine").onchange = (ev) => act(() => api("POST", "api/engine", { engine: ev.target.value }), $t("Движок выбран"));
$("timerForm").onsubmit = (ev) => {
  ev.preventDefault();
  const secs = Math.round(Number($("tMin").value) * 60);
  act(() => api("POST", "api/timers", { seconds: secs, label: $("tLabel").value.trim() }), $t("Таймер поставлен"));
  ev.target.reset();
};
$("alarmsCard").onclick = () => showTab("alarms");
$("tPresets").onclick = (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  const m = Number(b.dataset.m);
  act(() => api("POST", "api/timers", { seconds: m * 60, label: "" }), $t("Таймер на ") + b.textContent);
};
$("clearTimers").onclick = () => confirm($t("Отменить все таймеры? Будильники останутся.")) && act(() => api("DELETE", "api/timers?kind=timer"), $t("Таймеры отменены"));
$("mediaStop").onclick = () => act(() => api("POST", "api/media", { action: "stop" }), $t("Выключено"));
$("radioAll").onclick = () => showTab("radio");
$("sysRestart").onclick = () =>
  confirm($t("Перезапустить dotvoice? Это около 5 секунд.")) &&
  act(() => api("POST", "api/restart"), $t("Перезапускаю…"));
$("mcpRefresh").onclick = async () => {
  const b = $("mcpRefresh");
  b.disabled = true;
  try {
    const r = await api("POST", "api/mcp/refresh");
    renderMcp(r.mcp || []);
    const n = (r.mcp || []).reduce((a, x) => a + (x.tools || 0), 0);
    toast(r.mcp && r.mcp.length ? $t("Инструментов: ") + n : $t("MCP выключен"));
  } catch (e) {
    toast(e.message);
  } finally {
    b.disabled = false;
  }
};
$("findPhone").onclick = () => act(() => api("POST", "api/find-phone", {}), $t("Пуш отправлен"));
document.addEventListener("visibilitychange", () => document.hidden || (token && refresh()));

document.addEventListener("DOMContentLoaded", () => (token ? showApp() : showLogin()));
