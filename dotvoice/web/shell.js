"use strict";
// Верхняя полоса и меню: связь, что играет (и таймер сна), связка,
// «Применить настройки», громкость, Стоп; на телефоне — выезжающее меню.

(function () {
  const conn = $("conn");
  const showConn = () => {
    const c = conn.className;
    $("tbConn").textContent = c.includes("ok") ? $t("на связи") : c.includes("bad") ? $t("нет связи") : "…";
  };
  new MutationObserver(showConn).observe(conn, { attributes: true });
  showConn();

  // Что играет: app.js кладёт window.dvNow при каждом обновлении.
  const showNow = () => {
    const n = window.dvNow;
    const sl = window.dvSleep;
    const chip = $("tbNow");
    chip.hidden = !n && !sl;
    $("tbStop").hidden = !n;
    if (chip.hidden) return;
    const parts = [];
    if (n) {
      const p = el("span", undefined, "pl");
      p.innerHTML = '<svg class="i"><use href="#i-play"/></svg>';
      parts.push(p, el("span", n.label || n.title, "t"));
    }
    if (sl) {
      const m = el("span", undefined, "sl");
      m.innerHTML = '<svg class="i"><use href="#i-moon"/></svg>';
      m.append(sleepLeft(sl));
      parts.push(m);
    }
    chip.replaceChildren(...parts);
    chip.title = (n ? $t("Играет: ") + (n.label || n.title) : "") + (sl ? (n ? ". " : "") + $t("Таймер сна: выключу в ") + fmtTime(sl) : "");
  };
  setInterval(showNow, 1000);
  $("tbNow").onclick = () => showTab("main");
  $("tbBundle").onclick = () => showTab("voice");
  $("tbStop").onclick = () => $("mediaStop").click();

  // Громкость.
  const app = $("app");
  const showVol = () => {
    $("tbVolBox").hidden = app.hidden;
    // «Применить настройки» видно с любой страницы.
    if (!app.hidden && typeof loadSettings === "function") loadSettings();
  };
  new MutationObserver(showVol).observe(app, { attributes: true });
  showVol();
  // Шкала 0..10 с шагом 0,1: самая тихая ступень Echo — это 0,1, а «1» уже
  // на три нажатия кнопки громче. Ползунок показывает настоящую громкость
  // из статуса (меняется и кнопками на корпусе, и голосом).
  const vol = $("tbVol");
  const volText = (v) => (Number.isInteger(v) ? String(v) : v.toFixed(1).replace(".", ","));
  let volBusyUntil = 0;
  let volDrag = false;
  const showVolVal = () => ($("tbVolVal").textContent = volText(Number(vol.value)));
  window.dvSetVol = (v) => {
    if (typeof v !== "number" || volDrag || Date.now() < volBusyUntil) return;
    vol.value = String(v);
    showVolVal();
    vol.title = $t("Громкость ") + volText(v) + $t(" из 10");
  };
  vol.addEventListener("pointerdown", () => (volDrag = true));
  vol.addEventListener("pointerup", () => (volDrag = false));
  vol.addEventListener("pointercancel", () => (volDrag = false));
  vol.oninput = showVolVal;
  vol.onchange = () => {
    volDrag = false;
    // Пока колонка не подтвердила, опрос не дёргает ползунок назад.
    volBusyUntil = Date.now() + 4000;
    const level = Math.round(Number(vol.value) * 10) / 10;
    act(() => api("POST", "api/volume", { level }));
  };

  // Меню на телефоне.
  const open = (on) => {
    document.body.classList.toggle("nav-open", on);
    $("navShade").hidden = !on;
    $("navBtn").setAttribute("aria-expanded", String(on));
  };
  $("navBtn").onclick = () => open(!document.body.classList.contains("nav-open"));
  $("navShade").onclick = () => open(false);
  document.addEventListener("keydown", (e) => e.key === "Escape" && open(false));
  const showNavBtn = () => ($("navBtn").hidden = app.hidden);
  new MutationObserver(showNavBtn).observe(app, { attributes: true });
  showNavBtn();
})();
