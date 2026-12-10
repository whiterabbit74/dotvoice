"use strict";
// Страница «Ресурсы»: что сейчас с колонкой, история и необычное.
// Использует $, el, api, toast, fmtTime, fmtDateTime из app.js. Текст с сервера — только textContent.

const RES = { range: "24h", timer: null, data: null };
// Столбцы точки (порядок как в src/sysmon.rs COLS).
const RC = { t: 0, cpu: 1, cpu_max: 2, pcpu: 3, pcpu_max: 4, rss: 5, avail: 6, temp: 7, rx: 8, tx: 9, disk: 10, load: 11 };

const resMb = (kb) => (kb >= 10240 ? Math.round(kb / 1024) : Math.round(kb / 102.4) / 10).toLocaleString(LOC) + $t(" МБ");
const resGb = (mb) => (mb >= 1024 ? (mb / 1024).toLocaleString(LOC, { maximumFractionDigits: 1 }) + $t(" ГБ") : Math.round(mb) + $t(" МБ"));
function resRate(b) {
  if (b == null) return "—";
  if (b < 1024) return Math.round(b) + $t(" Б/с");
  if (b < 1048576) return (b / 1024).toLocaleString(LOC, { maximumFractionDigits: b < 10240 ? 1 : 0 }) + $t(" КБ/с");
  return (b / 1048576).toLocaleString(LOC, { maximumFractionDigits: 1 }) + $t(" МБ/с");
}
function resDur(s) {
  if (s == null) return "—";
  const d = Math.floor(s / 86400), h = Math.floor((s % 86400) / 3600), m = Math.floor((s % 3600) / 60);
  if (d) return d + $t(" д ") + h + $t(" ч");
  if (h) return h + $t(" ч ") + m + $t(" мин");
  return Math.max(m, 1) + $t(" мин");
}
function resWhen(t) {
  const today = new Date().toDateString() === new Date(t * 1000).toDateString();
  return today ? fmtTime(t) : fmtDateTime(t).replace(/:\d\d$/, "");
}

// Графики: что рисовать и какие аномалии к ним относятся.
const RES_CHARTS = [
  {
    id: "cpu", title: $t("Процессор"), unit: "%", fixedMax: 100, kinds: ["pcpu", "cpu"],
    series: [
      { name: $t("вся колонка"), col: RC.cpu, c: "s1", v: (p) => p[RC.cpu] },
      { name: "dotvoice", col: RC.pcpu, c: "s2", v: (p) => p[RC.pcpu] },
    ],
    fmt: (v) => Math.round(v) + " %",
    extra: (p) => $t("пик ") + p[RC.cpu_max] + " % / " + p[RC.pcpu_max] + " %",
  },
  {
    id: "rss", title: $t("Память dotvoice"), unit: $t("МБ"), kinds: ["rss_growth", "rss_high"],
    series: [{ name: "dotvoice", c: "s2", v: (p) => p[RC.rss] / 1024 }],
    fmt: (v) => resMb(v * 1024),
  },
  {
    id: "avail", title: $t("Свободная память колонки"), unit: $t("МБ"), kinds: ["mem_low"], maxFrom: (d) => d.now.mem_total_kb / 1024,
    series: [{ name: $t("доступно"), c: "s1", v: (p) => (p[RC.avail] ? p[RC.avail] / 1024 : null) }],
    fmt: (v) => resMb(v * 1024),
  },
  {
    id: "temp", title: $t("Температура процессора"), unit: "°C", kinds: ["temp"], tight: true,
    series: [{ name: $t("процессор"), c: "s1", v: (p) => (p[RC.temp] == null ? null : p[RC.temp] / 10) }],
    fmt: (v) => v.toLocaleString(LOC, { maximumFractionDigits: 1 }) + " °C",
  },
  {
    id: "net", title: $t("Сеть"), unit: $t("КБ/с"), kinds: [],
    series: [
      { name: $t("приём"), c: "s1", v: (p) => p[RC.rx] / 1024 },
      { name: $t("передача"), c: "s2", v: (p) => p[RC.tx] / 1024 },
    ],
    fmt: (v) => resRate(v * 1024),
  },
];

async function loadRes() {
  stopRes();
  await resFetch();
  RES.timer = setInterval(() => document.hidden || resFetch(), 15000);
}

function stopRes() {
  if (RES.timer) clearInterval(RES.timer);
  RES.timer = null;
}

async function resFetch() {
  try {
    const d = await api("GET", "api/sysmon?range=" + RES.range);
    RES.data = d;
    renderRes(d);
  } catch (e) {
    toast(e.message);
  }
}

function renderRes(d) {
  $("resOff").hidden = d.available !== false;
  const n = d.now || {};
  $("resUp").textContent = n.uptime_s != null ? $t("dotvoice работает ") + resDur(n.uptime_s) : "";
  renderResAlerts(d);
  renderResTiles(n);
  renderResCharts(d);
  renderResTop(d.top || []);
  const h = d.history || {};
  $("resNote").textContent =
    $t("Замер каждые 10 секунд, точка раз в минуту. Хранится сутки поминутно (") + (h.minutes || 0) + $t(" из ") + (h.min_cap || 1440) +
    $t(") и две недели по 15 минут (") + (h.quarters || 0) + $t(" из ") + (h.q_cap || 1344) + $t("). На диск пишется раз в час и при штатной остановке.");
}

const RES_LEVEL = { bad: $t("Плохо"), warn: $t("Внимание"), info: $t("Событие") };

function renderResAlerts(d) {
  const list = (d.anomalies || []).filter((a) => a.level !== "info" || a.kind === "restart");
  const ul = $("resAlertList");
  ul.replaceChildren();
  const serious = list.filter((a) => a.level !== "info");
  $("resAlertHead").textContent = serious.length ? $t("Необычное за период") : $t("Необычного не было");
  $("resAlertEmpty").hidden = list.length > 0;
  for (const a of list.slice(0, 20)) {
    const li = el("li", undefined, "res-al " + a.level);
    const left = el("div");
    left.append(el("div", a.text));
    const when = a.to == null ? $t("с ") + resWhen(a.from) + $t(", продолжается") : a.to === a.from ? resWhen(a.from) : resWhen(a.from) + " – " + resWhen(a.to);
    left.append(el("div", when, "sub"));
    const b = el("span", a.to == null && a.level !== "info" ? $t("сейчас") : RES_LEVEL[a.level] || a.level, "badge " + (a.level === "bad" ? "bad" : a.level === "warn" ? "warn" : ""));
    li.append(left, b);
    ul.append(li);
  }
}

function resTile(name, value, sub, frac, level) {
  const li = el("li", undefined, "res-tile");
  li.append(el("span", name, "muted"), el("b", value));
  if (frac != null) {
    const bar = el("div", undefined, "bar");
    const i = el("i", undefined, level || undefined);
    i.style.width = Math.max(1, Math.min(100, frac * 100)) + "%";
    bar.append(i);
    li.append(bar);
  }
  if (sub) li.append(el("span", sub, "muted"));
  return li;
}

function renderResTiles(n) {
  const t = [];
  t.push(resTile($t("Процессор"), n.cpu != null ? n.cpu + " %" : "—", n.pcpu != null ? "dotvoice " + n.pcpu + $t(" % · ядер ") + n.cores : "", n.cpu != null ? n.cpu / 100 : null, n.cpu >= 90 ? "warn" : null));
  if (n.mem_total_kb) {
    const used = 1 - n.mem_avail_kb / n.mem_total_kb;
    t.push(resTile($t("Память колонки"), resMb(n.mem_avail_kb) + $t(" своб."), $t("из ") + resMb(n.mem_total_kb), used, n.mem_avail_kb < n.mem_total_kb / 20 ? "bad" : n.mem_avail_kb < n.mem_total_kb / 10 ? "warn" : null));
  }
  t.push(resTile($t("Память dotvoice"), n.rss_kb ? resMb(n.rss_kb) : "—", [n.threads != null ? $t("потоков ") + n.threads : "", n.fds != null ? $t("файлов ") + n.fds : ""].filter(Boolean).join(" · ")));
  if (n.disk_total_mb) {
    const used = 1 - n.disk_free_mb / n.disk_total_mb;
    t.push(resTile($t("Диск /data"), resGb(n.disk_free_mb) + $t(" своб."), $t("из ") + resGb(n.disk_total_mb), used, n.disk_free_mb < 50 ? "bad" : n.disk_free_mb < 200 || used > 0.9 ? "warn" : null));
  }
  t.push(resTile($t("Температура"), n.temp_c != null ? Math.round(n.temp_c) + " °C" : $t("нет датчика"), n.temp_c != null ? $t("датчик процессора") : "", null, null));
  t.push(resTile($t("Сеть"), "↓ " + resRate(n.rx), "↑ " + resRate(n.tx) + $t(" · за минуту")));
  if (n.audio_starved_periods != null) {
    const ms = Math.round(n.audio_starved_periods * 42.667);
    t.push(resTile($t("Пропуски звука"), n.audio_starved_periods ? (ms >= 1000 ? (ms / 1000).toFixed(1) + $t(" с") : ms + $t(" мс")) : $t("нет"), $t("с запуска dotvoice: отправка опоздала больше запаса Echo"), null, n.audio_starved_periods ? "warn" : null));
  }
  t.push(resTile($t("Колонка работает"), resDur(n.sys_uptime_s), n.last_start ? $t("dotvoice запущен ") + resWhen(n.last_start.t) : ""));
  if (n.load) {
    const l = n.load.map((x) => x.toLocaleString(LOC, { maximumFractionDigits: 2 }));
    t.push(resTile($t("Средняя нагрузка"), l[0], $t("5 мин ") + l[1] + $t(" · 15 мин ") + l[2]));
  }
  $("resTiles").replaceChildren(...t);
}

const SVGNS = "http://www.w3.org/2000/svg";
function svgEl(tag, attrs) {
  const e = document.createElementNS(SVGNS, tag);
  for (const [k, v] of Object.entries(attrs || {})) e.setAttribute(k, v);
  return e;
}

function renderResCharts(d) {
  const box = $("resCharts");
  box.replaceChildren();
  const pts = d.points || [];
  if (pts.length < 2) {
    box.append(el("p", d.available === false ? $t("Сбор работает только на Linux (на колонке).") : $t("Пока мало точек: первая появится через минуту, график — через две."), "muted"));
    return;
  }
  const from = d.from;
  const to = d.now_t;
  for (const ch of RES_CHARTS) {
    const vals = ch.series.map((s) => pts.map((p) => s.v(p)));
    const flat = vals.flat().filter((v) => v != null);
    if (!flat.length) continue;
    box.append(resChart(d, ch, pts, vals, flat, from, to));
  }
}

function resChart(d, ch, pts, vals, flat, from, to) {
  const wrap = el("div", undefined, "res-chart");
  const head = el("div", undefined, "res-ch-head");
  head.append(el("h3", ch.title));
  // Легенда (при двух сериях) с последним значением; одна серия — только значение.
  const leg = el("div", undefined, "res-leg");
  ch.series.forEach((s, i) => {
    const last = [...vals[i]].reverse().find((v) => v != null);
    const sp = el("span", (ch.series.length > 1 ? s.name + " " : "") + (last != null ? ch.fmt(last) : "—"));
    if (ch.series.length > 1) sp.className = "k " + s.c;
    leg.append(sp);
  });
  head.append(leg);
  wrap.append(head);

  const W = Math.max(280, $("resCharts").clientWidth || 600);
  const H = 132, L = 40, R = 8, T = 8, B = 20;
  let max = ch.fixedMax || Math.max(...flat) * 1.15 || 1;
  let min = 0;
  if (ch.maxFrom) max = Math.max(ch.maxFrom(d) || 0, Math.max(...flat)) || max;
  if (ch.tight) {
    min = Math.max(0, Math.floor(Math.min(...flat) / 5) * 5 - 5);
    max = Math.ceil(Math.max(...flat) / 5) * 5 + 5;
  }
  const x = (t) => L + ((t - from) / Math.max(1, to - from)) * (W - L - R);
  const y = (v) => T + (1 - (v - min) / (max - min || 1)) * (H - T - B);
  const svg = svgEl("svg", { viewBox: `0 0 ${W} ${H}`, width: W, height: H, class: "res-svg", role: "img", "aria-label": ch.title });

  // Сетка и подписи оси Y: низ, середина, верх.
  for (const f of [0, 0.5, 1]) {
    const v = min + (max - min) * f;
    const yy = y(v);
    svg.append(svgEl("line", { x1: L, x2: W - R, y1: yy, y2: yy, class: "res-grid" }));
    const tx = svgEl("text", { x: L - 6, y: yy + 4, class: "res-ax", "text-anchor": "end" });
    // Мелкие значения (сеть в КБ/с) иначе превращаются в «0 0 0».
    tx.textContent = v.toLocaleString(LOC, { maximumFractionDigits: max - min < 1 ? 2 : max - min < 10 ? 1 : 0 });
    svg.append(tx);
  }
  // Подписи времени.
  const ticks = 4;
  for (let i = 0; i <= ticks; i++) {
    const t = from + ((to - from) * i) / ticks;
    const tx = svgEl("text", { x: x(t), y: H - 4, class: "res-ax", "text-anchor": i === 0 ? "start" : i === ticks ? "end" : "middle" });
    tx.textContent = to - from > 2 * 86400 ? new Date(t * 1000).toLocaleDateString(LOC, { day: "numeric", month: "numeric", timeZone: window.dvTz || undefined }) : fmtTime(t);
    svg.append(tx);
  }
  // Отрезки аномалий этого графика.
  for (const a of d.anomalies || []) {
    if (!ch.kinds.includes(a.kind)) continue;
    const a0 = Math.max(from, a.from), a1 = Math.min(to, a.to == null ? to : a.to);
    if (a1 < from || a0 > to) continue;
    svg.append(svgEl("rect", { x: x(a0), y: T, width: Math.max(2, x(a1) - x(a0)), height: H - T - B, class: "res-band " + a.level }));
  }
  // Запуски: вертикальные пунктиры на всех графиках.
  for (const s of d.starts || []) {
    if (s.t < from || s.kind === "first") continue;
    svg.append(svgEl("line", { x1: x(s.t), x2: x(s.t), y1: T, y2: H - B, class: "res-start " + s.kind }));
  }
  // Линии; разрыв в данных (колонка выключена) — разрыв линии.
  const step = d.step || 60;
  ch.series.forEach((s, i) => {
    let path = "";
    let prevT = null;
    pts.forEach((p, j) => {
      const v = vals[i][j];
      if (v == null) {
        prevT = null;
        return;
      }
      const t = p[RC.t] + step / 2;
      path += (prevT == null || t - prevT > step * 2.5 ? "M" : "L") + x(t).toFixed(1) + " " + y(Math.min(max, v)).toFixed(1);
      prevT = t;
    });
    svg.append(svgEl("path", { d: path, class: "res-line " + s.c }));
  });

  // Наведение: перекрестие и подсказка.
  const cross = svgEl("line", { y1: T, y2: H - B, class: "res-cross", visibility: "hidden" });
  svg.append(cross);
  const dots = ch.series.map((s) => {
    const c = svgEl("circle", { r: 4, class: "res-dot " + s.c, visibility: "hidden" });
    svg.append(c);
    return c;
  });
  const tip = el("div", undefined, "res-tip");
  tip.hidden = true;
  const hide = () => {
    tip.hidden = true;
    cross.setAttribute("visibility", "hidden");
    dots.forEach((c) => c.setAttribute("visibility", "hidden"));
  };
  svg.addEventListener("pointerleave", hide);
  svg.addEventListener("pointermove", (e) => {
    const r = svg.getBoundingClientRect();
    const px = ((e.clientX - r.left) / r.width) * W;
    const t = from + ((px - L) / (W - L - R)) * (to - from);
    let best = 0;
    pts.forEach((p, j) => {
      if (Math.abs(p[RC.t] + step / 2 - t) < Math.abs(pts[best][RC.t] + step / 2 - t)) best = j;
    });
    const p = pts[best];
    const xx = x(p[RC.t] + step / 2);
    cross.setAttribute("x1", xx);
    cross.setAttribute("x2", xx);
    cross.setAttribute("visibility", "visible");
    const lines = [resWhen(p[RC.t]) + (step > 60 ? $t(" (15 мин)") : "")];
    ch.series.forEach((s, i) => {
      const v = vals[i][best];
      if (v == null) return dots[i].setAttribute("visibility", "hidden");
      dots[i].setAttribute("cx", xx);
      dots[i].setAttribute("cy", y(Math.min(max, v)));
      dots[i].setAttribute("visibility", "visible");
      lines.push((ch.series.length > 1 ? s.name + ": " : "") + ch.fmt(v));
    });
    if (ch.extra) lines.push(ch.extra(p));
    tip.replaceChildren(...lines.map((l, i) => el("div", l, i ? undefined : "sub")));
    tip.hidden = false;
    const left = (xx / W) * r.width;
    tip.style.left = Math.min(Math.max(0, left - 70), r.width - 150) + "px";
  });
  const plot = el("div", undefined, "res-plot");
  plot.append(svg, tip);
  wrap.append(plot);
  return wrap;
}

function renderResTop(top) {
  const t = $("resTop");
  t.replaceChildren();
  const head = el("tr", undefined, "g");
  head.append(el("td", $t("Процесс")), el("td", $t("Память"), "n"), el("td", $t("Процессор"), "n"));
  t.append(head);
  const maxRss = Math.max(...top.map((p) => p.rss_kb), 1);
  for (const p of top) {
    const tr = el("tr");
    const a = el("td");
    a.append(el("div", p.name), el("div", "pid " + p.pid + $t(" · потоков ") + p.threads, "sub"));
    const bar = el("div", undefined, "mb");
    bar.style.setProperty("--c", p.name === "dotvoice" ? "var(--s2)" : "var(--s1)");
    bar.style.width = Math.max(2, (100 * p.rss_kb) / maxRss) + "%";
    a.append(bar);
    tr.append(a, el("td", p.rss_kb ? resMb(p.rss_kb) : "—", "n"), el("td", p.cpu == null ? "…" : p.cpu.toLocaleString(LOC) + " %", "n"));
    t.append(tr);
  }
}

// Главная и меню: отметка, если сейчас что-то необычное.
function renderHealth(h) {
  const btn = document.querySelector('#tabs button[data-tab="res"]');
  const lvl = h && h.level;
  if (btn) btn.dataset.health = lvl || "";
  const card = $("healthCard");
  if (!card) return;
  card.hidden = !lvl;
  card.className = "card row link res-health " + (lvl || "");
  if (lvl) $("healthText").textContent = (h.items || []).join(". ") || $t("Есть необычное в работе колонки");
}

document.querySelectorAll("#resRange button").forEach(
  (b) =>
    (b.onclick = () => {
      RES.range = b.dataset.r;
      document.querySelectorAll("#resRange button").forEach((x) => (x.className = x === b ? "on" : ""));
      resFetch();
    })
);
$("healthCard").onclick = () => showTab("res");
let resResize;
window.addEventListener("resize", () => {
  clearTimeout(resResize);
  resResize = setTimeout(() => RES.data && !$("tabRes").hidden && renderResCharts(RES.data), 200);
});
