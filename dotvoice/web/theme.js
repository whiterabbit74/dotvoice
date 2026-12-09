"use strict";
// Переключатель светлой и тёмной темы с круговой волной (View Transitions API).
// Подключается в <head> сразу после <meta name="color-scheme">, чтобы не было мигания темы.

(function () {
  const KEY = "dotvoice.theme";
  const mqDark = () => window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  const mqReduce = () => window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;

  function readStored() {
    try {
      const v = localStorage.getItem(KEY);
      return v === "light" || v === "dark" ? v : null;
    } catch (e) {
      return null;
    }
  }

  function writeStored(v) {
    try {
      if (v === "light" || v === "dark") localStorage.setItem(KEY, v);
      else localStorage.removeItem(KEY);
    } catch (e) {}
  }

  function applyTheme(stored) {
    const meta = document.querySelector('meta[name="color-scheme"]');
    const root = document.documentElement;
    if (stored === "light" || stored === "dark") {
      if (meta) meta.content = stored;
      root.dataset.theme = stored;
    } else {
      if (meta) meta.content = "light dark";
      delete root.dataset.theme;
    }
    const effective = stored || (mqDark() ? "dark" : "light");
    const tc = document.querySelector('meta[name="theme-color"]:not([media])');
    if (tc) tc.content = effective === "dark" ? "#161617" : "#f6f6f8";
  }

  // Применить сохранённую тему сразу до первого рендера (без FOUC).
  applyTheme(readStored());

  function toggleTheme(btn) {
    const current = readStored() || (mqDark() ? "dark" : "light");
    const target = current === "dark" ? "light" : "dark";
    const sys = mqDark() ? "dark" : "light";
    // Если цель совпадает с системной — возвращаемся к системной (убираем override).
    const nextStored = target === sys ? null : target;

    const commit = () => {
      writeStored(nextStored);
      applyTheme(nextStored);
    };

    if (!document.startViewTransition || mqReduce()) {
      commit();
      return;
    }

    const rect = btn.getBoundingClientRect();
    const x = Math.round(rect.left + rect.width / 2);
    const y = Math.round(rect.top + rect.height / 2);
    const endRadius = Math.hypot(
      Math.max(x, window.innerWidth - x),
      Math.max(y, window.innerHeight - y)
    );

    const root = document.documentElement;
    root.classList.add("theme-wave");
    const vt = document.startViewTransition(commit);
    vt.ready
      .then(() => {
        root.animate(
          {
            clipPath: [
              "circle(0px at " + x + "px " + y + "px)",
              "circle(" + Math.ceil(endRadius) + "px at " + x + "px " + y + "px)",
            ],
          },
          {
            duration: 520,
            easing: "cubic-bezier(0.22, 1, 0.36, 1)",
            pseudoElement: "::view-transition-new(root)",
          }
        );
      })
      .catch(() => {});
    vt.finished.finally(() => {
      root.classList.remove("theme-wave");
    });
  }

  window.addEventListener("storage", (e) => {
    if (e.key === KEY) applyTheme(readStored());
  });

  document.addEventListener("DOMContentLoaded", () => {
    const btn = document.getElementById("themeBtn");
    if (btn) btn.addEventListener("click", () => toggleTheme(btn));
  });
})();
