"use strict";
// Вкладка «Музыка»: поиск в Spotify, запуск на колонке, история.
// Использует $, el, api, toast из app.js. Текст с сервера — только textContent.
const M = { kind: "", items: [], hist: [], now: null, poll: 0, busy: "" };

const KIND_RU = { track: $t("Трек"), artist: $t("Исполнитель"), album: $t("Альбом"), playlist: $t("Плейлист") };

function fmtDur(ms) {
  if (!ms) return "";
  const s = Math.round(ms / 1000);
  return Math.floor(s / 60) + ":" + String(s % 60).padStart(2, "0");
}

function agoText(at) {
  const d = Math.max(0, Date.now() / 1000 - at);
  if (d < 60) return $t("только что");
  if (d < 3600) return Math.floor(d / 60) + $t(" мин назад");
  const t = new Date(at * 1000);
  const today = new Date();
  const hm = t.toLocaleTimeString(LOC, { hour: "2-digit", minute: "2-digit" });
  if (t.toDateString() === today.toDateString()) return $t("сегодня в ") + hm;
  const y = new Date(today);
  y.setDate(today.getDate() - 1);
  if (t.toDateString() === y.toDateString()) return $t("вчера в ") + hm;
  return t.toLocaleDateString(LOC, { day: "numeric", month: "short" }) + ", " + hm;
}

function cover(url, kind) {
  const box = el("span", undefined, "m-cover" + (kind === "artist" ? " round" : ""));
  box.setAttribute("aria-hidden", "true");
  if (url) {
    const img = document.createElement("img");
    img.src = url;
    img.alt = "";
    img.width = 48;
    img.height = 48;
    img.loading = "lazy";
    img.referrerPolicy = "no-referrer";
    img.onerror = () => img.remove();
    box.append(img);
  } else {
    box.innerHTML = '<svg class="i"><use href="#i-music"/></svg>';
  }
  return box;
}

// Строка списка: вся строка — кнопка «включить».
function itemRow(it, meta, extra) {
  const li = el("li", undefined, "m-row");
  const b = el("button", undefined, "m-play");
  b.type = "button";
  b.dataset.uri = it.uri;
  b.setAttribute("aria-label", $t("Включить: ") + it.title + (it.subtitle ? ", " + it.subtitle : ""));
  const tx = el("span", undefined, "m-tx");
  tx.append(el("b", it.title));
  const sub = [KIND_RU[it.kind] && it.kind !== "track" ? KIND_RU[it.kind] : "", it.subtitle].filter(Boolean).join(" · ");
  if (sub) tx.append(el("small", sub));
  const side = el("span", meta || fmtDur(it.duration_ms), "m-meta");
  const ic = el("span", undefined, "m-go");
  ic.innerHTML = '<svg class="i"><use href="#i-play"/></svg>';
  b.append(cover(it.image, it.kind), tx, side, ic);
  b.onclick = () => playItem(it, b);
  li.append(b);
  if (extra) li.append(extra);
  return li;
}

async function playItem(it, btn) {
  if (M.busy) return;
  M.busy = it.uri;
  if (btn) btn.classList.add("busy");
  try {
    await api("POST", "api/music/play", {
      uri: it.uri,
      kind: it.kind,
      title: it.title,
      subtitle: it.subtitle || "",
      image: it.image || null,
      duration_ms: it.duration_ms || null,
    });
    toast($t("Включаю: ") + it.title);
    loadHistory();
    setTimeout(loadNow, 1500);
  } catch (e) {
    toast(e.message);
  } finally {
    M.busy = "";
    if (btn) btn.classList.remove("busy");
  }
}

function markNow() {
  const uri = M.now && M.now.item && M.now.item.uri;
  document.querySelectorAll("#tabMusic .m-play").forEach((b) => b.parentElement.classList.toggle("on", !!uri && b.dataset.uri === uri));
}

function renderResults() {
  const list = M.kind ? M.items.filter((i) => i.kind === M.kind) : M.items;
  $("mResBox").hidden = false;
  $("mRes").replaceChildren(
    ...(list.length ? list.map((it) => itemRow(it)) : [el("li", $t("Ничего не нашлось. Попробуйте по-другому."), "m-empty")])
  );
  markNow();
}

function renderHistory() {
  const h = M.hist;
  $("mHistEmpty").hidden = h.length > 0;
  $("mHistClear").hidden = !h.length;
  $("mHist").replaceChildren(
    ...h.map((e) => {
      const del = el("button", undefined, "m-del");
      del.type = "button";
      del.title = $t("Убрать из истории");
      del.setAttribute("aria-label", $t("Убрать из истории: ") + e.title);
      del.textContent = "×";
      del.onclick = async () => {
        try {
          const r = await api("DELETE", "api/music/history?uri=" + encodeURIComponent(e.uri));
          M.hist = r.history || [];
          renderHistory();
        } catch (er) {
          toast(er.message);
        }
      };
      const when = agoText(e.at) + (e.source === "voice" ? $t(" · голосом") : "") + (e.plays > 1 ? " · ×" + e.plays : "");
      return itemRow(e, when, del);
    })
  );
  markNow();
}

function renderNow() {
  const n = M.now;
  const it = n && n.item;
  $("mNowTitle").textContent = it ? it.title : $t("Ничего не играет");
  $("mNowSub").textContent = it ? it.subtitle || "" : $t("Найдите трек ниже или выберите из истории");
  $("mNowKind").textContent = it ? (n.is_playing ? $t("Играет") : $t("Пауза")) + (n.device ? " · " + n.device : "") : "Spotify";
  const c = $("mNowCover");
  c.replaceChildren(...cover(it && it.image, "track").childNodes);
  $("mCtl").hidden = !it;
  const pp = $("mPlayPause");
  const playing = !!(n && n.is_playing);
  pp.dataset.a = playing ? "pause" : "resume";
  pp.setAttribute("aria-label", playing ? $t("Пауза") : $t("Продолжить"));
  pp.innerHTML = '<svg class="i"><use href="#i-' + (playing ? "pause" : "play") + '"/></svg>';
  const dur = it && it.duration_ms;
  $("mBar").hidden = !dur;
  if (dur) $("mBarFill").style.width = Math.min(100, ((n.progress_ms || 0) / dur) * 100).toFixed(1) + "%";
  $("mNowCard").classList.toggle("playing", playing);
  markNow();
}

async function loadNow() {
  try {
    const r = await api("GET", "api/music/now");
    M.now = r.now;
    renderNow();
  } catch (e) {
    // Нет Spotify или сети: страница работает, плеер молчит.
    M.now = null;
    renderNow();
  }
}

async function loadHistory() {
  try {
    const r = await api("GET", "api/music/history");
    M.hist = r.history || [];
    const off = !r.spotify_api;
    $("mOff").hidden = !off;
    $("mOff").textContent = off
      ? $t("Spotify не подключён: нужны [spotify] enabled = true и SPOTIFY_CLIENT_ID, SPOTIFY_CLIENT_SECRET, SPOTIFY_REFRESH_TOKEN в dotvoice.env.")
      : "";
    $("mSearch").querySelectorAll("input,button").forEach((x) => (x.disabled = off));
    renderHistory();
    return !off;
  } catch (e) {
    toast(e.message);
    return false;
  }
}

function stopMusicPoll() {
  clearInterval(M.poll);
  M.poll = 0;
}

async function loadMusic() {
  const on = await loadHistory();
  stopMusicPoll();
  if (!on) {
    M.now = null;
    renderNow();
    return;
  }
  loadNow();
  M.poll = setInterval(() => {
    if (!document.hidden && !$("tabMusic").hidden) loadNow();
  }, 5000);
}

$("mKinds").onclick = (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  M.kind = b.dataset.k;
  $("mKinds")
    .querySelectorAll("button")
    .forEach((x) => {
      const on = x === b;
      x.classList.toggle("on", on);
      x.setAttribute("aria-pressed", on ? "true" : "false");
    });
  if ($("mQ").value.trim()) $("mSearch").requestSubmit();
};

$("mSearch").onsubmit = async (ev) => {
  ev.preventDefault();
  const q = $("mQ").value.trim();
  if (!q) return;
  $("mResBox").hidden = false;
  $("mRes").replaceChildren(el("li", $t("Ищу…"), "m-empty"));
  try {
    const r = await api("GET", "api/music/search?q=" + encodeURIComponent(q) + (M.kind ? "&type=" + M.kind : ""));
    M.items = r.items || [];
    renderResults();
  } catch (e) {
    $("mRes").replaceChildren(el("li", $t("Spotify не ответил: ") + e.message, "m-empty"));
  }
};

$("mQ").addEventListener("search", () => {
  if (!$("mQ").value.trim()) {
    M.items = [];
    $("mRes").replaceChildren();
    $("mResBox").hidden = true;
  }
});

$("mCtl").onclick = async (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  try {
    const r = await api("POST", "api/media", { action: b.dataset.a });
    if (r.said) toast(r.said);
  } catch (e) {
    toast(e.message);
  }
  setTimeout(loadNow, 700);
};

$("mHistClear").onclick = async () => {
  if (!confirm($t("Очистить всю историю музыки?"))) return;
  try {
    const r = await api("DELETE", "api/music/history");
    M.hist = r.history || [];
    renderHistory();
  } catch (e) {
    toast(e.message);
  }
};
