(function () {
  "use strict";

  // Theme toggle
  const root = document.documentElement;
  const saved = localStorage.getItem("pys-theme");
  const prefersDark =
    window.matchMedia && window.matchMedia("(prefers-color-scheme: dark)").matches;
  root.setAttribute("data-theme", saved || (prefersDark ? "dark" : "light"));

  const themeBtn = document.getElementById("theme-toggle");
  function syncThemeLabel() {
    if (!themeBtn) return;
    const isDark = root.getAttribute("data-theme") === "dark";
    themeBtn.textContent = isDark ? "Light" : "Dark";
    themeBtn.setAttribute("aria-label", isDark ? "Switch to light mode" : "Switch to dark mode");
  }
  syncThemeLabel();
  if (themeBtn) {
    themeBtn.addEventListener("click", () => {
      const next = root.getAttribute("data-theme") === "dark" ? "light" : "dark";
      root.setAttribute("data-theme", next);
      localStorage.setItem("pys-theme", next);
      syncThemeLabel();
    });
  }

  // Mobile nav toggle
  const menuBtn = document.getElementById("mobile-menu-btn");
  const navLinks = document.getElementById("nav-links");
  if (menuBtn && navLinks) {
    menuBtn.addEventListener("click", () => {
      navLinks.classList.toggle("open");
    });
  }

  // Code showcase tabs
  const tabBtns = document.querySelectorAll("[data-tab]");
  const tabPanels = document.querySelectorAll("[data-panel]");
  tabBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      const target = btn.getAttribute("data-tab");
      tabBtns.forEach((b) => b.classList.toggle("active", b === btn));
      tabPanels.forEach((p) =>
        p.classList.toggle("active", p.getAttribute("data-panel") === target)
      );
    });
  });

  // Copy buttons on <pre> blocks
  document.querySelectorAll("pre[data-copy]").forEach((pre) => {
    const wrap = document.createElement("div");
    wrap.className = "pre-wrap";
    pre.parentNode.insertBefore(wrap, pre);
    wrap.appendChild(pre);

    const btn = document.createElement("button");
    btn.className = "copy-btn";
    btn.type = "button";
    btn.textContent = "Copy";
    btn.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(pre.innerText);
        btn.textContent = "Copied";
        setTimeout(() => (btn.textContent = "Copy"), 1400);
      } catch (_) {
        btn.textContent = "Copy";
      }
    });
    wrap.appendChild(btn);
  });

  // Client-side docs search (`/` hotkey)
  const searchInput = document.getElementById("docs-search");
  const sections = document.querySelectorAll(".docs-section");
  const emptyState = document.getElementById("docs-empty");

  if (searchInput && sections.length > 0) {
    function runSearch() {
      const q = searchInput.value.trim().toLowerCase();
      let visible = 0;
      sections.forEach((sec) => {
        const hay = (sec.textContent || "").toLowerCase();
        const match = !q || hay.includes(q);
        sec.style.display = match ? "" : "none";
        if (match) visible += 1;
      });
      if (emptyState) {
        emptyState.style.display = visible === 0 ? "block" : "none";
      }
    }

    searchInput.addEventListener("input", runSearch);
    document.addEventListener("keydown", (e) => {
      if (
        e.key === "/" &&
        document.activeElement !== searchInput &&
        !["INPUT", "TEXTAREA"].includes((document.activeElement || {}).tagName)
      ) {
        e.preventDefault();
        searchInput.focus();
      }
    });
  }
})();
