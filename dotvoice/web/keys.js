"use strict";
// Раздел «Ключи»: ключи API только записываются. Сервер отдаёт «задан»,
// последние 4 символа и время замены; значение ключа на страницу не приходит.
// Пароль раздела (X-Keys-Password) живёт до закрытия вкладки браузера.

const KPW = "dotvoice.keyspw";
const K = { pw: sessionStorage.getItem(KPW) || "", open: null, results: {} };

async function kapi(method, path, body) {
  const opt = { method, headers: { Authorization: "Bearer " + token, "X-Keys-Password": K.pw } };
  if (body !== undefined) {
    opt.headers["Content-Type"] = "application/json";
    opt.body = JSON.stringify(body);
  }
  let r;
  try {
    r = await fetch(path, opt);
  } catch (e) {
    throw new Error($t("нет связи с колонкой"));
  }
  if (r.status === 401) {
    showLogin($t("Неверный токен"));
    throw new Error($t("неверный токен"));
  }
  const data = await r.json().catch(() => ({}));
  if (r.status === 403 && data.code === "password") {
    keysLock(K.pw ? $t("Неверный пароль") : "");
    throw new Error(data.error || $t("нужен пароль"));
  }
  if (!r.ok) throw new Error(data.error || $t("ошибка ") + r.status);
  return data;
}

function keysLock(msg) {
  K.pw = "";
  sessionStorage.removeItem(KPW);
  $("kLock").hidden = false;
  $("kList").hidden = true;
  $("kLockErr").hidden = !msg;
  $("kLockErr").textContent = msg || "";
  $("kPw").value = "";
}

function kWhen(unix) {
  const d = new Date(unix * 1000);
  return d.toLocaleString(LOC, { day: "numeric", month: "short", hour: "2-digit", minute: "2-digit" });
}

function kNum(n, frac) {
  return Number(n).toLocaleString(LOC, { maximumFractionDigits: frac, minimumFractionDigits: 0 });
}

function kQuota(q) {
  if (!q) return "";
  if (q.unit === "chars") {
    let s = q.remaining != null && q.limit != null
      ? $t("Осталось ") + kNum(q.remaining, 0) + $t(" из ") + kNum(q.limit, 0) + $t(" символов")
      : "";
    if (q.reset) s += (s ? " · " : "") + $t("сброс ") + new Date(q.reset * 1000).toLocaleDateString(LOC, { day: "numeric", month: "long" });
    if (q.tier) s += $t(" · тариф ") + q.tier;
    return s;
  }
  if (q.unit === "usd") {
    if (q.remaining != null && q.limit != null) return $t("Остаток $") + kNum(q.remaining, 2) + $t(" из $") + kNum(q.limit, 2);
    if (q.used != null) return $t("Потрачено $") + kNum(q.used, 2);
  }
  return "";
}

function keyStatus(k) {
  if (!k.set) return "";
  const parts = [];
  if (k.last4) parts.push("…" + k.last4);
  parts.push(k.changed ? $t("заменён ") + kWhen(k.changed) : $t("задан не со страницы"));
  return parts.join(" · ");
}

function renderKeys(list) {
  $("kRows").replaceChildren(...list.map(keyRow));
}

// Подписи ключей приходят с колонки по-русски; MCP-токен несёт имя сервера.
function keyTitle(s) {
  const m = /^MCP «(.*)»: токен$/.exec(s);
  return m ? $t("MCP {name}: токен", { name: quo(m[1]) }) : $t(s);
}

function keyRow(k) {
  const row = el("div", undefined, "set-row wide k-row");
  row.dataset.env = k.env;
  const head = el("div", undefined, "k-head");
  const t = el("div", undefined, "set-text");
  const title = el("div", keyTitle(k.title), "set-title");
  const st = el("span", k.set ? $t("задан") : $t("не задан"), "badge " + (k.set ? "ok" : ""));
  title.append(" ", st);
  t.append(title, el("div", $t(k.hint), "set-sub"));
  if (k.set) t.append(el("div", keyStatus(k), "set-sub k-state"));
  const btns = el("div", undefined, "k-btns");
  const edit = el("button", k.set ? $t("Заменить") : $t("Задать"), "secondary");
  edit.type = "button";
  edit.onclick = () => {
    K.open = K.open === k.env ? null : k.env;
    loadKeys(true);
  };
  btns.append(edit);
  if (k.check && k.set) {
    const c = el("button", $t("Проверить"), "secondary");
    c.type = "button";
    c.onclick = () => kCheck(k.env, undefined, c);
    btns.append(c);
  }
  if (k.prev) {
    const rb = el("button", $t("Откатить"), "secondary");
    rb.type = "button";
    rb.title = $t("Вернуть прежнее значение");
    rb.onclick = () =>
      confirm($t("Вернуть прежнее значение «") + keyTitle(k.title) + $t("»? Текущее можно будет вернуть так же.")) &&
      act(async () => {
        const d = await kapi("POST", "api/keys/rollback", { env: k.env });
        delete K.results[k.env];
        kAfterSave(k, d, $t("Прежнее значение возвращено"));
      });
    btns.append(rb);
  }
  head.append(t, btns);
  row.append(head);
  const res = K.results[k.env];
  if (res) row.append(kResLine(res));
  if (K.open === k.env) row.append(kEditForm(k));
  return row;
}

function kResLine(r) {
  const p = el("p", undefined, "k-res " + (r.ok ? "ok" : "err"));
  p.append(el("span", undefined, "dot " + (r.ok ? "ok" : "bad")), el("span", r.message));
  const q = kQuota(r.quota);
  if (q) p.append(el("span", " · " + q, "muted"));
  return p;
}

function kEditForm(k) {
  const f = el("form", undefined, "k-edit");
  f.autocomplete = "off";
  const id = "kIn-" + k.env;
  const lbl = el("label", $t("Новое значение"), "lbl");
  lbl.htmlFor = id;
  const inp = el("input");
  inp.type = "password";
  inp.id = id;
  inp.autocomplete = "new-password";
  inp.spellcheck = false;
  inp.setAttribute("autocapitalize", "none");
  inp.setAttribute("autocorrect", "off");
  inp.maxLength = 4096;
  inp.required = true;
  const show = el("label", undefined, "k-show");
  const cb = el("input");
  cb.type = "checkbox";
  cb.onchange = () => (inp.type = cb.checked ? "text" : "password");
  show.append(cb, el("span", $t("Показать")));
  const actions = el("div", undefined, "actions");
  const save = el("button", $t("Сохранить"));
  save.type = "submit";
  actions.append(save);
  if (k.check) {
    const c = el("button", $t("Проверить без сохранения"), "secondary");
    c.type = "button";
    c.onclick = () => inp.value.trim() && kCheck(k.env, inp.value.trim(), c);
    actions.append(c);
  }
  const cancel = el("button", $t("Отмена"), "secondary");
  cancel.type = "button";
  cancel.onclick = () => {
    K.open = null;
    loadKeys(true);
  };
  actions.append(cancel);
  const note = k.apply === "restart" ? $t("Применится после перезапуска dotvoice.") : $t("Применится сразу, без перезапуска.");
  f.append(el("div", undefined, "field"), actions, el("p", note + $t(" Прежнее значение сохранится для отката."), "hint"));
  f.firstChild.append(lbl, inp, show);
  f.onsubmit = (e) => {
    e.preventDefault();
    const value = inp.value.trim();
    if (!value) return;
    act(async () => {
      const d = await kapi("POST", "api/keys", { env: k.env, value });
      inp.value = "";
      K.open = null;
      delete K.results[k.env];
      if (k.env === "DOTVOICE_KEYS_PASSWORD") {
        K.pw = value;
        sessionStorage.setItem(KPW, value);
      }
      kAfterSave(k, d, $t("Сохранено"));
    });
  };
  setTimeout(() => inp.focus(), 0);
  return f;
}

function kAfterSave(k, d, msg) {
  if (d.restart) {
    $("kRestart").hidden = false;
    toast(msg + $t(". Нужен перезапуск dotvoice"));
  } else toast(msg);
  loadKeys(true);
}

async function kCheck(env, value, btn) {
  btn.disabled = true;
  const old = btn.textContent;
  btn.textContent = $t("Проверяю…");
  try {
    const r = await kapi("POST", "api/keys/check", value === undefined ? { env } : { env, value });
    K.results[env] = r;
  } catch (e) {
    K.results[env] = { ok: false, message: e.message };
  } finally {
    btn.disabled = false;
    btn.textContent = old;
  }
  // Форму с введённым значением не перерисовываем — только строку результата.
  const row = document.querySelector('.k-row[data-env="' + env + '"]');
  if (!row) return;
  row.querySelector(".k-res")?.remove();
  row.querySelector(".k-head").after(kResLine(K.results[env]));
}

async function loadKeys(quiet) {
  if (!K.pw) return keysLock("");
  try {
    const d = await kapi("GET", "api/keys");
    $("kLock").hidden = true;
    $("kList").hidden = false;
    $("kFile").textContent = d.file || "";
    renderKeys(d.keys || []);
  } catch (e) {
    if (!quiet || K.pw) toast(e.message);
  }
}

$("kLockForm").onsubmit = (e) => {
  e.preventDefault();
  const v = $("kPw").value.trim();
  if (!v) return;
  K.pw = v;
  sessionStorage.setItem(KPW, v);
  $("kPw").value = "";
  loadKeys();
};
$("kClose").onclick = () => {
  K.open = null;
  K.results = {};
  $("kRows").replaceChildren();
  keysLock("");
};
$("kRestartBtn").onclick = () => {
  $("kRestart").hidden = true;
  $("sysRestart").click();
};
$("logout").addEventListener("click", () => sessionStorage.removeItem(KPW));
