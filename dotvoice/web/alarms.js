"use strict";
// Вкладка «Будильники»: несколько будильников с названием, днями недели,
// мелодией и переключателем. Использует $, el, api, act, toast, fmtTime,
// alarmDay из app.js. Текст с сервера — только textContent.
const AL = { data: null, editing: 0, days: 0 };
const AL_DAYS = ["Пн", "Вт", "Ср", "Чт", "Пт", "Сб", "Вс"];

const hm = (a) => String(a.hour).padStart(2, "0") + ":" + String(a.minute).padStart(2, "0");
const toneTitle = (id) => {
  const t = ((AL.data && AL.data.tones) || []).find((x) => x.id === (id || "classic"));
  return t ? t.title : "Классика";
};

async function loadAlarms() {
  try {
    AL.data = await api("GET", "api/alarms");
  } catch (e) {
    toast(e.message);
    return;
  }
  renderAlarms();
}

function renderAlarms() {
  const d = AL.data || { alarms: [], tones: [] };
  $("alTz").textContent = d.tz ? "время колонки: " + d.tz : "";
  const sel = $("alTone");
  if (sel.options.length !== d.tones.length) {
    sel.replaceChildren(
      ...d.tones.map((t) => {
        const o = el("option", t.title);
        o.value = t.id;
        return o;
      })
    );
  }
  $("alPreview").hidden = !d.preview;

  const list = [...d.alarms].sort((a, b) => a.hour * 60 + a.minute - (b.hour * 60 + b.minute));
  $("alList").replaceChildren(
    ...(list.length
      ? list.map((a) => {
          const li = el("li", undefined, "al-row" + (a.enabled ? "" : " off"));
          const main = el("button", undefined, "al-main");
          main.type = "button";
          main.setAttribute("aria-label", "Изменить будильник " + hm(a) + (a.label ? " " + a.label : ""));
          main.append(el("span", hm(a), "al-hm"));
          const info = el("span", undefined, "al-info");
          info.append(el("span", a.label || "Будильник", "al-name"));
          const sub = [a.days_text, toneTitle(a.tone)];
          if (a.enabled) sub.push("звонит " + alarmDay(a.due));
          info.append(el("span", sub.join(" · "), "sub"));
          main.append(info);
          main.onclick = () => openAlarmForm(a);
          const sw = el("label", undefined, "switch");
          const cb = el("input");
          cb.type = "checkbox";
          cb.checked = a.enabled;
          cb.setAttribute("aria-label", (a.enabled ? "Выключить" : "Включить") + " будильник " + hm(a));
          cb.onchange = () => saveAlarm(a.id, { enabled: cb.checked }, cb.checked ? "Включён" : "Выключен");
          sw.append(cb, el("span"));
          li.append(main, sw);
          return li;
        })
      : [el("li", "Будильников нет. Добавьте первый кнопкой выше.", "sub")])
  );
}

async function saveAlarm(id, body, msg) {
  try {
    AL.data = await api(id ? "PUT" : "POST", id ? "api/alarms/" + id : "api/alarms", body);
    if (msg) toast(msg);
  } catch (e) {
    toast(e.message);
  }
  renderAlarms();
  refresh();
}

function renderDays() {
  $("alDays").replaceChildren(
    ...AL_DAYS.map((n, i) => {
      const b = el("button", n);
      b.type = "button";
      const on = (AL.days & (1 << i)) !== 0;
      b.className = on ? "on" : "";
      b.setAttribute("aria-pressed", String(on));
      b.onclick = () => {
        AL.days ^= 1 << i;
        renderDays();
      };
      return b;
    })
  );
  $("alPresets")
    .querySelectorAll("button")
    .forEach((b) => b.classList.toggle("on", Number(b.dataset.d) === AL.days));
}

function openAlarmForm(a) {
  AL.editing = a ? a.id : 0;
  $("alEditTitle").textContent = a ? "Изменить будильник" : "Новый будильник";
  $("alSave").textContent = a ? "Сохранить" : "Добавить";
  $("alDelete").hidden = !a;
  $("alTime").value = a ? hm(a) : "07:30";
  $("alLabel").value = a ? a.label : "";
  $("alTone").value = (a && a.tone) || "classic";
  AL.days = a ? a.days : 31;
  renderDays();
  $("alEditCard").hidden = false;
  $("alAddToggle").setAttribute("aria-expanded", "true");
  $("alEditCard").scrollIntoView({ block: "nearest", behavior: "smooth" });
  $("alTime").focus({ preventScroll: true });
}

function closeAlarmForm() {
  AL.editing = 0;
  $("alEditCard").hidden = true;
  $("alAddToggle").setAttribute("aria-expanded", "false");
}

$("alAddToggle").onclick = () => ($("alEditCard").hidden || AL.editing ? openAlarmForm(null) : closeAlarmForm());
$("alCancel").onclick = closeAlarmForm;
$("alPresets").onclick = (ev) => {
  const b = ev.target.closest("button");
  if (!b) return;
  AL.days = Number(b.dataset.d);
  renderDays();
};
$("alForm").onsubmit = async (ev) => {
  ev.preventDefault();
  const time = $("alTime").value.trim();
  if (!/^\d{1,2}:\d{2}$/.test(time)) return toast("Время в виде ЧЧ:ММ");
  const body = { time, days: AL.days, label: $("alLabel").value.trim(), tone: $("alTone").value };
  const id = AL.editing;
  // Сохранили выключенный — значит хотят, чтобы звонил.
  if (id) body.enabled = true;
  await saveAlarm(id, body, id ? "Сохранено" : "Будильник на " + time + " добавлен");
  closeAlarmForm();
};
$("alDelete").onclick = async () => {
  const a = (AL.data.alarms || []).find((x) => x.id === AL.editing);
  if (!a || !confirm("Удалить будильник " + hm(a) + (a.label ? " «" + a.label + "»" : "") + "?")) return;
  try {
    await api("DELETE", "api/alarms/" + a.id);
    toast("Удалён");
  } catch (e) {
    toast(e.message);
  }
  closeAlarmForm();
  loadAlarms();
  refresh();
};
$("alPreview").onclick = () =>
  act(() => api("POST", "api/alarms/preview", { tone: $("alTone").value }), "Играет на колонке несколько секунд");
