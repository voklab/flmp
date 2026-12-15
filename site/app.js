(() => {
  "use strict";

  const REPO = "voklab/flmp";
  const FALLBACK_TAG = "v0.2.0";
  const RELEASES_BASE = `https://github.com/${REPO}/releases`;
  const LATEST_DOWNLOAD_BASE = `${RELEASES_BASE}/latest/download`;

  const detected = detectOS();
  const state = {
    os: detected.os,
    detectedOs: detected.matched ? detected.os : null,
    guideTab: "host",
    release: {
      tag: FALLBACK_TAG,
      htmlUrl: `${RELEASES_BASE}/latest`,
      macos: {
        name: "FLMP-macos-arm64.dmg",
        url: `${LATEST_DOWNLOAD_BASE}/FLMP-macos-arm64.dmg`,
        shaUrl: `${LATEST_DOWNLOAD_BASE}/FLMP-macos-arm64.dmg.sha256`,
        size: null,
      },
      windows: {
        name: "FLMP-windows-x64.zip",
        url: `${LATEST_DOWNLOAD_BASE}/FLMP-windows-x64.zip`,
        shaUrl: `${LATEST_DOWNLOAD_BASE}/FLMP-windows-x64.zip.sha256`,
        size: null,
      },
    },
  };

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
    if (combined.includes("win")) return { os: "windows", matched: true };
    if (
      (combined.includes("mac") || combined.includes("darwin")) &&
      !combined.includes("iphone") &&
      !combined.includes("ipad") &&
      !combined.includes("ipod")
    ) {
      return { os: "macos", matched: true };
    }
    return { os: "macos", matched: false };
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

    window.addEventListener("resize", () => updateSegmentedThumb(container), { passive: true });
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
      const shaCmd = document.getElementById(`sha-cmd-${os}`);

      if (cta) cta.href = asset.url;
      if (verMeta) {
        const sizeStr = formatBytes(asset.size);
        verMeta.textContent = sizeStr ? `${state.release.tag} • ${sizeStr}` : state.release.tag;
      }
      if (assetMeta) assetMeta.textContent = `${asset.name} • ${OS_REQUIREMENT[os]}`;
      if (shaLink) shaLink.href = asset.shaUrl;
      if (shaCmd) {
        shaCmd.textContent =
          os === "macos"
            ? `shasum -a 256 -c ${asset.name}.sha256`
            : `Get-FileHash ${asset.name} -Algorithm SHA256`;
      }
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

  function renderGuideTab(tabKey) {
    state.guideTab = tabKey;
    document.querySelectorAll(".guide-panel").forEach((panel) => {
      const isActive = panel.dataset.guide === tabKey;
      panel.classList.toggle("is-active", isActive);
      panel.setAttribute("aria-hidden", isActive ? "false" : "true");
      panel.inert = !isActive;
    });
  }

  function setDrawerOpen(body, trigger, nextOpen) {
    body.dataset.open = nextOpen ? "true" : "false";
    body.setAttribute("aria-hidden", nextOpen ? "false" : "true");
    body.inert = !nextOpen;
    if (trigger) trigger.setAttribute("aria-expanded", nextOpen ? "true" : "false");
  }

  function setupAccordions() {
    document.querySelectorAll(".accordion").forEach((acc) => {
      const trigger = acc.querySelector(".accordion-trigger");
      const body = acc.querySelector(".drawer-body");
      if (!trigger || !body) return;
      body.inert = acc.dataset.open !== "true";

      trigger.addEventListener("click", () => {
        const nextOpen = acc.dataset.open !== "true";
        const group = acc.dataset.syncGroup;
        const targets = group
          ? document.querySelectorAll(`.accordion[data-sync-group="${group}"]`)
          : [acc];
        targets.forEach((peer) => {
          peer.dataset.open = nextOpen ? "true" : "false";
          setDrawerOpen(
            peer.querySelector(".drawer-body"),
            peer.querySelector(".accordion-trigger"),
            nextOpen
          );
        });
      });
    });
  }

  async function tryWriteClipboard(text) {
    if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
      try {
        await navigator.clipboard.writeText(text);
        return true;
      } catch {
        // Sandboxed iframes block async clipboard API; fall through to execCommand.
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
    } catch {}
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
    } catch {}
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

    let rectsDirty = false;

    window.addEventListener(
      "scroll",
      () => {
        rectsDirty = true;
      },
      { passive: true }
    );

    cards.forEach((card) => {
      let rafId = 0;
      let latestX = 0;
      let latestY = 0;

      card.addEventListener("pointerenter", () => {
        rects.set(card, card.getBoundingClientRect());
        rectsDirty = false;
        card.style.setProperty("--spot-opacity", "1");
      });

      card.addEventListener("pointermove", (event) => {
        let rect = rectsDirty ? null : rects.get(card);
        if (!rect) {
          rect = card.getBoundingClientRect();
          rects.set(card, rect);
          rectsDirty = false;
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

  function setupScrollChoreography(guideControl) {
    const topbar = document.getElementById("topbar");
    const mainEl = document.getElementById("main-content");
    const scrollCue = document.getElementById("scroll-cue");
    const overviewGrid = document.querySelector(".overview-grid");
    const stageFrame = document.getElementById("stage-frame");
    const overviewCopy = document.querySelector(".overview-copy");
    const navLinks = Array.from(document.querySelectorAll(".nav-links a[href^='#']"));
    const allAnchorLinks = Array.from(document.querySelectorAll(".topbar a[href^='#'], #scroll-cue"));
    const sections = navLinks
      .map((link) => ({
        link,
        el: document.querySelector(link.getAttribute("href")),
        top: 0,
      }))
      .filter((entry) => entry.el);

    const layout = {
      vh: window.innerHeight || 800,
      vw: window.innerWidth || 1200,
      scale: 1,
      headerH: 65,
      gridTop: 0,
      gridH: 0,
      stageH: 0,
      maxScroll: 0,
    };

    const snapIds = ["#download", "#interface", "#sync", "#how-it-works", "#compatibility"];
    const sectionMetrics = new Map();

    function measureLayout() {
      const y = window.scrollY || 0;
      const rootFs = parseFloat(getComputedStyle(document.documentElement).fontSize) || 16;
      layout.scale = Math.max(0.75, rootFs / 16);
      layout.vh = window.innerHeight || 800;
      layout.vw = window.innerWidth || 1200;
      layout.headerH = topbar ? topbar.offsetHeight : Math.round(65 * layout.scale);
      layout.maxScroll = Math.max(0, document.documentElement.scrollHeight - layout.vh);
      const stickyGap = Math.round(19 * layout.scale);
      document.documentElement.style.setProperty("--header-h", `${layout.headerH}px`);
      document.documentElement.style.setProperty("--sticky-offset", `${layout.headerH + stickyGap}px`);

      sections.forEach((entry) => {
        entry.top = entry.el.getBoundingClientRect().top + y;
      });
      if (overviewGrid && stageFrame) {
        layout.gridTop = overviewGrid.getBoundingClientRect().top + y;
        layout.gridH = overviewGrid.offsetHeight;
        layout.stageH = stageFrame.offsetHeight;
      }

      sectionMetrics.clear();
      snapIds.forEach((id) => {
        const el = document.querySelector(id);
        if (!el) return;
        sectionMetrics.set(id, {
          top: el.getBoundingClientRect().top + y,
          height: el.offsetHeight,
        });
      });
    }

    function getSectionTargetY(href) {
      const availH = Math.max(320, layout.vh - layout.headerH);
      const s = layout.scale;
      const minPad = Math.round(19 * s);
      const fitMargin = Math.round(28 * s);
      let destY = 0;

      if (href === "#download") {
        destY = 0;
      } else if (href === "#interface" && overviewGrid && stageFrame && layout.vw > 960) {
        const alignedTop = layout.gridTop + Math.max(0, layout.gridH - layout.stageH);
        const topPad = layout.stageH <= availH - fitMargin ? Math.max(minPad, (availH - layout.stageH) / 2) : minPad;
        destY = alignedTop - layout.headerH - topPad;
      } else {
        const m = sectionMetrics.get(href);
        const el = m ? null : document.querySelector(href);
        const elTop = m ? m.top : el ? el.getBoundingClientRect().top + (window.scrollY || 0) : 0;
        const elH = m ? m.height : el ? el.offsetHeight : 0;
        destY =
          elH <= availH - fitMargin
            ? elTop - layout.headerH - (availH - elH) / 2
            : elTop - layout.headerH - Math.round(24 * s);
      }

      return Math.max(0, Math.min(layout.maxScroll, Math.round(destY)));
    }

    const reduced = prefersReducedMotion();
    const revealEls = Array.from(document.querySelectorAll("[data-reveal]"));
    let revealObserver = null;

    if (!reduced && "IntersectionObserver" in window) {
      revealEls.forEach((el) => {
        if (el.getBoundingClientRect().top < layout.vh * 0.96) {
          el.classList.add("is-visible");
        }
      });

      document.documentElement.classList.add("anim-ready");

      revealObserver = new IntersectionObserver(
        (entries) => {
          entries.forEach((entry) => {
            if (entry.isIntersecting) {
              entry.target.classList.add("is-visible");
              revealObserver.unobserve(entry.target);
            }
          });
        },
        {
          threshold: 0.01,
          rootMargin: "0px 0px -20px 0px",
        }
      );

      revealEls.forEach((el) => {
        if (!el.classList.contains("is-visible")) revealObserver.observe(el);
      });
    }

    let lastScrolled = null;
    let lastCueHidden = null;
    let lastActiveIdx = -2;
    let lastParallaxKey = "";

    function applyScrollEffects(y) {
      if (topbar) {
        const isScrolled = y > 18;
        if (isScrolled !== lastScrolled) {
          lastScrolled = isScrolled;
          topbar.classList.toggle("is-scrolled", isScrolled);
        }
      }
      if (scrollCue) {
        const isHidden = y > 36;
        if (isHidden !== lastCueHidden) {
          lastCueHidden = isHidden;
          scrollCue.classList.toggle("is-hidden", isHidden);
        }
      }

      if (sections.length > 0) {
        let activeIdx = -1;
        if (y > 40) {
          const probeY = y + Math.min(260 * layout.scale, layout.vh * 0.35);
          activeIdx = 0;
          for (let i = 0; i < sections.length; i += 1) {
            if (sections[i].top <= probeY) activeIdx = i;
          }
        }
        if (activeIdx !== lastActiveIdx) {
          lastActiveIdx = activeIdx;
          sections.forEach((entry, i) => {
            const active = i === activeIdx;
            entry.link.classList.toggle("is-active", active);
            if (active) entry.link.setAttribute("aria-current", "location");
            else entry.link.removeAttribute("aria-current");
          });
        }
      }

      if (overviewGrid && stageFrame && overviewCopy && !reduced && layout.vw > 960) {
        const availH = Math.max(320, layout.vh - layout.headerH);
        const s = layout.scale;
        const minPad = Math.round(19 * s);
        const fitMargin = Math.round(28 * s);
        const topPad = layout.stageH <= availH - fitMargin ? Math.max(minPad, (availH - layout.stageH) / 2) : minPad;
        const runway = Math.max(1, layout.gridH - layout.stageH);
        const startY = layout.gridTop - layout.vh * 0.92;
        const endY = layout.gridTop - (layout.headerH + topPad) + runway;

        const p = Math.min(1, Math.max(0, (y - startY) / Math.max(1, endY - startY)));
        const key = p <= 0 ? "0" : p >= 1 ? "1" : p.toFixed(4);
        if (key === lastParallaxKey) return;
        lastParallaxKey = key;

        if (p >= 1) {
          stageFrame.style.transform = "";
          stageFrame.style.opacity = "1";
          overviewCopy.style.transform = "";
          overviewCopy.style.opacity = "1";
        } else {
          const eased = 1 - Math.pow(1 - p, 2);
          const imgTy = (1 - eased) * (44 * s);
          const imgSc = 0.982 + 0.018 * eased;
          const imgOp = 0.25 + 0.75 * Math.min(1, p * 1.6);
          stageFrame.style.transform = `translate3d(0, ${imgTy.toFixed(1)}px, 0) scale(${imgSc.toFixed(4)})`;
          stageFrame.style.opacity = imgOp.toFixed(3);

          const copyTy = (1 - eased) * (116 * s);
          const copyOp = 0.2 + 0.8 * Math.min(1, p * 1.5);
          overviewCopy.style.transform = `translate3d(0, ${copyTy.toFixed(1)}px, 0)`;
          overviewCopy.style.opacity = copyOp.toFixed(3);
        }
      } else if (lastParallaxKey !== "reset") {
        lastParallaxKey = "reset";
        if (stageFrame) {
          stageFrame.style.transform = "";
          stageFrame.style.opacity = "";
        }
        if (overviewCopy) {
          overviewCopy.style.transform = "";
          overviewCopy.style.opacity = "";
        }
      }
    }

    let scrollRaf = 0;
    let isProgrammatic = false;
    let snapTimer = 0;
    let pointerDown = false;
    let lastSettledY = -1;
    let resizeDebounce = 0;
    const scrollKeys = new Set(["ArrowUp", "ArrowDown", "PageUp", "PageDown", "Home", "End", " "]);

    function clearSoftSnap() {
      if (snapTimer) {
        clearTimeout(snapTimer);
        snapTimer = 0;
      }
    }

    function stopProgrammaticScroll() {
      if (scrollRaf) {
        cancelAnimationFrame(scrollRaf);
        scrollRaf = 0;
      }
      isProgrammatic = false;
      window.removeEventListener("wheel", stopProgrammaticScroll);
      window.removeEventListener("touchstart", stopProgrammaticScroll);
      window.removeEventListener("pointerdown", stopProgrammaticScroll);
      window.removeEventListener("keydown", onKeyCancel);
    }

    function onKeyCancel(event) {
      if (scrollKeys.has(event.key)) stopProgrammaticScroll();
    }

    function scrollToPosition(targetY, minMs, maxMs, onDone, easingMode) {
      stopProgrammaticScroll();
      clearSoftSnap();
      const destY = Math.max(0, Math.min(layout.maxScroll, Math.round(targetY)));
      const startY = window.scrollY || 0;
      const delta = destY - startY;
      const dist = Math.abs(delta);
      if (dist < 2) {
        if (onDone) onDone();
        return;
      }

      if (reduced) {
        window.scrollTo({ top: destY, left: 0, behavior: "instant" });
        applyScrollEffects(destY);
        if (onDone) onDone();
        return;
      }

      const lo = minMs || 460;
      const hi = maxMs || 860;
      const duration = Math.min(hi, Math.max(lo, lo + (dist / layout.scale) * 0.16));
      let startTime = 0;
      isProgrammatic = true;

      window.addEventListener("wheel", stopProgrammaticScroll, { passive: true, once: true });
      window.addEventListener("touchstart", stopProgrammaticScroll, { passive: true, once: true });
      window.addEventListener("pointerdown", stopProgrammaticScroll, { passive: true, once: true });
      window.addEventListener("keydown", onKeyCancel);

      function step(now) {
        if (!startTime) startTime = now;
        const t = Math.min(1, (now - startTime) / duration);
        const eased =
          easingMode === "softSine"
            ? 0.5 - 0.5 * Math.cos(Math.PI * t)
            : t < 0.5
              ? 4 * t * t * t
              : 1 - Math.pow(-2 * t + 2, 3) / 2;
        const curY = startY + delta * eased;
        window.scrollTo({ top: curY, left: 0, behavior: "instant" });
        applyScrollEffects(curY);
        if (t < 1) {
          scrollRaf = requestAnimationFrame(step);
        } else {
          lastSettledY = destY;
          stopProgrammaticScroll();
          if (onDone) onDone();
        }
      }

      scrollRaf = requestAnimationFrame(step);
    }

    const toggleBtn = document.getElementById("guide-toggle-btn");
    const toggleLabel = document.getElementById("guide-toggle-label");
    const drawer = document.getElementById("guide-drawer");
    const guideCard = drawer ? drawer.querySelector(".guide-shell") : null;

    function getGuideTargetY() {
      if (!drawer) return null;
      const availH = Math.max(320, layout.vh - layout.headerH);
      const s = layout.scale;
      const cardTop = (guideCard || drawer).getBoundingClientRect().top + (window.scrollY || 0);
      const cardH = guideCard ? guideCard.offsetHeight : 0;
      const destY =
        cardH > 0 && cardH <= availH - Math.round(28 * s)
          ? cardTop - layout.headerH - (availH - cardH) / 2
          : cardTop - layout.headerH - Math.round(18 * s);
      return Math.max(0, Math.min(layout.maxScroll, Math.round(destY)));
    }

    function scheduleSoftSnap() {
      clearSoftSnap();
      if (reduced || isProgrammatic || pointerDown || layout.vw <= 960) return;
      if (document.body.classList.contains("lightbox-open")) return;

      snapTimer = setTimeout(() => {
        snapTimer = 0;
        if (isProgrammatic || pointerDown || layout.vw <= 960) return;
        measureLayout();
        const curY = Math.round(window.scrollY || 0);
        if (Math.abs(curY - lastSettledY) < 6) return;

        // Leave footer / Good-to-know notes freely scrollable at the bottom.
        const compatY = getSectionTargetY("#compatibility");
        if (curY > compatY + Math.round(120 * layout.scale)) return;

        const targets = snapIds.map((id) => getSectionTargetY(id));
        if (drawer && drawer.dataset.open === "true") {
          const guideY = getGuideTargetY();
          if (guideY !== null) targets.push(guideY);
        }

        let bestY = null;
        let bestDist = Infinity;
        for (const ty of targets) {
          const d = Math.abs(ty - curY);
          if (d < bestDist) {
            bestDist = d;
            bestY = ty;
          }
        }

        const captureRadius = Math.min(Math.round(130 * layout.scale), layout.vh * 0.16);
        const minDelta = Math.round(14 * layout.scale);
        if (bestY !== null && bestDist > minDelta && bestDist <= captureRadius) {
          scrollToPosition(bestY, 540, 700, null, "softSine");
        }
      }, 280);
    }

    allAnchorLinks.forEach((link) => {
      link.addEventListener("click", (event) => {
        const href = link.getAttribute("href");
        if (!href || !href.startsWith("#")) return;
        const target = document.querySelector(href);
        if (!target) return;

        event.preventDefault();
        measureLayout();

        const destY = getSectionTargetY(href);
        scrollToPosition(destY, 460, 860, () => {
          target.focus({ preventScroll: true });
        });
        if (history.replaceState) {
          history.replaceState(null, "", href === "#download" ? window.location.pathname : href);
        }
      });
    });

    if (toggleBtn && drawer) {
      drawer.inert = drawer.dataset.open !== "true";
      let guideImgsDecoded = false;
      drawer.addEventListener("transitionend", (event) => {
        if (event.target === drawer && event.propertyName === "grid-template-rows") {
          measureLayout();
          applyScrollEffects(window.scrollY || 0);
        }
      });
      toggleBtn.addEventListener("click", () => {
        const nextOpen = drawer.dataset.open !== "true";
        setDrawerOpen(drawer, toggleBtn, nextOpen);
        if (toggleLabel) toggleLabel.textContent = nextOpen ? "Hide guide" : "How to use?";

        if (nextOpen) {
          if (!guideImgsDecoded) {
            guideImgsDecoded = true;
            drawer.querySelectorAll("img").forEach((img) => {
              img.loading = "eager";
              if (typeof img.decode === "function") img.decode().catch(() => {});
            });
          }
          requestAnimationFrame(() => guideControl.sync());
          setTimeout(() => {
            measureLayout();
            const targetTop = getGuideTargetY();
            if (targetTop !== null) scrollToPosition(targetTop, 500, 680);
          }, 90);
        }
      });
    }

    window.addEventListener("pointerdown", () => {
      pointerDown = true;
      clearSoftSnap();
    }, { passive: true });
    window.addEventListener("pointerup", () => {
      pointerDown = false;
    }, { passive: true });
    window.addEventListener("pointercancel", () => {
      pointerDown = false;
    }, { passive: true });

    let ticking = false;
    window.addEventListener(
      "scroll",
      () => {
        if (isProgrammatic) return;
        lastSettledY = -1;
        scheduleSoftSnap();
        if (ticking) return;
        ticking = true;
        requestAnimationFrame(() => {
          ticking = false;
          applyScrollEffects(window.scrollY || 0);
        });
      },
      { passive: true }
    );

    if (mainEl && "ResizeObserver" in window) {
      new ResizeObserver(() => {
        if (isProgrammatic) return;
        if (resizeDebounce) clearTimeout(resizeDebounce);
        resizeDebounce = setTimeout(() => {
          resizeDebounce = 0;
          if (isProgrammatic) return;
          measureLayout();
          applyScrollEffects(window.scrollY || 0);
        }, 120);
      }).observe(mainEl);
    }

    window.addEventListener("resize", () => {
      measureLayout();
      applyScrollEffects(window.scrollY || 0);
    }, { passive: true });
    window.addEventListener("load", () => {
      measureLayout();
      applyScrollEffects(window.scrollY || 0);
    }, { passive: true });

    measureLayout();
    applyScrollEffects(window.scrollY || 0);
  }

  function setupLightbox() {
    const lightbox = document.getElementById("lightbox");
    const lightboxImg = document.getElementById("lightbox-img");
    const lightboxCaption = document.getElementById("lightbox-caption");
    const closeBtn = document.getElementById("lightbox-close");
    const bgRoots = [document.getElementById("topbar"), document.querySelector(".page-shell")].filter(Boolean);
    if (!lightbox || !lightboxImg) return;

    let lastFocus = null;

    function open(src, alt) {
      lastFocus = document.activeElement;
      lightboxImg.src = src;
      lightboxImg.alt = alt || "";
      if (lightboxCaption) lightboxCaption.textContent = alt || "";
      bgRoots.forEach((el) => {
        el.inert = true;
      });
      document.body.classList.add("lightbox-open");
      lightbox.inert = false;
      lightbox.setAttribute("aria-hidden", "false");
      lightbox.classList.add("is-open");
      if (closeBtn) closeBtn.focus();
    }

    function close() {
      if (!lightbox.classList.contains("is-open")) return;
      lightbox.classList.remove("is-open");
      lightbox.setAttribute("aria-hidden", "true");
      lightbox.inert = true;
      document.body.classList.remove("lightbox-open");
      bgRoots.forEach((el) => {
        el.inert = false;
      });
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
      if (!lightbox.classList.contains("is-open")) return;
      if (event.key === "Escape") {
        close();
      } else if (event.key === "Tab" && closeBtn) {
        event.preventDefault();
        closeBtn.focus();
      }
    });
  }

  async function hydrateLatestRelease() {
    const controller = typeof AbortController === "function" ? new AbortController() : null;
    const timer = controller ? setTimeout(() => controller.abort(), 8000) : null;
    try {
      const res = await fetch(`https://api.github.com/repos/${REPO}/releases/latest`, {
        headers: { Accept: "application/vnd.github+json" },
        signal: controller ? controller.signal : undefined,
      });
      if (!res.ok) return;
      const data = await res.json();
      if (!data || typeof data.tag_name !== "string") return;

      const assets = Array.isArray(data.assets) ? data.assets : [];
      const findAsset = (pred) => assets.find((a) => a && typeof a.name === "string" && pred(a.name));

      const macDmg = findAsset((n) => n.toLowerCase().includes("arm64") && n.endsWith(".dmg") && !n.endsWith(".sha256"));
      const macSha = findAsset((n) => n.toLowerCase().includes("arm64") && n.endsWith(".dmg.sha256"));
      const winZip = findAsset((n) => n.toLowerCase().includes("windows") && n.endsWith(".zip") && !n.endsWith(".sha256"));
      const winSha = findAsset((n) => n.toLowerCase().includes("windows") && n.endsWith(".zip.sha256"));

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
    } catch {} finally {
      if (timer) clearTimeout(timer);
    }
  }

  document.addEventListener("DOMContentLoaded", () => {
    const osControl = setupSegmented("os-segmented", (os) => {
      state.os = os;
      renderDownloadCard();
    });

    const guideControl = setupSegmented("guide-segmented", (tab) => {
      renderGuideTab(tab);
    });

    applyDownloadFields();
    osControl.select(state.os, false, false);
    guideControl.select("host", false, false);
    setupScrollChoreography(guideControl);
    setupAccordions();
    setupCopyButtons();
    setupCursorSpotlight();
    setupLightbox();
    hydrateLatestRelease();

    requestAnimationFrame(() => {
      osControl.sync();
      guideControl.sync();
    });
  });
})();
