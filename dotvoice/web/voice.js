"use strict";
// Вкладка «Связки»: библиотека настроенных связок, из неё одна основная
// и одна запасная. Связка — сборка «распознавание → модель → озвучка» или
// «голос целиком».
// Ключи сервер не отдаёт: только есть/нет и имя переменной.

const VOICE = {
  chatgpt: {
    name: "ChatGPT Voice",
    sub: $t("По подписке ChatGPT. Ищет в интернете сам."),
    search: "self",
  },
  chatgpt_dot: {
    name: "ChatGPT Dot",
    sub: $t("По подписке ChatGPT, режим Dot. Ищет сам."),
    search: "self",
  },
  openai_realtime: {
    name: "OpenAI Realtime",
    sub: $t("По ключу OpenAI, оплата за минуты разговора."),
    hasModels: true,
    search: "tool",
  },
  gemini_live: {
    name: "Gemini Live",
    sub: $t("По ключу Google AI Studio. Поиск Google."),
    hasModels: true,
    modelHint: $t("auto — самая новая Live-модель вашего ключа."),
    search: "google",
  },
  grok_bot: {
    name: "Grok Bot",
    sub: $t("Ваш собственный Бот: его память, навыки и аккаунты."),
    own: true,
  },
};

const STT = {
  openai: { name: "OpenAI" },
  elevenlabs: { name: "ElevenLabs Scribe" },
  openrouter: { name: "OpenRouter" },
};

const LLM = {
  anthropic: { name: "Claude (Anthropic)", search: "self" },
  openai: { name: "OpenAI", search: "tool" },
  openrouter: { name: "OpenRouter", search: "self" },
  local: { name: $t("Своя модель (из dotvoice.toml)"), search: "tool", tomlOnly: true },
};

const TTS = {
  elevenlabs: { name: "ElevenLabs", voiceHint: $t("ID голоса из библиотеки ElevenLabs") },
  openai: { name: "OpenAI" },
  openrouter: { name: "OpenRouter" },
  piper: { name: $t("Piper (локально)"), voiceHint: $t("голос Piper, например ru_RU-irina-medium") },
  command: { name: $t("Своя программа (из dotvoice.toml)"), tomlOnly: true },
};

const PART = { stt: $t("Распознавание"), llm: $t("Модель"), tts: $t("Озвучка"), search: $t("Поиск"), voice: $t("Голос") };
const ROLE = { primary: $t("Основная"), backup: $t("Запасная") };

function engineName(k) {
  if (k === "pipeline") return $t("Сборка: распознавание → модель → озвучка");
  if (k === "mock") return $t("Проверка звука (без сети)");
  return (VOICE[k] && VOICE[k].name) || k;
}

const V = { data: null, edit: null, draft: null, initialDraft: null, check: null, busy: false, models: {}, modelPickers: {}, voicesMap: {}, voicePickers: {}, previewAudio: null, previewBtn: null, engineUndo: null, engineUndoTimer: null, keyHelp: new Set() };

const draftKey = () => JSON.stringify([V.draft, V.draftName]);

function hasUnsavedChanges() {
  return V.edit !== null && V.draft !== null && V.initialDraft !== null && draftKey() !== V.initialDraft;
}

window.addEventListener("beforeunload", (e) => {
  if (hasUnsavedChanges()) {
    e.preventDefault();
    e.returnValue = "";
  }
});

function stopPreview() {
  if (V.previewAudio) {
    try { V.previewAudio.pause(); } catch (_) {}
    if (V.previewAudio._url) {
      try { URL.revokeObjectURL(V.previewAudio._url); } catch (_) {}
    }
    V.previewAudio = null;
  }
  if (V.previewBtn) {
    V.previewBtn.classList.remove("playing");
    V.previewBtn.textContent = V.previewBtn.dataset.idleText || "▶";
    V.previewBtn = null;
  }
}

async function playVoicePreview(opts, btn) {
  if (btn && V.previewBtn === btn) {
    stopPreview();
    return;
  }
  stopPreview();
  if (btn) {
    if (!btn.dataset.idleText) btn.dataset.idleText = btn.textContent;
    btn.textContent = "⏳";
    btn.classList.add("playing");
    V.previewBtn = btn;
  }
  try {
    const r = await fetch("api/voices/preview", {
      method: "POST",
      headers: {
        Authorization: "Bearer " + token,
        "Content-Type": "application/json",
      },
      // Своего текста нет: по-английски колонка читает английскую фразу, по-русски — свою.
      body: JSON.stringify(opts.text || LANG === "ru" ? opts : { ...opts, text: "Hi! I'm your voice assistant. This is how I'll sound." }),
    });
    if (!r.ok) {
      let msg = "HTTP " + r.status;
      try {
        const j = await r.json();
        if (j && j.error) msg = j.error;
      } catch (_) {}
      throw new Error(msg);
    }
    const blob = await r.blob();
    if (btn && V.previewBtn !== btn) return; // отменено пока грузилось
    const url = URL.createObjectURL(blob);
    const a = new Audio(url);
    a._url = url;
    V.previewAudio = a;
    if (btn) btn.textContent = btn.dataset.idleText.length > 2 ? $t("⏹ Остановить") : "⏹";
    a.onended = () => stopPreview();
    a.onerror = () => {
      stopPreview();
      toast($t("Не удалось воспроизвести образец"));
    };
    await a.play();
  } catch (e) {
    stopPreview();
    toast(e.message || $t("Ошибка прослушивания"));
  }
}

// ---------- статус ----------

function renderVoiceStatus(st) {
  // Имя связки в верхней полосе — из списка связок: подгрузить его один раз,
  // не дожидаясь, пока откроют «Связки».
  if (!V.data && !V.asked) {
    V.asked = true;
    loadBundles();
  }
  if (V.data && !V.edit && JSON.stringify(V.data.status) !== JSON.stringify(st)) {
    V.data.status = st;
    renderBundles();
  }
  const p = st.primary || {};
  const b = st.backup;
  let dot = "ok";
  let title = $t("Отвечает основная");
  let sub = p.engine ? engineName(p.engine) : "";
  const nm = (role) => {
    const l = V.data && V.data.library;
    const it = l && l.items.find((x) => x.id === (role === "primary" ? l.primary : l.backup));
    return it ? quo(it.name) : "";
  };
  if (st.active === "primary" && nm("primary")) {
    title = $t("Отвечает основная {name}", { name: nm("primary") });
  }
  if (st.active === "manual") {
    dot = "warn";
    title = $t("Выбрано вручную");
    sub = engineName(st.manual);
  } else if (st.active === "backup") {
    dot = "warn";
    title = $t("Отвечает запасная ") + nm("backup");
    sub = $t("Основная: ") + (p.reason || $t("недоступна")) + (p.retry_at ? $t(". Попробую её снова в ") + fmtTime(p.retry_at) : "");
  } else if (st.active === "none") {
    dot = "bad";
    title = $t("Ни одна связка не готова");
    sub = $t("Основная: ") + (p.reason || $t("недоступна")) + (b ? $t("; запасная: ") + (b.reason || $t("недоступна")) : $t("; запасной нет"));
  }
  $("vDot").className = "dot " + dot;
  $("vTitle").textContent = title;
  $("vSub").textContent = sub;
  const sw = st.last_switch;
  $("vSwitch").hidden = !sw;
  if (sw) $("vSwitch").textContent = $t("Последнее переключение в ") + fmtTime(sw.at) + ": " + sw.from + " → " + sw.to + $t(", причина: ") + sw.reason + ".";
  if (st.cooldown_s) {
    $("vRules").textContent =
      $t("Основная не подключилась, первый ответ не удался, нет ключа, кончился лимит у провайдера или лимит трат. Основную пробую снова через ") +
      Math.round(st.cooldown_s / 60) + $t(" мин.");
  }
  // Главная: карточка только когда что-то не так. Верхняя полоса: коротко.
  $("nowShort").hidden = dot === "ok";
  $("nowShort").className = "card row link " + dot;
  $("nowShortTitle").textContent = title;
  $("nowShortText").textContent = sub;
  const chip = $("tbBundle");
  const short = {
    primary: nm("primary") ? $t("Связка ") + nm("primary") : $t("Основная связка"),
    backup: $t("Запасная ") + nm("backup"),
    manual: $t("Вручную: ") + engineName(st.manual),
    none: $t("Связки не готовы"),
  }[st.active] || title;
  chip.hidden = false;
  chip.replaceChildren(el("span", undefined, "dot " + dot), el("span", short));
  chip.title = title + (sub ? ". " + sub : "");
}

// ---------- загрузка и сохранение ----------

async function loadBundles() {
  try {
    V.data = await api("GET", "api/bundles");
    renderVoiceStatus(V.data.status || {});
    renderBundles();
  } catch (e) {
    toast(e.message);
  }
}

const clone = (x) => JSON.parse(JSON.stringify(x));

const lib = () => V.data.library;
const itemById = (id) => lib().items.find((x) => x.id === id);
const roleOf = (id) => (lib().primary === id ? "primary" : lib().backup === id ? "backup" : null);

function newId() {
  let i = 1;
  while (itemById("b" + i)) i++;
  return "b" + i;
}

// id связки, "new" — новая (copyFrom — с чего скопировать).
function startEdit(id, copyFrom) {
  const src = id === "new" ? (copyFrom ? itemById(copyFrom) : null) : itemById(id);
  V.edit = id;
  V.check = null;
  V.engineUndo = null;
  clearTimeout(V.engineUndoTimer);
  const base = src || itemById(lib().primary) || lib().items[0];
  V.draft = clone(base.bundle);
  if (id === "new" && !copyFrom) V.draft.engine = "pipeline";
  V.draftName = id === "new" ? (copyFrom ? src.name + $t(" (копия)") : "") : src.name;
  V.initialDraft = draftKey();
  prefetchDraftLists();
  renderBundles();
  const nm = document.getElementById("bundleName");
  if (nm && id === "new") nm.focus();
}

function prefetchDraftLists() {
  const d = V.draft;
  if (!d) return;
  if (d.engine !== "pipeline") {
    if (VOICE[d.engine] && VOICE[d.engine].hasModels) loadModels("voice", d.engine);
    loadVoicesFor("voice", d.engine, d.model);
  } else {
    if (d.stt && d.stt.provider) loadModels("stt", d.stt.provider);
    if (d.llm && d.llm.provider) loadModels("llm", d.llm.provider);
    if (d.tts && d.tts.provider) {
      loadModels("tts", d.tts.provider);
      loadVoicesFor("tts", d.tts.provider, d.tts.model);
    }
  }
}

function voiceCacheKey(part, provider, model) {
  return part + ":" + provider + ":" + (provider === "openai" ? (model || "") : "");
}

async function loadVoicesFor(part, provider, model, search, force) {
  if (!part || !provider) return;
  const baseKey = voiceCacheKey(part, provider, model);
  const q = (search || "").trim();
  if (!q && !force && V.voicesMap[baseKey] && (V.voicesMap[baseKey].loading || V.voicesMap[baseKey].loaded)) return;
  const prev = V.voicesMap[baseKey] || { voices: [] };
  V.voicesMap[baseKey] = { loading: true, loaded: false, voices: prev.voices || [], note: prev.note || null, error: null };
  syncVoicePicker(part, provider, model);
  try {
    const qs = [];
    if (model) qs.push("model=" + encodeURIComponent(model));
    if (q) qs.push("search=" + encodeURIComponent(q));
    const url = "api/voices/" + encodeURIComponent(part) + "/" + encodeURIComponent(provider) + (qs.length ? "?" + qs.join("&") : "");
    const res = await api("GET", url);
    V.voicesMap[baseKey] = {
      loading: false,
      loaded: true,
      voices: $tItems(res.voices || []),
      note: res.note ? $t(res.note) : null,
      error: res.error || null,
    };
  } catch (e) {
    V.voicesMap[baseKey] = { loading: false, loaded: true, voices: prev.voices || [], note: null, error: e.message };
  }
  syncVoicePicker(part, provider, model);
  if (V.edit === null) renderBundles();
}

function syncVoicePicker(part, provider, model) {
  const slot = part + ":" + provider;
  const rec = V.voicePickers[slot];
  const st = V.voicesMap[voiceCacheKey(part, provider, model)];
  if (!rec || !rec.pk || !rec.pk.updatePicker || !st) return;
  rec.pk.updatePicker({
    items: st.voices || [],
    loading: !!st.loading,
    error: st.error || null,
    sourceNote: st.note || null,
  });
  if (rec.hintEl && st.note) rec.hintEl.textContent = st.note;
}

function voicePicker(id, part, provider, model, value, onChange, fallbackHint, getSettings) {
  const k = voiceCacheKey(part, provider, model);
  const st = V.voicesMap[k];
  const items = (st && st.voices) || [];
  const canPreview = provider !== "chatgpt" && provider !== "chatgpt_dot";
  const makeReq = (voiceId, customText) => {
    const req = { part, provider, model: model || null, voice: voiceId || null };
    if (customText) req.text = customText;
    if (getSettings) {
      const s = getSettings();
      if (s) req.settings = s;
    }
    return req;
  };
  let curVal = value || null;
  const pk = picker({
    id,
    kind: "voice",
    value,
    items,
    loading: !!(st && st.loading),
    error: (st && st.error) || null,
    sourceNote: (st && st.note) || null,
    emptyManualHint: fallbackHint || $t("ID голоса"),
    onOpen: () => loadVoicesFor(part, provider, model),
    onRetry: () => loadVoicesFor(part, provider, model, "", true),
    onSearch: provider === "elevenlabs" ? (q) => loadVoicesFor(part, provider, model, q, true) : null,
    onPreview: canPreview ? (item, pbtn) => playVoicePreview(makeReq(item.id, null), pbtn) : null,
    onChange: (x) => {
      curVal = x;
      onChange(x);
    },
  });
  const wrap = el("div");
  wrap.append(pk);
  if (canPreview) {
    const bar = el("div", undefined, "voice-preview-row");
    const playBtn = el("button", $t("▶ Прослушать"), "secondary pk-play-inline");
    playBtn.type = "button";
    playBtn.onclick = () => playVoicePreview(makeReq(curVal, null), playBtn);
    const customLink = el("button", $t("Свой текст…"), "ghost");
    customLink.type = "button";
    const customBox = el("div", undefined, "inline");
    customBox.hidden = true;
    const customInp = el("input");
    customInp.type = "text";
    customInp.maxLength = 200;
    customInp.placeholder = $t("Фраза для прослушивания (до 200 символов)");
    const customGo = el("button", $t("Прослушать"), "secondary");
    customGo.type = "button";
    customGo.onclick = () => playVoicePreview(makeReq(curVal, customInp.value.trim()), customGo);
    customBox.append(customInp, customGo);
    customLink.onclick = () => {
      customBox.hidden = !customBox.hidden;
      if (!customBox.hidden) customInp.focus();
    };
    bar.append(playBtn, customLink);
    wrap.append(bar, customBox);
  }
  const f = field($t("Голос"), wrap, (st && st.note) || fallbackHint || "");
  const hintEl = f.querySelector(".hint:not(.warnline)");
  V.voicePickers[part + ":" + provider] = { pk, hintEl };
  if (!st) loadVoicesFor(part, provider, model);
  return f;
}

function lookupVoiceName(part, provider, model, id) {
  if (!id) return null;
  const k = voiceCacheKey(part, provider, model);
  const st = V.voicesMap[k];
  if (!st) {
    loadVoicesFor(part, provider, model);
    return short(id);
  }
  const v = (st.voices || []).find((x) => x.id === id);
  return v ? v.name : short(id);
}

async function loadModels(part, provider, force) {
  if (!part || !provider) return;
  const k = part + ":" + provider;
  if (!force && V.models[k] && (V.models[k].loading || V.models[k].loaded)) return;
  V.models[k] = { loading: true, loaded: false, models: [], default: "", source: "builtin", error: null };
  syncModelPicker(k);
  try {
    const res = await api("GET", "api/models/" + encodeURIComponent(part) + "/" + encodeURIComponent(provider));
    V.models[k] = {
      loading: false,
      loaded: true,
      models: $tItems(res.models || []),
      default: res.default || "",
      source: res.source || "builtin",
      error: res.error || null,
    };
  } catch (e) {
    V.models[k] = { loading: false, loaded: true, models: [], default: "", source: "builtin", error: e.message };
  }
  syncModelPicker(k);
  if (V.edit === null) renderBundles();
}

function syncModelPicker(k) {
  const pk = V.modelPickers[k];
  const st = V.models[k];
  if (!pk || !pk.updatePicker || !st) return;
  const defItem = (st.models || []).find((m) => m.id === st.default);
  pk.updatePicker({
    items: st.models || [],
    defaultId: st.default || null,
    defaultName: defItem ? defItem.name : (st.default || null),
    loading: !!st.loading,
    error: st.error && !(st.models || []).length ? st.error : null,
    sourceNote: st.source === "builtin" && st.error ? $t("Список из программы, ваш ключ не спрошен: ") + st.error : null,
  });
}

function modelPicker(id, part, provider, value, onChange) {
  const k = part + ":" + provider;
  const st = V.models[k];
  const items = (st && st.models) || [];
  const defId = (st && st.default) || null;
  const defItem = items.find((m) => m.id === defId);
  const pk = picker({
    id,
    kind: "model",
    value,
    items,
    defaultId: defId,
    defaultName: defItem ? defItem.name : defId,
    loading: !!(st && st.loading),
    error: st && st.error && !items.length ? st.error : null,
    sourceNote: st && st.source === "builtin" && st.error ? $t("Список из программы, ваш ключ не спрошен: ") + st.error : null,
    onOpen: () => loadModels(part, provider),
    onRetry: () => loadModels(part, provider, true),
    onChange,
  });
  V.modelPickers[k] = pk;
  if (!st) loadModels(part, provider);
  return pk;
}

function modelName(part, provider, id) {
  if (!id) return null;
  const k = part + ":" + provider;
  const st = V.models[k];
  if (!st) {
    loadModels(part, provider);
    return id;
  }
  const it = (st.models || []).find((m) => m.id === id);
  return it && it.name ? it.name : id;
}

function cancelEdit() {
  stopPreview();
  V.edit = null;
  V.draft = null;
  V.initialDraft = null;
  V.engineUndo = null;
  clearTimeout(V.engineUndoTimer);
  V.check = null;
  renderBundles();
}

async function saveLibrary(l, okText) {
  V.busy = true;
  renderBundles();
  let ok = false;
  try {
    V.data = await api("POST", "api/bundles", l);
    if (okText) toast(okText);
    ok = true;
  } catch (e) {
    toast(e.message);
  }
  V.busy = false;
  renderVoiceStatus(V.data.status || {});
  renderBundles();
  return ok;
}

async function saveEdit() {
  const name = (V.draftName || "").trim();
  if (!name) {
    toast($t("Дайте связке имя"));
    const nm = document.getElementById("bundleName");
    if (nm) nm.focus();
    return;
  }
  const l = clone(lib());
  if (V.edit === "new") l.items.push({ id: newId(), name, bundle: V.draft });
  else {
    const it = l.items.find((x) => x.id === V.edit);
    it.name = name;
    it.bundle = V.draft;
  }
  const inUse = V.edit !== "new" && roleOf(V.edit);
  const saved = await saveLibrary(l, inUse ? $t("Сохранено. Действует со следующего разговора") : $t("Связка сохранена"));
  if (saved) {
    V.edit = null;
    V.draft = null;
    V.initialDraft = null;
    V.engineUndo = null;
    V.check = null;
    renderBundles();
  }
}

// Назначить связку основной или запасной ("" — без запасной).
async function setRole(role, id) {
  const l = clone(lib());
  if (role === "primary") {
    if (id === l.primary) return;
    if (l.backup === id) l.backup = l.primary; // поменять местами
    l.primary = id;
  } else {
    if (id && id === l.primary) return toast($t("Эта связка уже основная"));
    l.backup = id || null;
  }
  const it = id && itemById(id);
  await saveLibrary(
    l,
    role === "primary"
      ? $t("Основная: ") + it.name + $t(". Со следующего разговора")
      : id
        ? $t("Запасная: ") + it.name
        : $t("Запасной нет")
  );
}

async function removeItem(id) {
  if (roleOf(id)) return toast($t("Связка назначена основной или запасной: сначала выберите другую"));
  const it = itemById(id);
  if (!confirm($t("Удалить связку «") + it.name + QR + "?")) return;
  const l = clone(lib());
  l.items = l.items.filter((x) => x.id !== id);
  await saveLibrary(l, $t("Связка удалена"));
}

async function runCheck(bundle) {
  V.busy = true;
  V.check = { running: true };
  renderBundles();
  try {
    V.check = await api("POST", "api/bundles/check", { bundle });
  } catch (e) {
    V.check = { ok: false, steps: [{ part: "check", ok: false, detail: e.message }] };
  }
  V.busy = false;
  renderBundles();
}

// ---------- карточки связок ----------

function renderBundles() {
  const box = $("bundles");
  if (!V.data || !V.data.library) return;
  const ae = document.activeElement;
  const focusId = ae && ae.id && box.contains(ae) ? ae.id : null;
  const selStart = focusId && typeof ae.selectionStart === "number" ? ae.selectionStart : null;
  const selEnd = focusId && typeof ae.selectionEnd === "number" ? ae.selectionEnd : null;
  const scrollY = typeof window.scrollY === "number" ? window.scrollY : 0;

  const parts = [rolesCard()];
  const head = el("div", undefined, "lib-head");
  head.append(el("h2", $t("Мои связки")));
  const add = el("button", $t("+ Новая связка"), "ghost");
  add.disabled = V.edit !== null || V.busy;
  add.onclick = () => startEdit("new");
  head.append(add);
  parts.push(head);
  // Карточки связок сеткой (на ноутбуке две колонки); редактируемая — во всю ширину.
  const grid = el("div", undefined, "lib-grid");
  if (V.edit === "new") {
    const sec = el("section", undefined, "card bundle editing");
    sec.append(el("h2", $t("Новая связка")), editor("new"));
    grid.append(sec);
  }
  const order = (x) => (x.id === lib().primary ? 0 : x.id === lib().backup ? 1 : 2);
  lib()
    .items.slice()
    .sort((a, b) => order(a) - order(b))
    .forEach((it) => grid.append(card(it)));
  parts.push(grid);
  box.replaceChildren(...parts);

  if (focusId) {
    const next = document.getElementById(focusId);
    if (next && typeof next.focus === "function") {
      next.focus({ preventScroll: true });
      if (selStart !== null && typeof next.setSelectionRange === "function") {
        try { next.setSelectionRange(selStart, selEnd); } catch (_) {}
      }
    }
  }
  if (scrollY && typeof window.scrollTo === "function") {
    try { window.scrollTo(window.scrollX || 0, scrollY); } catch (_) {}
  }
}

// Строки «Основная [выбор]» и «Запасная [выбор]»: применяются сразу.
function rolesCard() {
  const sec = el("section", undefined, "card roles");
  const items = lib().items;
  const row = (title, sub, ctrl) => {
    const r = el("div", undefined, "set-row");
    const t = el("div", undefined, "set-text");
    t.append(el("div", title, "set-title"), el("div", sub, "set-sub"));
    r.append(t, ctrl);
    return r;
  };
  const sel = (role) => {
    const s = el("select");
    s.setAttribute("aria-label", ROLE[role] + $t(" связка"));
    if (role === "backup") {
      const o = el("option", $t("Нет"));
      o.value = "";
      s.append(o);
    }
    items.forEach((it) => {
      if (role === "backup" && it.id === lib().primary) return;
      const o = el("option", it.name);
      o.value = it.id;
      s.append(o);
    });
    s.value = (role === "primary" ? lib().primary : lib().backup) || "";
    s.disabled = V.busy || V.edit !== null;
    s.onchange = () => setRole(role, s.value);
    return s;
  };
  sec.append(
    row($t("Основная связка"), $t("Отвечает на каждый разговор."), sel("primary")),
    row($t("Запасная связка"), $t("Включается, если основная не ответила: нет связи, нет ключа, кончился лимит."), sel("backup"))
  );
  if (!V.data.stored) {
    sec.append(el("p", $t("Сейчас связки взяты из dotvoice.toml. Любое изменение здесь сохранит их на колонке."), "muted"));
  }
  return sec;
}

function badges(it) {
  const st = (V.data && V.data.status) || {};
  const role = roleOf(it.id);
  const out = [];
  if (role) out.push(el("span", ROLE[role].toLowerCase(), "badge role-" + role));
  const s = role ? st[role] : null;
  if (role && st.active === role) out.push(el("span", $t("отвечает"), "badge ok"));
  else if (s && !s.ok) out.push(el("span", $t("недоступна"), "badge bad"));
  else if (!role && ((V.data.item_problems || {})[it.id] || []).length) out.push(el("span", $t("не готова"), "badge bad"));
  return out;
}

function card(it) {
  const sec = el("section", undefined, "card bundle" + (roleOf(it.id) ? " assigned" : ""));
  const head = el("div", undefined, "row");
  const title = el("div", undefined, "bhead");
  title.append(el("h2", it.name), ...badges(it));
  head.append(title);
  sec.append(head);
  if (V.edit === it.id) {
    sec.classList.add("editing");
    sec.append(editor(it.id));
    return sec;
  }
  const b = it.bundle;
  sec.append(summary(b));
  const role = roleOf(it.id);
  const st = (V.data.status || {})[role] || {};
  const probs = role && st.problems ? st.problems : (V.data.item_problems || {})[it.id] || [];
  // Одна строка на причину: «Нет ключа OPENAI_API_KEY — распознавание, модель, озвучка».
  const groups = new Map();
  const addProblem = (text, part) => {
    if (!text) return;
    if (!groups.has(text)) groups.set(text, []);
    if (part && !groups.get(text).includes(part)) groups.get(text).push(part);
  };
  probs.forEach((p) =>
    typeof p === "string" ? addProblem(p) : addProblem(p.text || "", p.part && PART[p.part] ? PART[p.part].toLowerCase() : "")
  );
  if (role && st.down && st.reason && !groups.has(st.reason)) addProblem(st.reason);
  groups.forEach((parts, text) => {
    const t = text.charAt(0).toUpperCase() + text.slice(1);
    sec.append(el("p", "⚠ " + t + (parts.length ? " — " + parts.join(", ") : ""), "warnline"));
  });
  const act = el("div", undefined, "actions");
  const locked = V.edit !== null || V.busy;
  const btn = (text, cls, fn) => {
    const x = el("button", text, cls);
    x.disabled = locked;
    x.onclick = fn;
    act.append(x);
  };
  btn($t("Изменить"), "secondary", () => startEdit(it.id));
  btn($t("Проверить"), "secondary", () => {
    V.checkFor = it.id;
    runCheck(b);
  });
  if (role !== "primary") btn($t("Сделать основной"), "secondary", () => setRole("primary", it.id));
  if (!role && lib().backup !== it.id) btn($t("Сделать запасной"), "secondary", () => setRole("backup", it.id));
  btn($t("Копия"), "secondary", () => startEdit("new", it.id));
  if (!role) btn($t("Удалить"), "secondary danger", () => removeItem(it.id));
  sec.append(act);
  if (V.check && V.checkFor === it.id && V.edit === null) sec.append(checkView());
  return sec;
}

function summary(b) {
  const w = el("div", undefined, "summary");
  if (b.engine !== "pipeline") {
    const v = VOICE[b.engine] || { name: b.engine };
    w.append(el("div", $t("Голос целиком"), "kind"));
    const mName = b.model ? modelName("voice", b.engine, b.model) : null;
    const line = [v.name, mName, b.voice && $t("голос ") + lookupVoiceName("voice", b.engine, b.model, b.voice)].filter(Boolean).join(" · ");
    w.append(el("div", line, "line"));
    const s = v.search === "self" ? $t("ищет сам") : b.search ? $t("поиск включён") : $t("без поиска");
    w.append(el("div", s, "sub"));
    return w;
  }
  w.append(el("div", $t("Сборка из трёх частей"), "kind"));
  const chain = el("ol", undefined, "chain");
  const li = (n, t, d) => {
    const x = el("li");
    x.append(el("span", n, "n"), el("span", t, "t"), el("span", d, "d"));
    return x;
  };
  const llmHost = ((V.data.keys || {}).toml || {}).llm_host;
  const llmLabel = b.llm.provider === "local"
    ? [$t("Свой сервер"), llmHost, modelName("llm", b.llm.provider, b.llm.model), b.llm.search ? $t("поиск") : $t("без поиска")].filter(Boolean).join(" · ")
    : [b.llm.provider === "anthropic" ? null : LLM[b.llm.provider] ? LLM[b.llm.provider].name : b.llm.provider, modelName("llm", b.llm.provider, b.llm.model) || (LLM[b.llm.provider] || {}).name, b.llm.search ? $t("поиск") : $t("без поиска")].filter(Boolean).join(" · ");
  chain.append(
    li("1", $t("Распознавание"), [STT[b.stt.provider] ? STT[b.stt.provider].name : b.stt.provider, modelName("stt", b.stt.provider, b.stt.model)].filter(Boolean).join(" · ")),
    li("2", $t("Модель"), llmLabel),
    li("3", $t("Озвучка"), [TTS[b.tts.provider] ? TTS[b.tts.provider].name : b.tts.provider, modelName("tts", b.tts.provider, b.tts.model), b.tts.voice && $t("голос ") + lookupVoiceName("tts", b.tts.provider, b.tts.model, b.tts.voice)].filter(Boolean).join(" · "))
  );
  w.append(chain);
  return w;
}

const short = (s) => (s && s.length > 14 ? s.slice(0, 6) + "…" + s.slice(-4) : s);

// ---------- редактор ----------

function keyFor(part, provider) {
  const k = (V.data.keys || {})[part] || {};
  return k[provider];
}

function keyLine(ks) {
  if (!ks) return el("p", "", "keyline");
  if (!ks.env) return el("p", $t("Ключ не нужен"), "keyline");
  if (ks.present) return el("p", $t("✓ Ключ ") + ks.env + $t(" есть"), "keyline ok");
  const p = el("p", "", "keyline bad");
  p.append(el("b", $t("Нет ключа ") + ks.env + "."));
  // Как добавить ключ — один раз на редактор, дальше только сама строка.
  if (!V.keyHelp.has(ks.env)) {
    V.keyHelp.add(ks.env);
    p.append(document.createTextNode($t(" Добавьте его в .env рядом с dotvoice и перезапустите dotvoice; колонку перезапускать не нужно.")));
  }
  return p;
}

function seg(options, value, onPick, label, disabled) {
  const g = el("div", undefined, "seg");
  if (label) g.setAttribute("aria-label", label);
  g.setAttribute("role", "radiogroup");
  const btns = [];
  options.forEach(([v, t], idx) => {
    const b = el("button", t);
    b.type = "button";
    b.disabled = !!disabled;
    b.setAttribute("role", "radio");
    const isSel = v === value;
    b.setAttribute("aria-checked", String(isSel));
    b.tabIndex = isSel ? 0 : -1;
    if (isSel) b.className = "on";
    b.onclick = () => { if (!disabled) onPick(v); };
    b.onkeydown = (e) => {
      if (disabled) return;
      let next = null;
      if (e.key === "ArrowRight" || e.key === "ArrowDown") next = (idx + 1) % options.length;
      else if (e.key === "ArrowLeft" || e.key === "ArrowUp") next = (idx - 1 + options.length) % options.length;
      if (next !== null) {
        e.preventDefault();
        onPick(options[next][0]);
        if (btns[next]) btns[next].focus();
      }
    };
    btns.push(b);
    g.append(b);
  });
  if (!btns.some((b) => b.tabIndex === 0) && btns[0]) btns[0].tabIndex = 0;
  return g;
}

let fieldSeq = 0;
function field(label, control, hint) {
  const isNative = control && (control.tagName === "INPUT" || control.tagName === "SELECT" || control.tagName === "TEXTAREA");
  const f = el(isNative ? "label" : "div", undefined, "field");
  const lbl = el("span", label, "lbl");
  if (!isNative) {
    lbl.id = "fld-lbl-" + ++fieldSeq;
    const cb = control && control.querySelector ? control.querySelector("[role=combobox]") : null;
    if (cb) cb.setAttribute("aria-labelledby", lbl.id);
  }
  f.append(lbl, control);
  if (hint) f.append(el("span", hint, "hint"));
  return f;
}

function select(map, value, onChange, allowToml) {
  const s = el("select");
  Object.entries(map).forEach(([k, v]) => {
    if (v.tomlOnly && k !== allowToml && k !== value) return;
    const o = el("option", v.name);
    o.value = k;
    s.append(o);
  });
  s.value = value;
  s.onchange = () => onChange(s.value);
  return s;
}

function slider(label, value, def, min, max, stepv, onChange, hint) {
  const wrap = el("div", undefined, "slider");
  const top = el("div", undefined, "row");
  const out = el("span", "", "val");
  const show = (v) => (out.textContent = v === null || v === undefined ? $t("по умолчанию (") + def + ")" : String(v));
  top.append(el("span", label, "lbl"), out);
  const r = el("input");
  r.type = "range";
  r.min = min;
  r.max = max;
  r.step = stepv;
  r.value = value === null || value === undefined ? def : value;
  r.setAttribute("aria-label", label);
  r.oninput = () => {
    const v = Number(r.value);
    show(v);
    onChange(v);
  };
  show(value);
  wrap.append(top, r);
  if (hint) wrap.append(el("span", hint, "hint"));
  return wrap;
}

function editor(id) {
  V.keyHelp = new Set();
  const d = V.draft;
  const f = el("div", undefined, "editor");
  const rerender = () => renderBundles();
  const nm = el("input");
  nm.id = "bundleName";
  nm.type = "text";
  nm.maxLength = 60;
  nm.placeholder = $t("Например: Быстрая, Красивый голос, Дешёвая");
  nm.value = V.draftName || "";
  nm.oninput = () => (V.draftName = nm.value);
  f.append(field($t("Название связки"), nm));
  f.append(
    seg(
      [["pipeline", $t("Распознавание → модель → озвучка")], ["voice", $t("Голос целиком")]],
      d.engine === "pipeline" ? "pipeline" : "voice",
      (v) => {
        if (v === "pipeline") d.engine = "pipeline";
        else if (d.engine === "pipeline") d.engine = "chatgpt";
        rerender();
      },
      $t("тип связки")
    ),
    el(
      "p",
      d.engine === "pipeline"
        ? $t("Каждую часть выбираете сами: кто слушает, кто думает, кто говорит.")
        : $t("Один сервис слушает, думает и говорит. Самая быстрая реакция."),
      "muted"
    )
  );
  f.append(d.engine === "pipeline" ? pipelineEditor(d, rerender) : voiceEditor(d, rerender));

  const act = el("div", undefined, "actions sticky");
  const save = el("button", V.busy ? $t("Сохраняю…") : $t("Сохранить"));
  save.disabled = V.busy;
  save.onclick = saveEdit;
  const chk = el("button", V.check && V.check.running ? $t("Проверяю…") : $t("Проверить"), "secondary");
  chk.disabled = V.busy;
  chk.onclick = () => {
    V.checkFor = id;
    runCheck(clone(d));
  };
  const cancel = el("button", $t("Отмена"), "ghost");
  cancel.onclick = cancelEdit;
  act.append(save, chk, cancel);
  f.append(act);
  f.append(el("p", (d.engine === "pipeline"
    ? $t("Проверка: короткая фраза озвучивается, распознаётся, модель отвечает, ответ играет здесь, в браузере. Стоит доли цента.")
    : $t("Проверка: колонка задаёт сервису короткий вопрос, ответ играет здесь, в браузере. Стоит доли цента."))
    + $t(" Сохранение действует со следующего разговора, без перезапуска."), "muted"));
  if (V.check && V.checkFor === id) f.append(checkView());
  return f;
}

function voiceEditor(d, rerender) {
  const w = el("div", undefined, "block");
  const list = el("div", undefined, "options");
  Object.entries(VOICE).forEach(([k, v]) => {
    const o = el("button", undefined, "option" + (d.engine === k ? " on" : ""));
    o.type = "button";
    o.setAttribute("aria-pressed", String(d.engine === k));
    o.append(el("span", v.name, "t"), el("span", v.sub, "d"));
    const ks = (((V.data.keys || {}).voice || {})[k] || []).find((x) => !x.present);
    if (ks) o.append(el("span", "⚠ " + (ks.note || $t("нет ключа ") + ks.env), "d bad"));
    o.onclick = () => {
      if (d.engine !== k) {
        const had = d.model || d.voice || d.thinking;
        if (had) {
          V.engineUndo = {
            engine: d.engine,
            model: d.model,
            voice: d.voice,
            thinking: d.thinking,
            targetName: v.name,
          };
          clearTimeout(V.engineUndoTimer);
          V.engineUndoTimer = setTimeout(() => {
            V.engineUndo = null;
            const bar = document.getElementById("v-engine-undo");
            if (bar && bar.parentNode) bar.parentNode.removeChild(bar);
          }, 5000);
        } else {
          V.engineUndo = null;
        }
        d.engine = k;
        d.model = null;
        d.voice = null;
        d.thinking = null;
      }
      rerender();
    };
    list.append(o);
  });
  w.append(list);
  if (V.engineUndo) {
    const undo = V.engineUndo;
    const bar = el("div", undefined, "undo-bar");
    bar.id = "v-engine-undo";
    bar.append(el("span", $t("Модель и голос сброшены: у ") + undo.targetName + $t(" они свои")));
    const ub = el("button", $t("Вернуть"), "ghost");
    ub.type = "button";
    ub.onclick = () => {
      d.engine = undo.engine;
      d.model = undo.model;
      d.voice = undo.voice;
      d.thinking = undo.thinking;
      V.engineUndo = null;
      clearTimeout(V.engineUndoTimer);
      rerender();
    };
    bar.append(ub);
    w.append(bar);
  }
  const v = VOICE[d.engine];
  if (!v) return w;
  if (v.own) {
    w.append(el("p", $t("Голос, поиск и навыки настраиваются у самого Бота."), "muted"));
  }
  if (v.hasModels) {
    w.append(field($t("Модель"), modelPicker("ed-voice-model", "voice", d.engine, d.model, (x) => {
      d.model = x;
      if (d.engine === "gemini_live") rerender();
    }), v.modelHint));
  }
  if (!v.own) w.append(voicePicker("ed-voice-voice", "voice", d.engine, d.model, d.voice, (x) => (d.voice = x)));
  if (d.engine === "gemini_live") {
    const gm = V.models["voice:gemini_live"];
    const curId = d.model || (gm && gm.default) || "";
    const curItem = gm && (gm.models || []).find((m) => m.id === curId);
    const noThink = curItem && curItem.supports_thinking === false;
    w.append(
      field(
        $t("Уровень размышлений"),
        seg([["", $t("Как у модели")], ["low", $t("Быстро")], ["medium", $t("Средне")], ["high", $t("Глубоко")]], noThink ? "" : (d.thinking || ""), (x) => { d.thinking = x; rerender(); }, $t("уровень размышлений"), noThink),
        noThink ? $t("Эта модель не поддерживает выбор уровня") : $t("Для голоса лучше «Как у модели» или «Быстро».")
      )
    );
  }
  if (v.search === "self") {
    w.append(el("p", $t("Поиск в интернете: ChatGPT ищет сам, настраивать не нужно."), "muted"));
  } else if (!v.own) {
    w.append(toggle(v.search === "google" ? $t("Поиск Google") : $t("Поиск в интернете"), d.search, (x) => (d.search = x)));
    if (v.search === "tool") w.append(keyLine((V.data.keys || {}).search));
  }
  const ks = ((V.data.keys || {}).voice || {})[d.engine] || [];
  ks.forEach((k) => w.append(k.note && !k.present ? el("p", "⚠ " + k.note, "keyline bad") : keyLine(k)));
  return w;
}

function toggle(label, value, onChange) {
  const l = el("label", undefined, "row toggle");
  const sw = el("span", undefined, "switch");
  const i = el("input");
  i.type = "checkbox";
  i.checked = !!value;
  i.onchange = () => onChange(i.checked);
  sw.append(i, el("span"));
  l.append(el("span", label), sw);
  return l;
}

function step(n, title, body) {
  const s = el("div", undefined, "step");
  const h = el("div", undefined, "stephead");
  h.append(el("span", n, "n"), el("h3", title));
  s.append(h, body);
  return s;
}

function pipelineEditor(d, rerender) {
  const w = el("div", undefined, "steps");
  const toml = (V.data.keys || {}).toml || {};

  // 1. Распознавание
  const s1 = el("div");
  s1.append(
    field($t("Сервис"), select(STT, d.stt.provider, (v) => { d.stt.provider = v; d.stt.model = null; rerender(); }, toml.stt)),
    field($t("Модель"), modelPicker("ed-stt-model", "stt", d.stt.provider, d.stt.model, (x) => (d.stt.model = x))),
    keyLine(keyFor("stt", d.stt.provider))
  );

  // 2. Модель
  const L = LLM[d.llm.provider] || {};
  const s2 = el("div");
  s2.append(
    field($t("Сервис"), select(LLM, d.llm.provider, (v) => { d.llm.provider = v; d.llm.model = null; d.llm.effort = null; rerender(); }, toml.llm)),
    field($t("Модель"), modelPicker("ed-llm-model", "llm", d.llm.provider, d.llm.model, (x) => (d.llm.model = x))),
    toggle($t("Поиск в интернете"), d.llm.search, (x) => { d.llm.search = x; rerender(); })
  );
  if (d.llm.search) {
    s2.append(el("p", L.search === "self" ? $t("Модель ищет сама, отдельный ключ не нужен.") : $t("Поиск через отдельный сервис из [web_search]."), "muted"));
    // Тот же ключ, что у модели, — строку не повторяем.
    const sk = (V.data.keys || {}).search;
    const lk = keyFor("llm", d.llm.provider);
    if (L.search !== "self" && !(sk && lk && sk.env === lk.env)) s2.append(keyLine(sk));
  }
  if (d.llm.provider === "anthropic") {
    const more = el("details", undefined, "more");
    more.append(el("summary", $t("Дополнительно")));
    more.append(
      field(
        $t("Глубина размышлений"),
        seg([["low", $t("Быстро")], ["medium", $t("Средне")], ["high", $t("Глубоко")]], d.llm.effort || "low", (v) => { d.llm.effort = v; rerender(); }, $t("глубина")),
        $t("Для голоса лучше «Быстро»: ответ начинается раньше.")
      )
    );
    more.open = !!d.llm.effort && d.llm.effort !== "low";
    s2.append(more);
  }
  s2.append(keyLine(keyFor("llm", d.llm.provider)));

  // 3. Озвучка
  const T = TTS[d.tts.provider] || {};
  const t = d.tts;
  const s3 = el("div");
  const vWrap = el("div");
  vWrap.id = "v-tts-voice-wrap";
  const getTtsSettings = () => t.provider === "elevenlabs" ? {
    stability: t.stability,
    similarity: t.similarity,
    style: t.style,
    speed: t.speed,
  } : (t.speed != null ? { speed: t.speed } : null);
  const renderTtsVoice = () => {
    vWrap.replaceChildren(voicePicker("ed-tts-voice", "tts", t.provider, t.model, t.voice, (x) => (t.voice = x), T.voiceHint, getTtsSettings));
  };
  renderTtsVoice();
  s3.append(
    field($t("Сервис"), select(TTS, t.provider, (v) => { t.provider = v; t.model = null; t.voice = null; rerender(); }, toml.tts)),
    field($t("Модель"), modelPicker("ed-tts-model", "tts", t.provider, t.model, (x) => {
      t.model = x;
      if (t.provider === "openai") renderTtsVoice();
    })),
    vWrap
  );
  s3.append(slider($t("Скорость"), t.speed, 1, 0.7, 1.2, 0.05, (v) => (t.speed = v)));
  if (t.provider === "elevenlabs") s3.append(intonation(t, rerender));
  s3.append(keyLine(keyFor("tts", t.provider)));

  w.append(step("1", $t("Распознавание речи"), s1), step("2", $t("Модель"), s2), step("3", $t("Озвучка"), s3));
  return w;
}

function tagsOn(t) {
  if (t.tags === true || t.tags === false) return t.tags;
  const m = t.model || "eleven_v4_turbo";
  return m.startsWith("eleven_v3") || m.startsWith("eleven_v4");
}

function intonation(t, rerender) {
  const box = el("div", undefined, "sub-block");
  box.append(el("h4", $t("Интонации")));
  box.append(
    field(
      $t("Теги интонации"),
      seg([["auto", $t("Авто")], ["on", $t("Вкл")], ["off", $t("Выкл")]], t.tags === true ? "on" : t.tags === false ? "off" : "auto",
        (v) => { t.tags = v === "on" ? true : v === "off" ? false : null; rerender(); }, $t("теги")),
      tagsOn(t)
        ? $t("Модель ставит [laughs], [sighs], [whispers] там, где это к месту. Сила естественная, без перебора.")
        : $t("Эта модель тегов не понимает: они вырезаются до озвучки.")
    )
  );
  if (tagsOn(t)) {
    box.append(
      field(
        $t("Выразительность"),
        seg([["medium", $t("Естественно")], ["low", $t("Сдержанно")]], t.expressiveness || "medium", (v) => { t.expressiveness = v; rerender(); }, $t("выразительность"))
      )
    );
  }
  const def = (t.expressiveness || "medium") === "low" ? 0.65 : 0.5;
  const fine = el("details", undefined, "more");
  fine.append(el("summary", $t("Тонкая настройка голоса")));
  fine.append(
    slider($t("Стабильность"), t.stability, def, 0, 1, 0.05, (v) => (t.stability = v), $t("Ниже — живее и эмоциональнее, выше — ровнее.")),
    slider($t("Похожесть на образец"), t.similarity, 0.75, 0, 1, 0.05, (v) => (t.similarity = v)),
    slider($t("Стиль"), t.style, 0, 0, 1, 0.05, (v) => (t.style = v), $t("Только у старых моделей. Высокие значения звучат наигранно."))
  );
  const reset = el("button", $t("Сбросить к рекомендованным"), "ghost");
  reset.type = "button";
  reset.onclick = () => {
    t.stability = t.similarity = t.style = t.speed = null;
    rerender();
  };
  fine.append(reset);
  fine.open = t.stability !== null || t.similarity !== null || t.style !== null;
  box.append(fine);
  return box;
}

// ---------- результат проверки ----------

function checkView() {
  const c = V.check;
  const w = el("div", undefined, "check");
  if (c.running) {
    w.append(el("p", $t("Проверяю связку…"), "muted"));
    return w;
  }
  w.append(el("p", c.ok ? $t("✓ Связка работает") : $t("✗ Связка не прошла проверку"), c.ok ? "ok big" : "bad big"));
  const ul = el("ul", undefined, "list");
  const names = { tts: $t("Озвучка"), stt: $t("Распознавание"), llm: $t("Модель"), say: $t("Ответ голосом"), voice: $t("Подключение"), first_audio: $t("Первый звук"), keys: $t("Ключи"), bundle: $t("Настройки"), check: $t("Проверка") };
  (c.steps || []).forEach((s) => {
    const li = el("li");
    const d = el("div");
    d.append(el("div", (s.ok ? "✓ " : "✗ ") + (names[s.part] || s.part)), el("div", s.detail || "", "sub"));
    li.append(d, el("span", s.ms ? s.ms + $t(" мс") : "", "sub"));
    ul.append(li);
  });
  w.append(ul);
  if (c.audio) {
    const bytes = Uint8Array.from(atob(c.audio), (ch) => ch.charCodeAt(0));
    const a = el("audio");
    a.controls = true;
    a.src = URL.createObjectURL(new Blob([bytes], { type: "audio/wav" }));
    w.append(a);
  }
  return w;
}

// ---------- вкладки ----------

const TABS = { main: "tabMain", alarms: "tabAlarms", voice: "tabVoice", talk: "tabTalk", recog: "tabRecog", model: "tabModel", night: "tabNight", radio: "tabRadio", music: "tabMusic", spend: "tabSpend", journal: "tabJournal", res: "tabRes", system: "tabSystem", keys: "tabKeys" };

function showTab(name) {
  if (!TABS[name]) name = "main";
  if (name !== "voice" && hasUnsavedChanges()) {
    if (!confirm($t("Есть несохранённые изменения. Выйти без сохранения?"))) return;
    cancelEdit();
  }
  document.querySelectorAll("#tabs button[data-tab]").forEach((b) => {
    b.className = b.dataset.tab === name ? "on" : "";
    b.setAttribute("aria-selected", String(b.dataset.tab === name));
  });
  Object.entries(TABS).forEach(([k, id]) => ($(id).hidden = name !== k));
  window.scrollTo(0, 0);
  document.body.classList.remove("nav-open");
  $("navShade").hidden = true;
  $("navBtn").setAttribute("aria-expanded", "false");
  if (name === "spend" && typeof loadSpend === "function") loadSpend();
  if (["talk", "recog", "model", "night", "spend"].includes(name) && typeof loadSettings === "function") loadSettings();
  if (name === "voice" && !V.edit) loadBundles();
  if (name === "radio") loadRadio();
  if (name === "alarms" && typeof loadAlarms === "function") loadAlarms();
  if (name === "music" && typeof loadMusic === "function") loadMusic();
  if (name !== "music" && typeof stopMusicPoll === "function") stopMusicPoll();
  if (name === "journal") loadJournal();
  if (name === "res" && typeof loadRes === "function") loadRes();
  if (name !== "res" && typeof stopRes === "function") stopRes();
  if (name === "system" && typeof loadClockTab === "function") loadClockTab();
  if (name === "keys" && typeof loadKeys === "function") loadKeys(true);
  if (location.hash !== "#" + name) history.replaceState(null, "", name === "main" ? "#" : "#" + name);
}

document.querySelectorAll("#tabs button[data-tab]").forEach((b) => (b.onclick = () => showTab(b.dataset.tab)));
$("nowShort").onclick = () => showTab("voice");
$("resetBundles").onclick = () =>
  confirm($t("Удалить все свои связки и вернуть основную и запасную из dotvoice.toml?")) &&
  api("DELETE", "api/bundles")
    .then((d) => {
      V.data = d;
      V.edit = null;
      renderVoiceStatus(d.status || {});
      renderBundles();
      toast($t("Связки из dotvoice.toml"));
    })
    .catch((e) => toast(e.message));
document.addEventListener("DOMContentLoaded", () =>
  showTab(location.hash.slice(1) || "main")
);
// Назад/вперёд в браузере и ссылки вида #spend.
window.addEventListener("hashchange", () => {
  const n = location.hash.slice(1) || "main";
  if (!$("tabs").querySelector('button.on[data-tab="' + n + '"]')) showTab(n);
});
