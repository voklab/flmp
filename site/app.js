(() => {
  "use strict";

  const REPO = "voklab/flmp";
  const FALLBACK_TAG = "v0.1.0";
  const RELEASES_BASE = `https://github.com/${REPO}/releases`;
  const FALLBACK_DOWNLOAD_BASE = `${RELEASES_BASE}/download/${FALLBACK_TAG}`;

  const state = {
    os: detectOS(),
    detectedOs: null,
    guideTab: "host",
    release: {
      tag: FALLBACK_TAG,
      htmlUrl: `${RELEASES_BASE}/tag/${FALLBACK_TAG}`,
      macos: {
        name: "FLMP-macos-arm64.dmg",
        url: `${FALLBACK_DOWNLOAD_BASE}/FLMP-macos-arm64.dmg`,
        shaUrl: `${FALLBACK_DOWNLOAD_BASE}/FLMP-macos-arm64.dmg.sha256`,
        size: null,
      },
      windows: {
        name: "FLMP-windows-x64.zip",
        url: `${FALLBACK_DOWNLOAD_BASE}/FLMP-windows-x64.zip`,
        shaUrl: `${FALLBACK_DOWNLOAD_BASE}/FLMP-windows-x64.zip.sha256`,
        size: null,
      },
    },
  };
  state.detectedOs = state.os;

  const OS_REQUIREMENT = {
    macos: "macOS 14+ ARM64",
    windows: "Windows 11 25H2+",
  };

  function prefersReducedMotion() {
    return window.matchMedia && window.matchMedia("(prefers-reduced-motion: reduce)").matches;
  }

  function detectOS() {
    const uaDataPlatform =
      navigator.userAgentData && typeof navigator.userAgentData.platform === "string"
        ? navigator.userAgentData.platform.toLowerCase()
        : "";
    const platform = (navigator.platform || "").toLowerCase();
    const ua = (navigator.userAgent || "").toLowerCase();
    const combined = `${uaDataPlatform} ${platform} ${ua}`;
    if (combined.includes("win")) return "windows";
    return "macos";
  }

  function formatBytes(bytes) {
    if (!Number.isFinite(bytes) || bytes <= 0) return null;
    return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
  }

  function updateSegmentedThumb(container) {
    const thumb = container.querySelector(".segmented-thumb");
    const active = container.querySelector('.segmented-btn[aria-selected="true"]');
    if (!thumb || !active || active.offsetWidth === 0) return;
    const left = active.offsetLeft - 3;
    thumb.style.width = `${active.offsetWidth}px`;
    thumb.style.transform = `translate3d(${left}px, 0, 0)`;
  }

  function setupSegmented(containerId, onChange) {
    const container = document.getElementById(containerId);
    if (!container) return { select: () => {}, sync: () => {} };
    const buttons = Array.from(container.querySelectorAll(".segmented-btn"));

    function select(value, focusButton, animate) {
      const prevBtn = buttons.find((b) => b.getAttribute("aria-selected") === "true");
      const nextBtn = buttons.find((b) => b.dataset.value === value);

      buttons.forEach((btn) => {
        const isSelected = btn.dataset.value === value;
        btn.setAttribute("aria-selected", isSelected ? "true" : "false");
        btn.tabIndex = isSelected ? 0 : -1;
        if (isSelected && focusButton) btn.focus();
      });
      updateSegmentedThumb(container);
      onChange(value, { animate: Boolean(animate) && prevBtn !== nextBtn });
    }

    buttons.forEach((btn, idx) => {
      btn.addEventListener("click", () => select(btn.dataset.value, false, true));
      btn.addEventListener("keydown", (event) => {
        let nextIdx = null;
        if (event.key === "ArrowRight") nextIdx = (idx + 1) % buttons.length;
        else if (event.key === "ArrowLeft") nextIdx = (idx - 1 + buttons.length) % buttons.length;
        else if (event.key === "Home") nextIdx = 0;
        else if (event.key === "End") nextIdx = buttons.length - 1;
        if (nextIdx !== null) {
          event.preventDefault();
          select(buttons[nextIdx].dataset.value, true, true);
        }
      });
    });

    window.addEventListener("resize", () => updateSegmentedThumb(container));
    return {
      select,
      sync: () => updateSegmentedThumb(container),
    };
  }

  function applyDownloadFields() {
    const versionBadge = document.getElementById("release-version-pill");
    const versionText = document.getElementById("release-version-text");
    const detectedMac = document.getElementById("detected-macos");
    const detectedWin = document.getElementById("detected-windows");

    if (versionBadge) versionBadge.href = state.release.htmlUrl;
    if (versionText) versionText.textContent = `${state.release.tag} • Early Preview`;
    if (detectedMac) detectedMac.hidden = state.detectedOs !== "macos";
    if (detectedWin) detectedWin.hidden = state.detectedOs !== "windows";

    for (const os of ["macos", "windows"]) {
      const asset = state.release[os];
      const cta = document.getElementById(`download-btn-${os}`);
      const verMeta = document.getElementById(`download-version-${os}`);
      const assetMeta = document.getElementById(`asset-meta-${os}`);
      const shaLink = document.getElementById(`sha-link-${os}`);

      if (cta) cta.href = asset.url;
      if (verMeta) {
        const sizeStr = formatBytes(asset.size);
        verMeta.textContent = sizeStr ? `${state.release.tag} • ${sizeStr}` : state.release.tag;
      }
      if (assetMeta) assetMeta.textContent = `${asset.name} • ${OS_REQUIREMENT[os]}`;
      if (shaLink) shaLink.href = asset.shaUrl;
    }
  }

  function renderDownloadCard() {
    const activeOs = state.os;
    document.querySelectorAll("[data-os-panel]").forEach((panel) => {
      const isActive = panel.dataset.osPanel === activeOs;
      panel.classList.toggle("is-active", isActive);
      panel.setAttribute("aria-hidden", isActive ? "false" : "true");
      panel.inert = !isActive;
    });
    document.querySelectorAll("[data-os-meta]").forEach((meta) => {
      const isActive = meta.dataset.osMeta === activeOs;
      meta.classList.toggle("is-active", isActive);
      meta.setAttribute("aria-hidden", isActive ? "false" : "true");
    });
  }

  function renderGuideTab(tabKey, animate) {
    state.guideTab = tabKey;
    document.querySelectorAll(".guide-panel").forEach((panel) => {
      const active = panel.dataset.guide === tabKey;
      panel.hidden = !active;
      panel.classList.remove("is-entering");
      if (active && animate && !prefersReducedMotion()) {
        void panel.offsetWidth;
        panel.classList.add("is-entering");
      }
    });
  }

  function setupGuideDrawer(guideControl) {
    const toggleBtn = document.getElementById("guide-toggle-btn");
    const toggleLabel = document.getElementById("guide-toggle-label");
    const drawer = document.getElementById("guide-drawer");
    if (!toggleBtn || !drawer) return;

    toggleBtn.addEventListener("click", () => {
      const isOpen = drawer.dataset.open === "true";
      const nextOpen = !isOpen;
      drawer.dataset.open = nextOpen ? "true" : "false";
      drawer.setAttribute("aria-hidden", nextOpen ? "false" : "true");
      toggleBtn.setAttribute("aria-expanded", nextOpen ? "true" : "false");
      if (toggleLabel) {
        toggleLabel.textContent = nextOpen ? "Hide Visual Guide" : "How to use?";
      }
      if (nextOpen) {
        requestAnimationFrame(() => guideControl.sync());
      }
    });
  }

  function setAccordionState(acc, nextOpen) {
    const trigger = acc.querySelector(".accordion-trigger");
    const body = acc.querySelector(".drawer-body");
    if (!trigger || !body) return;
    acc.dataset.open = nextOpen ? "true" : "false";
    body.dataset.open = nextOpen ? "true" : "false";
    trigger.setAttribute("aria-expanded", nextOpen ? "true" : "false");
    body.setAttribute("aria-hidden", nextOpen ? "false" : "true");
  }

  function setupAccordions() {
    document.querySelectorAll(".accordion").forEach((acc) => {
      const trigger = acc.querySelector(".accordion-trigger");
      if (!trigger) return;

      trigger.addEventListener("click", () => {
        const nextOpen = acc.dataset.open !== "true";
        const group = acc.dataset.syncGroup;
        if (group) {
          document.querySelectorAll(`.accordion[data-sync-group="${group}"]`).forEach((peer) => {
            setAccordionState(peer, nextOpen);
          });
        } else {
          setAccordionState(acc, nextOpen);
        }
      });
    });
  }

  async function tryWriteClipboard(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch {
        // Fall through to execCommand when blocked in embedded iframes
      }
    }

    try {
      const ta = document.createElement("textarea");
      ta.value = text;
      ta.setAttribute("readonly", "");
      ta.style.position = "fixed";
      ta.style.top = "0";
      ta.style.left = "-9999px";
      ta.style.opacity = "0";
      document.body.appendChild(ta);
      ta.focus();
      ta.select();
      ta.setSelectionRange(0, text.length);
      const ok = document.execCommand("copy");
      document.body.removeChild(ta);
      if (ok) return true;
    } catch {
      // Clipboard blocked by sandbox
    }
    return false;
  }

  function selectElementText(el) {
    try {
      const range = document.createRange();
      range.selectNodeContents(el);
      const sel = window.getSelection();
      if (sel) {
        sel.removeAllRanges();
        sel.addRange(range);
      }
    } catch {
      // Ignore selection error
    }
  }

  function setupCopyButtons() {
    const liveStatus = document.getElementById("sr-status");
    const shortcutHint = state.detectedOs === "windows" ? "Selected (Ctrl+C)" : "Selected (Cmd+C)";

    document.querySelectorAll("[data-copy-target]").forEach((btn) => {
      let resetTimer = null;
      const labelEl = btn.querySelector(".copy-label");
      const defaultLabel = labelEl ? labelEl.textContent : "Copy";

      btn.addEventListener("click", async () => {
        const target = document.getElementById(btn.dataset.copyTarget);
        if (!target) return;
        const text = (target.textContent || "").trim();
        if (!text) return;

        const copied = await tryWriteClipboard(text);
        if (resetTimer) clearTimeout(resetTimer);
        btn.classList.remove("is-copied", "is-selected");

        if (copied) {
          btn.classList.add("is-copied");
          if (labelEl) labelEl.textContent = "Copied!";
          if (liveStatus) liveStatus.textContent = "Copied to clipboard";
        } else {
          selectElementText(target);
          btn.classList.add("is-selected");
          if (labelEl) labelEl.textContent = shortcutHint;
          if (liveStatus) liveStatus.textContent = "Command selected for copying";
        }

        resetTimer = setTimeout(() => {
          btn.classList.remove("is-copied", "is-selected");
          if (labelEl) labelEl.textContent = defaultLabel;
          resetTimer = null;
        }, 2200);
      });
    });
  }

  function setupCursorSpotlight() {
    if (prefersReducedMotion()) return;
    if (window.matchMedia && !window.matchMedia("(hover: hover)").matches) return;

    const cards = Array.from(document.querySelectorAll(".spotlight-surface"));
    const rects = new WeakMap();

    window.addEventListener(
      "scroll",
      () => {
        cards.forEach((c) => rects.delete(c));
      },
      { passive: true }
    );

    cards.forEach((card) => {
      let rafId = 0;
      let latestX = 0;
      let latestY = 0;

      card.addEventListener("pointerenter", () => {
        rects.set(card, card.getBoundingClientRect());
        card.style.setProperty("--spot-opacity", "1");
      });

      card.addEventListener("pointermove", (event) => {
        let rect = rects.get(card);
        if (!rect) {
          rect = card.getBoundingClientRect();
          rects.set(card, rect);
        }
        latestX = event.clientX - rect.left;
        latestY = event.clientY - rect.top;
        if (!rafId) {
          rafId = requestAnimationFrame(() => {
            rafId = 0;
            card.style.setProperty("--mx", `${latestX.toFixed(1)}px`);
            card.style.setProperty("--my", `${latestY.toFixed(1)}px`);
          });
        }
      });

      card.addEventListener("pointerleave", () => {
        rects.delete(card);
        card.style.setProperty("--spot-opacity", "0");
      });
    });
  }

  function setupScrollChoreography() {
    const topbar = document.getElementById("topbar");
    const stageWrap = document.querySelector(".stage-wrap");
    const stageFrame = document.getElementById("stage-frame");
    const navLinks = Array.from(document.querySelectorAll(".nav-links a[href^='#']"));
    const allAnchorLinks = Array.from(document.querySelectorAll(".topbar a[href^='#']"));
    const sections = navLinks
      .map((link) => ({
        link,
        el: document.querySelector(link.getAttribute("href")),
        top: 0,
      }))
      .filter((entry) => entry.el);

    function measureSections() {
      sections.forEach((entry) => {
        entry.top = entry.el.offsetTop;
      });
    }
    measureSections();
    window.addEventListener("resize", measureSections, { passive: true });

    const reduced = prefersReducedMotion();

    // Smart centered anchor scrolling: fits & centers sections cleanly below the sticky header
    allAnchorLinks.forEach((link) => {
      link.addEventListener("click", (event) => {
        const href = link.getAttribute("href");
        if (!href || !href.startsWith("#")) return;
        const target = document.querySelector(href);
        if (!target) return;

        event.preventDefault();
        const headerH = topbar ? topbar.offsetHeight : 64;
        const availH = Math.max(320, window.innerHeight - headerH);

        let destY;
        if (href === "#download") {
          destY = 0;
        } else if (href === "#interface" && stageFrame && window.innerWidth > 960) {
          // Scroll directly to the aligned resting position where the sticky Start Page locks beside the text
          const grid = target.querySelector(".overview-grid") || target;
          const gridTop = grid.getBoundingClientRect().top + window.scrollY;
          const stageH = stageFrame.offsetHeight;
          const alignedTop = gridTop + Math.max(0, grid.offsetHeight - stageH);
          if (stageH <= availH - 28) {
            destY = alignedTop - headerH - (availH - stageH) / 2;
          } else {
            destY = alignedTop - headerH - 20;
          }
        } else {
          const rect = target.getBoundingClientRect();
          const elTop = rect.top + window.scrollY;
          const elH = target.offsetHeight;
          if (elH <= availH - 28) {
            destY = elTop - headerH - (availH - elH) / 2;
          } else {
            destY = elTop - headerH - 24;
          }
        }

        destY = Math.max(0, Math.round(destY));
        window.scrollTo({ top: destY, behavior: reduced ? "auto" : "smooth" });
        if (history.replaceState) {
          history.replaceState(null, "", href === "#download" ? window.location.pathname : href);
        }
      });
    });

    const revealEls = Array.from(document.querySelectorAll("[data-reveal]"));

    if (!reduced && "IntersectionObserver" in window) {
      const vh = window.innerHeight || 800;

      revealEls.forEach((el) => {
        const rect = el.getBoundingClientRect();
        if (rect.top < vh * 0.96) {
          el.classList.add("is-visible");
        }
      });

      document.documentElement.classList.add("anim-ready");

      const revealObserver = new IntersectionObserver(
        (entries) => {
          entries.forEach((entry) => {
            if (entry.isIntersecting) {
              entry.target.classList.add("is-visible");
            } else if (entry.boundingClientRect.top > window.innerHeight * 0.98) {
              entry.target.classList.remove("is-visible");
            }
          });
        },
        {
          threshold: 0.01,
          rootMargin: "0px 0px -24px 0px",
        }
      );

      revealEls.forEach((el) => revealObserver.observe(el));
    }

    let ticking = false;
    function onScrollFrame() {
      ticking = false;
      const y = window.scrollY || 0;

      if (topbar) {
        topbar.classList.toggle("is-scrolled", y > 18);
      }

      if (sections.length > 0) {
        const probeY = y + Math.min(260, window.innerHeight * 0.35);
        let current = sections[0];
        for (const entry of sections) {
          if (entry.top <= probeY) current = entry;
        }
        sections.forEach((entry) => {
          entry.link.classList.toggle("is-active", entry === current && y > 40);
        });
      }

      // Smooth upward glide into the sticky lock point below the header, then crisp 1:1 lock
      if (stageWrap && stageFrame && !reduced && window.innerWidth > 960) {
        const rect = stageWrap.getBoundingClientRect();
        const vh = window.innerHeight || 800;
        const lockTop = 84;
        if (rect.top <= lockTop + 2) {
          stageFrame.style.transform = "";
        } else if (rect.top < vh) {
          const progress = Math.min(1, Math.max(0, (vh - rect.top) / Math.max(1, vh - lockTop)));
          const eased = 1 - Math.pow(1 - progress, 2);
          const translateY = (1 - eased) * 28;
          const scale = 0.975 + 0.025 * eased;
          stageFrame.style.transform = `translate3d(0, ${translateY.toFixed(1)}px, 0) scale(${scale.toFixed(4)})`;
        }
      } else if (stageFrame) {
        stageFrame.style.transform = "";
      }
    }

    window.addEventListener(
      "scroll",
      () => {
        if (!ticking) {
          ticking = true;
          requestAnimationFrame(onScrollFrame);
        }
      },
      { passive: true }
    );
    onScrollFrame();
  }

  function setupLightbox() {
    const lightbox = document.getElementById("lightbox");
    const lightboxImg = document.getElementById("lightbox-img");
    const lightboxCaption = document.getElementById("lightbox-caption");
    const closeBtn = document.getElementById("lightbox-close");
    if (!lightbox || !lightboxImg) return;

    let lastFocus = null;

    function open(src, alt) {
      lastFocus = document.activeElement;
      lightboxImg.src = src;
      lightboxImg.alt = alt || "";
      if (lightboxCaption) lightboxCaption.textContent = alt || "";
      lightbox.setAttribute("aria-hidden", "false");
      lightbox.classList.add("is-open");
      if (closeBtn) closeBtn.focus();
    }

    function close() {
      if (!lightbox.classList.contains("is-open")) return;
      lightbox.classList.remove("is-open");
      lightbox.setAttribute("aria-hidden", "true");
      if (lastFocus && typeof lastFocus.focus === "function") lastFocus.focus();
    }

    document.querySelectorAll("[data-lightbox-src]").forEach((trigger) => {
      trigger.addEventListener("click", () => {
        open(trigger.dataset.lightboxSrc, trigger.dataset.lightboxAlt);
      });
    });

    if (closeBtn) closeBtn.addEventListener("click", close);
    lightbox.addEventListener("click", (event) => {
      if (event.target === lightbox) close();
    });
    document.addEventListener("keydown", (event) => {
      if (event.key === "Escape") close();
    });
  }

  async function hydrateLatestRelease() {
    try {
      const res = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, {
        headers: { Accept: "application/vnd.github+json" },
      });
      if (!res.ok) return;
      const data = await res.json();
      if (!data || typeof data.tag_name !== "string") return;

      const assets = Array.isArray(data.assets) ? data.assets : [];
      const findAsset = (pred) => assets.find((a) => a && typeof a.name === "string" && pred(a.name));

      const macDmg = findAsset((n) => n.endsWith(".dmg") && !n.endsWith(".sha256"));
      const macSha = findAsset((n) => n.endsWith(".dmg.sha256"));
      const winZip = findAsset((n) => n.endsWith(".zip") && !n.endsWith(".sha256"));
      const winSha = findAsset((n) => n.endsWith(".zip.sha256"));

      state.release.tag = data.tag_name;
      if (typeof data.html_url === "string") state.release.htmlUrl = data.html_url;

      if (macDmg && typeof macDmg.browser_download_url === "string") {
        state.release.macos.name = macDmg.name;
        state.release.macos.url = macDmg.browser_download_url;
        state.release.macos.size = macDmg.size;
      }
      if (macSha && typeof macSha.browser_download_url === "string") {
        state.release.macos.shaUrl = macSha.browser_download_url;
      }
      if (winZip && typeof winZip.browser_download_url === "string") {
        state.release.windows.name = winZip.name;
        state.release.windows.url = winZip.browser_download_url;
        state.release.windows.size = winZip.size;
      }
      if (winSha && typeof winSha.browser_download_url === "string") {
        state.release.windows.shaUrl = winSha.browser_download_url;
      }

      applyDownloadFields();
    } catch {
      // Offline or GitHub API rate-limited: v0.1.0 fallback links remain active.
    }
  }

  document.addEventListener("DOMContentLoaded", () => {
    const osControl = setupSegmented("os-segmented", (os) => {
      state.os = os;
      renderDownloadCard();
    });

    const guideControl = setupSegmented("guide-segmented", (tab, opts) => {
      renderGuideTab(tab, opts.animate);
    });

    applyDownloadFields();
    osControl.select(state.os, false, false);
    guideControl.select("host", false, false);
    setupGuideDrawer(guideControl);
    setupAccordions();
    setupCopyButtons();
    setupCursorSpotlight();
    setupLightbox();
    setupScrollChoreography();
    hydrateLatestRelease();

    requestAnimationFrame(() => {
      osControl.sync();
      guideControl.sync();
    });
  });
})();
