"use strict";
// Универсальный выбор модели или голоса: combobox + listbox + поиск + нижний лист на мобильном.
// Все тексты вставляются через textContent.

let pickerSeq = 0;
let activePickerClose = null;

function picker(opts) {
  // opts: {
  //   id, kind ("model"|"voice"), value, items, defaultId, defaultName,
  //   loading, error, sourceNote, allowDefault (default true),
  //   allGroupTitle, emptyManualHint,
  //   onChange(val), onOpen(), onRetry(), onSearch(q), onPreview(item, btn)
  // }
  const uid = "pk" + ++pickerSeq;
  const listId = uid + "-list";
  const wrap = el("div", undefined, "picker");
  wrap.dataset.picker = uid;

  let cur = {
    value: opts.value || null,
    items: opts.items || [],
    defaultId: opts.defaultId || null,
    defaultName: opts.defaultName || null,
    loading: !!opts.loading,
    error: opts.error || null,
    sourceNote: opts.sourceNote || null,
  };
  let isOpen = false;
  let query = "";
  let activeIdx = -1;
  let manualOpen = false;
  let showDeprecated = false;
  let visibleOpts = []; // [{ id, item, rowEl }]
  let backdrop = null;
  let panel = null;
  let searchEl = null;
  let listBox = null;
  let manualWarnEl = null;
  let searchTimer = null;

  const btn = el("button", undefined, "pk-trigger");
  btn.type = "button";
  if (opts.id) btn.id = opts.id;
  btn.setAttribute("role", "combobox");
  btn.setAttribute("aria-haspopup", "listbox");
  btn.setAttribute("aria-expanded", "false");
  btn.setAttribute("aria-controls", listId);

  const btnBody = el("span", undefined, "pk-trigger-body");
  const btnMain = el("span", undefined, "pk-main");
  const btnSub = el("span", undefined, "pk-sub");
  const btnChev = el("span", "▾", "pk-chev");
  btnChev.setAttribute("aria-hidden", "true");
  btnBody.append(btnMain, btnSub);
  btn.append(btnBody, btnChev);

  const unknownWarn = el("span", "", "hint warnline");
  unknownWarn.hidden = true;

  wrap.append(btn, unknownWarn);

  function findItem(id) {
    if (!id) return null;
    return (cur.items || []).find((x) => x.id === id) || null;
  }

  function defaultLabel() {
    if (cur.defaultName) return $t("По умолчанию — ") + cur.defaultName;
    if (cur.defaultId) {
      const it = findItem(cur.defaultId);
      return $t("По умолчанию — ") + (it ? it.name : cur.defaultId);
    }
    return $t("По умолчанию");
  }

  function renderTrigger() {
    if (!cur.value) {
      btnMain.textContent = defaultLabel();
      btnSub.textContent = cur.defaultId ? cur.defaultId : "";
      btnSub.hidden = !btnSub.textContent;
      unknownWarn.hidden = true;
      return;
    }
    const it = findItem(cur.value);
    if (it) {
      btnMain.textContent = it.name || it.id;
      const parts = [];
      if (it.id && it.id !== it.name) parts.push(it.id);
      if (it.note) parts.push(it.note);
      else if (it.labels && it.labels.length) parts.push(it.labels.slice(0, 3).join(" · "));
      btnSub.textContent = parts.join(" · ");
      btnSub.hidden = !btnSub.textContent;
      unknownWarn.hidden = true;
    } else {
      btnMain.textContent = cur.value;
      btnSub.textContent = "";
      btnSub.hidden = true;
      if (!cur.loading && !cur.error && (cur.items || []).length > 0) {
        unknownWarn.textContent = opts.kind === "voice"
          ? $t("Этого голоса нет в списке. Сохранить всё равно можно.")
          : $t("Этой модели нет в списке вашего ключа. Сохранить всё равно можно.");
        unknownWarn.hidden = false;
      } else {
        unknownWarn.hidden = true;
      }
    }
  }

  function isMobile() {
    return typeof window !== "undefined" && window.innerWidth <= 600;
  }

  function close(restoreFocus) {
    if (!isOpen) return;
    isOpen = false;
    btn.setAttribute("aria-expanded", "false");
    btn.removeAttribute("aria-activedescendant");
    if (backdrop && backdrop.parentNode) backdrop.parentNode.removeChild(backdrop);
    if (panel && panel.parentNode) panel.parentNode.removeChild(panel);
    backdrop = null;
    panel = null;
    searchEl = null;
    listBox = null;
    manualWarnEl = null;
    visibleOpts = [];
    activeIdx = -1;
    document.body.classList.remove("picker-open");
    document.removeEventListener("mousedown", onDocClick, true);
    document.removeEventListener("keydown", onDocKey, true);
    if (activePickerClose === close) activePickerClose = null;
    if (restoreFocus && typeof btn.focus === "function") btn.focus();
  }

  function onDocClick(e) {
    if (panel && !panel.contains(e.target) && !btn.contains(e.target)) {
      close(false);
    }
  }

  function onDocKey(e) {
    if (e.key === "Escape") {
      e.preventDefault();
      close(true);
    }
  }

  function pickValue(val) {
    cur.value = val || null;
    renderTrigger();
    if (opts.onChange) opts.onChange(cur.value);
    close(true);
  }

  function setActive(idx) {
    if (!visibleOpts.length) {
      activeIdx = -1;
      if (searchEl) searchEl.removeAttribute("aria-activedescendant");
      return;
    }
    if (idx < 0) idx = visibleOpts.length - 1;
    if (idx >= visibleOpts.length) idx = 0;
    visibleOpts.forEach((o, i) => o.rowEl.classList.toggle("pk-active", i === idx));
    activeIdx = idx;
    const act = visibleOpts[idx];
    if (searchEl) searchEl.setAttribute("aria-activedescendant", act.rowEl.id);
    if (act.rowEl && typeof act.rowEl.scrollIntoView === "function") {
      try { act.rowEl.scrollIntoView({ block: "nearest" }); } catch (_) {}
    }
  }

  function matchesQuery(item, q) {
    if (!q) return true;
    const hay = [
      item.name || "",
      item.id || "",
      item.note || "",
      item.lang || "",
      (item.labels || []).join(" "),
    ].join(" ").toLowerCase();
    return q.split(/\s+/).every((part) => !part || hay.includes(part));
  }

  function makeRow(rowSpec, rowIndex) {
    const row = el("div", undefined, "pk-row" + (rowSpec.selected ? " pk-selected" : ""));
    row.id = uid + "-opt-" + rowIndex;
    row.setAttribute("role", "option");
    row.setAttribute("aria-selected", String(!!rowSpec.selected));

    if (rowSpec.item && opts.onPreview && rowSpec.item.preview !== "none") {
      const pbtn = el("button", "▶", "pk-play");
      pbtn.type = "button";
      pbtn.setAttribute("aria-label", $t("Прослушать ") + (rowSpec.item.name || rowSpec.item.id));
      pbtn.onclick = (e) => {
        e.stopPropagation();
        opts.onPreview(rowSpec.item, pbtn);
      };
      row.append(pbtn);
    }

    const body = el("div", undefined, "pk-row-body");
    const top = el("div", undefined, "pk-row-top");
    top.append(el("span", rowSpec.title, "pk-row-name"));
    if (rowSpec.badges && rowSpec.badges.length) {
      rowSpec.badges.forEach(([txt, cls]) => top.append(el("span", txt, "pk-badge " + cls)));
    }
    body.append(top);
    if (rowSpec.sub) body.append(el("div", rowSpec.sub, "pk-row-sub"));
    row.append(body);

    row.onclick = () => pickValue(rowSpec.value);
    row.onmouseenter = () => setActive(rowIndex);
    return row;
  }

  function renderList() {
    if (!listBox) return;
    listBox.replaceChildren();
    visibleOpts = [];
    activeIdx = -1;

    if (cur.sourceNote) {
      listBox.append(el("div", cur.sourceNote, "pk-note"));
    }

    if (cur.loading) {
      listBox.append(el("div", $t("Загружаю…"), "pk-state"));
      for (let i = 0; i < 3; i++) listBox.append(el("div", "", "pk-skel"));
      return;
    }

    if (cur.error && !(cur.items || []).length) {
      const errBox = el("div", undefined, "pk-state");
      errBox.append(el("p", $t("Список не загрузился: ") + cur.error, "warnline"));
      if (opts.onRetry) {
        const retry = el("button", $t("Повторить"), "secondary");
        retry.type = "button";
        retry.onclick = () => opts.onRetry();
        errBox.append(retry);
      }
      listBox.append(errBox);
    }

    const q = query.trim().toLowerCase();
    const allowDefault = opts.allowDefault !== false;

    if (allowDefault && (!q || $t("по умолчанию").includes(q))) {
      const idx = visibleOpts.length;
      const r = makeRow({
        value: null,
        title: defaultLabel(),
        sub: cur.defaultId ? cur.defaultId : "",
        selected: !cur.value,
      }, idx);
      visibleOpts.push({ value: null, item: null, rowEl: r });
      listBox.append(r);
    }

    const filtered = (cur.items || []).filter((it) => matchesQuery(it, q));
    const rec = [];
    const rest = [];
    const dep = [];
    filtered.forEach((it) => {
      if (it.deprecated) dep.push(it);
      else if (it.recommended) rec.push(it);
      else rest.push(it);
    });

    function addGroup(title, arr) {
      if (!arr.length) return;
      if (title) listBox.append(el("div", title, "pk-group"));
      arr.forEach((it) => {
        const idx = visibleOpts.length;
        const badges = [];
        if (it.new) badges.push([$t("новая"), "new"]);
        if (it.recommended) badges.push([$t("рекомендуем"), "rec"]);
        if (it.deprecated) badges.push([$t("устарела"), "dep"]);
        if (it.access === false) badges.push([$t("нужен доступ"), "acc"]);
        const subParts = [];
        if (it.id && it.id !== it.name) subParts.push(it.id);
        if (it.labels && it.labels.length) subParts.push(it.labels.join(" · "));
        if (it.note) subParts.push(it.note);
        const r = makeRow({
          value: it.id,
          item: it,
          title: it.name || it.id,
          sub: subParts.join(" · "),
          badges,
          selected: cur.value === it.id,
        }, idx);
        visibleOpts.push({ value: it.id, item: it, rowEl: r });
        listBox.append(r);
      });
    }

    if (rec.length) addGroup($t("Рекомендуем"), rec);
    if (rest.length) {
      const restTitle = opts.allGroupTitle || (opts.kind === "voice" ? $t("Все голоса") : $t("Все модели вашего ключа"));
      addGroup(rec.length || dep.length ? restTitle : "", rest);
    }
    if (dep.length) {
      const depBtn = el("button", (showDeprecated ? "▾ " : "▸ ") + $t("Устаревшие (") + dep.length + ")", "pk-dep-toggle");
      depBtn.type = "button";
      depBtn.onclick = () => {
        showDeprecated = !showDeprecated;
        renderList();
      };
      listBox.append(depBtn);
      if (showDeprecated || q) addGroup("", dep);
    }

    if (!filtered.length && q) {
      listBox.append(el("div", $t("Ничего не нашлось"), "pk-state muted"));
    }

    // Ввод ID вручную
    const manWrap = el("div", undefined, "pk-manual");
    if (!manualOpen) {
      const mBtn = el("button", $t("Ввести id вручную…"), "ghost pk-manual-btn");
      mBtn.type = "button";
      mBtn.onclick = () => {
        manualOpen = true;
        renderList();
        const mi = manWrap.querySelector("input");
        if (mi) mi.focus();
      };
      manWrap.append(mBtn);
    } else {
      const row = el("div", undefined, "inline");
      const mi = el("input");
      mi.type = "text";
      mi.value = cur.value || "";
      mi.placeholder = opts.emptyManualHint || $t("Введите id");
      mi.autocomplete = "off";
      mi.spellcheck = false;
      manualWarnEl = el("p", "", "hint warnline");
      manualWarnEl.hidden = true;
      const checkManual = () => {
        const v = mi.value.trim();
        const missing = v && (cur.items || []).length > 0 && !findItem(v);
        manualWarnEl.textContent = opts.kind === "voice"
          ? $t("Этого голоса нет в списке. Сохранить всё равно можно.")
          : $t("Этой модели нет в списке вашего ключа. Сохранить всё равно можно.");
        manualWarnEl.hidden = !missing;
      };
      mi.oninput = checkManual;
      mi.onkeydown = (e) => {
        if (e.key === "Enter") {
          e.preventDefault();
          pickValue(mi.value.trim() || null);
        }
      };
      const ok = el("button", $t("Применить"));
      ok.type = "button";
      ok.onclick = () => pickValue(mi.value.trim() || null);
      row.append(mi, ok);
      manWrap.append(row, manualWarnEl);
      checkManual();
    }
    listBox.append(manWrap);

    if (visibleOpts.length) {
      const selIdx = visibleOpts.findIndex((o) => o.value === cur.value);
      setActive(selIdx >= 0 ? selIdx : 0);
    }
  }

  function open() {
    if (isOpen) return;
    if (activePickerClose) activePickerClose(false);
    isOpen = true;
    activePickerClose = close;
    query = "";
    manualOpen = false;
    btn.setAttribute("aria-expanded", "true");

    const mob = isMobile();
    panel = el("div", undefined, "pk-panel" + (mob ? " pk-sheet" : " pk-drop"));

    if (mob) {
      backdrop = el("div", undefined, "pk-backdrop");
      backdrop.onclick = () => close(true);
      document.body.append(backdrop);
      document.body.classList.add("picker-open");

      const head = el("div", undefined, "pk-sheet-head");
      const handle = el("span", "", "pk-handle");
      const done = el("button", $t("Готово"), "ghost pk-done");
      done.type = "button";
      done.onclick = () => close(true);
      head.append(handle, done);

      let startY = 0;
      head.addEventListener("touchstart", (e) => {
        if (e.touches && e.touches[0]) startY = e.touches[0].clientY;
      }, { passive: true });
      head.addEventListener("touchend", (e) => {
        const endY = e.changedTouches && e.changedTouches[0] ? e.changedTouches[0].clientY : 0;
        if (endY - startY > 60) close(true);
      }, { passive: true });
      panel.append(head);
    }

    const searchWrap = el("div", undefined, "pk-search-wrap");
    searchEl = el("input", undefined, "pk-search");
    searchEl.type = "search";
    searchEl.placeholder = opts.kind === "voice" ? $t("Поиск голоса…") : $t("Поиск модели…");
    searchEl.autocomplete = "off";
    searchEl.spellcheck = false;
    searchEl.setAttribute("aria-label", searchEl.placeholder);
    searchEl.setAttribute("aria-controls", listId);
    searchEl.oninput = () => {
      query = searchEl.value;
      renderList();
      if (opts.onSearch) {
        clearTimeout(searchTimer);
        searchTimer = setTimeout(() => opts.onSearch(query.trim()), 250);
      }
    };
    searchEl.onkeydown = (e) => {
      if (e.key === "ArrowDown") {
        e.preventDefault();
        setActive(activeIdx + 1);
      } else if (e.key === "ArrowUp") {
        e.preventDefault();
        setActive(activeIdx - 1);
      } else if (e.key === "Enter") {
        if (activeIdx >= 0 && visibleOpts[activeIdx]) {
          e.preventDefault();
          pickValue(visibleOpts[activeIdx].value);
        }
      } else if (e.key === " " && !searchEl.value && activeIdx >= 0 && visibleOpts[activeIdx]) {
        const it = visibleOpts[activeIdx].item;
        if (it && opts.onPreview && it.preview !== "none") {
          e.preventDefault();
          const pbtn = visibleOpts[activeIdx].rowEl.querySelector(".pk-play");
          opts.onPreview(it, pbtn);
        }
      } else if (e.key === "Escape") {
        e.preventDefault();
        close(true);
      }
    };
    searchWrap.append(searchEl);

    listBox = el("div", undefined, "pk-list");
    listBox.id = listId;
    listBox.setAttribute("role", "listbox");

    panel.append(searchWrap, listBox);
    if (mob) document.body.append(panel);
    else wrap.append(panel);

    renderList();
    if (opts.onOpen) opts.onOpen();
    document.addEventListener("mousedown", onDocClick, true);
    document.addEventListener("keydown", onDocKey, true);
    if (searchEl && typeof searchEl.focus === "function") searchEl.focus();
  }

  btn.onclick = () => (isOpen ? close(true) : open());
  btn.onkeydown = (e) => {
    if (e.key === "ArrowDown" || e.key === "Enter" || e.key === " ") {
      e.preventDefault();
      open();
    }
  };

  wrap.updatePicker = (patch) => {
    Object.assign(cur, patch);
    renderTrigger();
    if (isOpen) renderList();
  };

  renderTrigger();
  return wrap;
}
