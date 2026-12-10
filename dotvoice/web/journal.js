"use strict";
// Вкладка «Журнал»: что колонка услышала, что сделала и что ответила.
// Использует $, el, api, toast, token из app.js. Текст с сервера — только textContent.
const J = { data: null, filter: "all", q: "", audio: null, playing: 0 };

const ROUTE = {
  local: [$t("команда"), ""],
  llm: [$t("модель"), ""],
  empty: [$t("не расслышала"), "bad"],
  error: [$t("ошибка"), "bad"],
  interrupted: [$t("прервано"), ""],
  echo: [$t("своё эхо, без ответа"), ""],
};

const sec = (ms) => (ms / 1000).toFixed(1).replace(".", ",") + $t(" с");

async function loadJournal() {
  try {
    J.data = await api("GET", "api/journal?limit=300");
    renderJournal();
  } catch (e) {
    toast(e.message);
  }
}

function tzDayKey(d) {
  const opts = { year: "numeric", month: "2-digit", day: "2-digit" };
  if (window.dvTz) opts.timeZone = window.dvTz;
  try {
    return new Intl.DateTimeFormat("en-CA", opts).format(d);
  } catch (e) {
    return d.toDateString();
  }
}

function dayLabel(d) {
  const now = new Date();
  const y = new Date(now.getTime() - 86400000);
  const dk = tzDayKey(d);
  if (dk === tzDayKey(now)) return $t("Сегодня");
  if (dk === tzDayKey(y)) return $t("Вчера");
  const opts = { day: "numeric", month: "long" };
  if (window.dvTz) opts.timeZone = window.dvTz;
  try {
    return d.toLocaleDateString(LOC, opts);
  } catch (e) {
    return d.toLocaleDateString(LOC, { day: "numeric", month: "long" });
  }
}

function matches(e) {
  if (J.filter === "bad" && !["empty", "error", "interrupted"].includes(e.route)) return false;
  if (J.filter === "local" && e.route !== "local") return false;
  if (J.filter === "llm" && e.route !== "llm") return false;
  if (J.q) {
    const hay = [e.heard, e.reply, e.intent || "", (e.tools || []).join(" ")].join(" ").toLowerCase();
    if (!hay.includes(J.q)) return false;
  }
  return true;
}

async function playEntry(e, btn) {
  if (J.audio) {
    J.audio.pause();
    URL.revokeObjectURL(J.audio.src);
    J.audio = null;
    document.querySelectorAll("#jList .pk-play.playing").forEach((b) => {
      b.classList.remove("playing");
      b.textContent = "▶";
    });
    if (J.playing === e.id) {
      J.playing = 0;
      return;
    }
  }
  try {
    const r = await fetch("api/journal/" + e.id + "/audio", {
      headers: { Authorization: "Bearer " + token },
    });
    if (!r.ok) throw new Error(r.status === 404 ? $t("звук уже удалён") : $t("ошибка ") + r.status);
    const a = new Audio(URL.createObjectURL(await r.blob()));
    J.audio = a;
    J.playing = e.id;
    btn.classList.add("playing");
    btn.textContent = "■";
    a.onended = () => {
      btn.classList.remove("playing");
      btn.textContent = "▶";
      J.playing = 0;
    };
    await a.play();
  } catch (err) {
    toast(err.message);
  }
}

function entryRow(e) {
  const li = el("li", undefined, "jrow");
  const d = new Date(e.at);
  const head = el("div", undefined, "jhead");
  const opts = { hour: "2-digit", minute: "2-digit", hourCycle: "h23" };
  if (window.dvTz) opts.timeZone = window.dvTz;
  let hm;
  try {
    hm = d.toLocaleTimeString(LOC, opts);
  } catch (err) {
    hm = d.toLocaleTimeString(LOC, { hour: "2-digit", minute: "2-digit", hourCycle: "h23" });
  }
  head.append(el("span", hm, "sub"));
  const [label, cls] = ROUTE[e.route] || [e.route, ""];
  head.append(el("span", label, "badge" + (cls ? " " + cls : "")));
  if (e.audio) {
    const p = el("button", "▶", "pk-play");
    p.setAttribute("aria-label", $t("послушать, что услышал микрофон"));
    p.title = $t("Послушать, что услышал микрофон");
    p.onclick = () => playEntry(e, p);
    head.append(p);
  }
  li.append(head);

  const heard = el("div", e.heard ? quo(e.heard) : $t("— распознаватель вернул пустой текст —"), "jheard");
  if (!e.heard) heard.classList.add("muted");
  li.append(heard);

  const what = e.intent || (e.tools && e.tools.length ? e.tools.join(" · ") : "");
  if (what) li.append(el("div", (e.intent ? $t("Команда: ") : $t("Инструменты: ")) + what, "jwhat"));
  if (e.reply) li.append(el("div", "→ " + e.reply, "jreply"));
  if (e.error) li.append(el("div", e.error, "jerr"));

  const meta = [];
  if (e.audio_ms) meta.push($t("фраза ") + sec(e.audio_ms));
  if (e.stt_ms) meta.push($t("распознавание ") + sec(e.stt_ms));
  if (e.total_ms) meta.push($t("весь ход ") + sec(e.total_ms));
  if (e.stt) meta.push(e.stt);
  if (e.model) meta.push(e.model);
  li.append(el("div", meta.join(" · "), "sub"));
  return li;
}

function renderJournal() {
  const d = J.data;
  const list = $("jList");
  list.textContent = "";
  if (!d) return;
  $("jOff").hidden = d.enabled;
  const items = (d.entries || []).filter(matches);
  $("jEmpty").hidden = items.length > 0;
  let day = "";
  for (const e of items) {
    const label = dayLabel(new Date(e.at));
    if (label !== day) {
      day = label;
      list.append(el("li", label, "jday"));
    }
    list.append(entryRow(e));
  }
  const all = d.entries || [];
  const bad = all.filter((e) => ["empty", "error"].includes(e.route)).length;
  $("jStats").textContent = all.length
    ? $t("Всего {all}, не расслышала или ошибка: {bad}. Звук хранится для последних {keep} фраз.", { all: all.length, bad, keep: d.keep_audio })
    : "";
}

document.querySelectorAll("#jFilter button").forEach(
  (b) =>
    (b.onclick = () => {
      J.filter = b.dataset.f;
      document.querySelectorAll("#jFilter button").forEach((x) => (x.className = x === b ? "on" : ""));
      renderJournal();
    })
);
$("jQ").oninput = (e) => {
  J.q = e.target.value.trim().toLowerCase();
  renderJournal();
};
$("jReload").onclick = loadJournal;
