"use strict";
// Вкладка «Радио»: свой список станций, поиск в каталоге, добавление по ссылке.
// Использует $, el, api, toast из app.js. Текст с сервера — только textContent.
const R = { data: null, editing: -1, q: "", tag: "" };
// Особый «тег» фильтра: только избранные.
const FAV = "\u0001fav";

const splitAliases = (s) =>
  s
    .split(",")
    .map((a) => a.trim())
    .filter(Boolean);

const splitTags = (s) => {
  const out = [];
  for (const raw of s.split(",")) {
    const t = raw.trim().toLowerCase();
    if (t && !out.includes(t)) out.push(t);
  }
  return out;
};

const catalogTags = (s) =>
  splitTags(s || "")
    .filter((t) => t.length <= 24)
    .slice(0, 3);

function allTagCounts(stations) {
  const m = new Map();
  for (const s of stations) {
    for (const t of s.tags || []) {
      m.set(t, (m.get(t) || 0) + 1);
    }
  }
  return [...m.entries()].sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0], "ru"));
}

function renderTagPicker(box, input, tags) {
  box.replaceChildren();
  if (!tags.length) {
    box.hidden = true;
    return;
  }
  box.hidden = false;
  const sync = () => {
    const cur = new Set(splitTags(input.value));
    box.querySelectorAll("button").forEach((b) => {
      const on = cur.has(b.dataset.t);
      b.classList.toggle("on", on);
      b.setAttribute("aria-pressed", on ? "true" : "false");
    });
  };
  for (const t of tags) {
    const b = el("button", $t(t));
    b.type = "button";
    b.dataset.t = t;
    b.onclick = () => {
      const cur = splitTags(input.value);
      const idx = cur.indexOf(t);
      if (idx >= 0) cur.splice(idx, 1);
      else cur.push(t);
      input.value = cur.join(", ");
      sync();
    };
    box.append(b);
  }
  input.oninput = sync;
  sync();
}

// Только станции со страницы (не из dotvoice.toml).
const own = () => (R.data ? R.data.stations.filter((s) => !s.fixed) : []);

async function loadRadio() {
  try {
    R.data = await api("GET", "api/radio");
    R.editing = -1;
    renderRadio();
  } catch (e) {
    toast(e.message);
  }
}

async function saveRadio(list, ok) {
  try {
    R.data = await api("PUT", "api/radio", {
      stations: list.map((s) => ({
        name: s.name,
        url: s.url,
        aliases: s.aliases || [],
        tags: s.tags || [],
      })),
    });
    R.editing = -1;
    renderRadio();
    if (ok) toast(ok);
    return true;
  } catch (e) {
    toast(e.message);
    return false;
  }
}

function playUrl(name, url) {
  api("POST", "api/radio/play", { name, url })
    .then((r) => toast(r.said || $t("Включаю")))
    .catch((e) => toast(e.message));
}

// Плитка станции: нажатие включает, карандаш — правка (только свои станции).
function stationTile(s, i) {
  const li = el("li", undefined, "st");
  const play = el("button", undefined, "st-play");
  play.type = "button";
  play.dataset.name = s.name;
  play.title = $t("Включить «") + s.name + QR + (s.aliases.length ? $t(". Голосом: ") + s.aliases.join(", ") : "");
  if (s.logo) {
    const img = document.createElement("img");
    img.className = "st-logo";
    img.src = s.logo;
    img.alt = "";
    img.width = 40;
    img.height = 40;
    img.loading = "lazy";
    play.append(img);
  } else {
    play.innerHTML = '<span class="st-logo st-nologo"><svg class="i"><use href="#i-play"/></svg></span>';
  }
  const tx = el("span", undefined, "st-tx");
  const syn = el("small", s.fixed ? $t("из dotvoice.toml") : s.aliases.length ? s.aliases.join(", ") : $t("без синонимов"));
  syn.title = syn.textContent;
  tx.append(el("b", s.name), syn);
  if (s.tags && s.tags.length) {
    const tg = el("span", undefined, "st-tags");
    for (const t of s.tags) {
      tg.append(el("span", $t(t), t === R.tag ? "st-tag on" : "st-tag"));
    }
    tx.append(tg);
  }
  play.append(tx);
  play.onclick = () => playUrl(s.name, s.url);
  li.append(play);
  if (s.fav) li.classList.add("fav");
  const star = el("button", undefined, "st-fav");
  star.type = "button";
  star.setAttribute("aria-pressed", s.fav ? "true" : "false");
  star.setAttribute("aria-label", (s.fav ? $t("Убрать из избранного: ") : $t("В избранное: ")) + s.name);
  star.title = s.fav ? $t("Убрать из избранного") : $t("В избранное");
  star.innerHTML = '<svg class="i"><use href="#i-star"/></svg>';
  star.onclick = () => toggleFav(s);
  li.append(star);
  if (!s.fixed) {
    const ed = el("button", undefined, "st-ed");
    ed.type = "button";
    ed.setAttribute("aria-label", $t("Изменить «") + s.name + QR);
    ed.title = $t("Изменить");
    ed.innerHTML = '<svg class="i"><use href="#i-edit"/></svg>';
    ed.onclick = () => {
      R.editing = i;
      renderRadio();
    };
    li.append(ed);
  }
  return li;
}

async function toggleFav(s) {
  const on = !s.fav;
  try {
    const r = await api("POST", "api/radio/favorite", { name: s.name, on });
    const favs = new Set(r.favorites || []);
    R.data.favorites = r.favorites || [];
    R.data.stations.forEach((x) => (x.fav = favs.has(x.name)));
    renderRadio();
    toast(on ? $t("В избранном: ") + s.name : $t("Убрано из избранного"));
  } catch (e) {
    toast(e.message);
  }
}

// Подсветка играющей станции (app.js обновляет window.dvNow).
function markPlaying() {
  const t = window.dvNow && window.dvNow.title;
  document.querySelectorAll("#rList .st-play").forEach((b) => b.parentElement.classList.toggle("on", b.dataset.name === t));
}
setInterval(markPlaying, 1000);

function editRow(s, i) {
  const li = el("li", undefined, "st-edit");
  const f = el("form");
  const field = (label, value, ph) => {
    const w = el("div", undefined, "field");
    const inp = el("input");
    inp.type = "text";
    inp.value = value;
    if (ph) inp.placeholder = ph;
    w.append(el("span", label, "lbl"), inp);
    f.append(w);
    return inp;
  };
  const name = field($t("Имя"), s.name);
  const url = field($t("Ссылка на поток"), s.url);
  const al = field($t("Синонимы для голоса, через запятую"), s.aliases.join(", "), $t("рекорд, record"));
  const tg = field($t("Теги, через запятую"), (s.tags || []).join(", "), $t("чилл, калифорния"));
  const pick = el("div", undefined, "tag-pick");
  tg.parentElement.append(pick);
  renderTagPicker(pick, tg, allTagCounts((R.data && R.data.stations) || []).map(([t]) => t));
  const row = el("div", undefined, "actions");
  const save = el("button", $t("Сохранить"));
  save.type = "submit";
  const del = el("button", $t("Удалить"), "secondary danger");
  del.type = "button";
  const cancel = el("button", $t("Отмена"), "secondary");
  cancel.type = "button";
  row.append(save, del, cancel);
  f.append(row);
  f.onsubmit = (ev) => {
    ev.preventDefault();
    const list = own();
    list[i] = {
      name: name.value.trim(),
      url: url.value.trim(),
      aliases: splitAliases(al.value),
      tags: splitTags(tg.value),
    };
    saveRadio(list, $t("Сохранено"));
  };
  del.onclick = () => {
    if (!confirm($t("Удалить «") + s.name + QR + "?")) return;
    const list = own();
    list.splice(i, 1);
    saveRadio(list, $t("Удалено"));
  };
  cancel.onclick = () => {
    R.editing = -1;
    renderRadio();
  };
  li.append(f);
  return li;
}

function renderRadio() {
  const d = R.data;
  if (!d) return;
  $("rDefault").hidden = !d.default;
  $("rReset").hidden = !!d.default;
  const fixed = d.stations.filter((s) => s.fixed);
  const mine = own();
  // Теги: собираем из всех станций, сортируем по числу станций.
  const tagCounts = allTagCounts(d.stations);
  if (R.tag === FAV ? !d.stations.some((x) => x.fav) : R.tag && !tagCounts.some(([t]) => t === R.tag)) R.tag = "";
  const tagBar = $("rTags");
  tagBar.replaceChildren();
  tagBar.hidden = tagCounts.length === 0 && !d.stations.some((x) => x.fav);
  if (!tagBar.hidden) {
    const mkChip = (label, count, value) => {
      const b = el("button");
      b.type = "button";
      const on = R.tag === value;
      if (on) b.className = "on";
      b.setAttribute("aria-pressed", on ? "true" : "false");
      b.append(document.createTextNode(label), el("span", String(count), "cnt"));
      b.onclick = () => {
        R.tag = value && R.tag === value ? "" : value;
        R.editing = -1;
        renderRadio();
      };
      return b;
    };
    tagBar.append(mkChip($t("Все"), d.stations.length, ""));
    const favN = d.stations.filter((x) => x.fav).length;
    if (favN) {
      const fb = mkChip($t("★ Избранное"), favN, FAV);
      fb.classList.add("chip-fav");
      tagBar.append(fb);
    }
    for (const [t, c] of tagCounts) {
      tagBar.append(mkChip($t(t), c, t));
    }
  }
  renderTagPicker($("rTagsPick"), $("rTagsIn"), tagCounts.map(([t]) => t));

  // Плитки; поиск по имени, синонимам и тегам, плюс фильтр по выбранному тегу.
  // Избранные — первыми, остальной порядок не меняется (sort стабильный).
  const rows = [...fixed.map((st) => [st, -1]), ...mine.map((st, i) => [st, i])].sort(
    (a, b) => (b[0].fav ? 1 : 0) - (a[0].fav ? 1 : 0)
  );
  const q = R.q.trim().toLowerCase();
  const hit = ([st]) => {
    if (R.tag === FAV) {
      if (!st.fav) return false;
    } else if (R.tag && !(st.tags || []).includes(R.tag)) return false;
    if (!q) return true;
    return [st.name, ...(st.aliases || []), ...(st.tags || [])].some((x) => x.toLowerCase().includes(q));
  };
  const shown = rows.filter(hit);
  $("rList").replaceChildren(
    ...shown.map(([st, i]) => (i >= 0 && i === R.editing ? editRow(st, i) : stationTile(st, i)))
  );
  markPlaying();
  $("rCatBtn").hidden = !d.catalog;
  if (!d.catalog) {
    $("rFound").replaceChildren();
    $("rCatRes").hidden = true;
  }
  $("rFoundClear").hidden = !q && $("rCatRes").hidden;
  $("rNone").hidden = (!q && !R.tag) || shown.length > 0;
  $("rNone").textContent = R.tag === FAV
    ? $t("Среди избранных таких нет.")
    : R.tag
    ? $t("Нет таких станций с тегом «") + $t(R.tag) + QR + "." + (d.catalog && q ? $t(" Нажмите «В каталоге», чтобы поискать в radio-browser.info.") : "")
    : d.catalog
      ? $t("Нет в списке. Нажмите «В каталоге», чтобы поискать в radio-browser.info.")
      : $t("Нет таких станций в списке.");
  $("rEmpty").hidden = d.stations.length > 0;
}

function foundRow(f) {
  const li = el("li");
  const text = el("div");
  text.append(el("div", f.name));
  const bits = [f.codec + (f.bitrate ? " " + f.bitrate + $t(" кбит/с") : ""), f.country, f.tags]
    .filter(Boolean)
    .join(" · ");
  text.append(el("div", bits, "sub"));
  const btns = el("div", undefined, "inline");
  const play = el("button", "▶", "secondary");
  play.setAttribute("aria-label", $t("послушать ") + f.name);
  play.onclick = () => playUrl(f.name, f.url);
  const have = own().some((s) => s.url === f.url);
  const add = el("button", have ? $t("В списке") : $t("Добавить"));
  add.disabled = have;
  add.onclick = async () => {
    const list = own();
    list.push({ name: f.name, url: f.url, aliases: [], tags: catalogTags(f.tags) });
    if (await saveRadio(list, $t("Добавлено: ") + f.name)) {
      add.textContent = $t("В списке");
      add.disabled = true;
    }
  };
  btns.append(play, add);
  li.append(text, btns);
  return li;
}

function setAddOpen(open, restoreFocus) {
  $("rAddCard").hidden = !open;
  $("rAddToggle").setAttribute("aria-expanded", open ? "true" : "false");
  if (open) {
    $("rName").focus();
  } else if (restoreFocus) {
    $("rAddToggle").focus();
  }
}

$("rAddToggle").onclick = () => setAddOpen($("rAddCard").hidden);
$("rAddCancel").onclick = () => setAddOpen(false, true);
$("rAddCard").addEventListener("keydown", (ev) => {
  if (ev.key === "Escape") {
    ev.preventDefault();
    setAddOpen(false, true);
  }
});

function clearSearch(focusInput) {
  R.q = "";
  $("rQ").value = "";
  $("rFound").replaceChildren();
  $("rCatRes").hidden = true;
  renderRadio();
  if (focusInput) $("rQ").focus();
}

$("rFoundClear").onclick = () => clearSearch(true);
$("rQ").addEventListener("input", (e) => {
  R.q = e.target.value;
  if (!R.q.trim()) {
    $("rFound").replaceChildren();
    $("rCatRes").hidden = true;
  }
  renderRadio();
});
$("rQ").addEventListener("search", () => {
  if (!$("rQ").value.trim()) clearSearch(false);
});

$("rSearch").onsubmit = async (ev) => {
  ev.preventDefault();
  const q = $("rQ").value.trim();
  if (!q || (R.data && !R.data.catalog)) return;
  $("rCatRes").hidden = false;
  $("rFoundClear").hidden = false;
  $("rFound").replaceChildren(el("li", $t("Ищу…"), "sub"));
  try {
    const r = await api("GET", "api/radio/search?q=" + encodeURIComponent(q));
    const res = r.results || [];
    $("rFound").replaceChildren(
      ...(res.length ? res.map(foundRow) : [el("li", $t("Ничего не нашлось. Попробуйте другое название или жанр."), "sub")])
    );
  } catch (e) {
    $("rFound").replaceChildren(el("li", $t("Каталог не ответил: ") + e.message, "sub"));
  }
};

$("rAdd").onsubmit = async (ev) => {
  ev.preventDefault();
  const list = own();
  list.push({
    name: $("rName").value.trim(),
    url: $("rUrl").value.trim(),
    aliases: splitAliases($("rAl").value),
    tags: splitTags($("rTagsIn").value),
  });
  if (await saveRadio(list, $t("Добавлено"))) {
    ev.target.reset();
    $("rTagsIn").dispatchEvent(new Event("input"));
    setAddOpen(false, true);
  }
};

$("rReset").onclick = () =>
  confirm($t("Вернуть встроенный список станций? Ваши правки в списке сотрутся.")) &&
  api("DELETE", "api/radio")
    .then((d) => {
      R.data = d;
      R.editing = -1;
      R.tag = "";
      renderRadio();
      toast($t("Список по умолчанию"));
    })
    .catch((e) => toast(e.message));
