import init, { start_widget } from "./bevy_graph_view.js";

// Winit owns the first canvas for the lifetime of the page, even while detached.
let canvas, wasm, owner, rendererContext;
let contextLost = false;
let nextCanvas = 0;

const css = `
.bgv { position:relative; container-type:inline-size;
  isolation:isolate; overflow:hidden; border-radius:16px; border:1px solid var(--bgv-line);
  background:var(--bgv-bg); color:var(--bgv-ink); font:500 13px/1.4 system-ui,sans-serif; }
.bgv canvas { position:absolute; inset:0; display:block; width:100%!important;
  height:100%!important; touch-action:pan-y; }
.bgv :focus-visible { outline:2px solid var(--bgv-accent); outline-offset:2px; }
.bgv canvas:focus-visible { outline-offset:-3px; }
.bgv-hud { position:relative; display:grid; grid-template-columns:minmax(0,1fr);
  grid-template-rows:auto minmax(200px,1fr) auto; min-height:clamp(480px,72vh,760px);
  box-sizing:border-box; gap:8px; padding:10px; pointer-events:none; }
.bgv-viewport { position:absolute; inset:0; pointer-events:auto; overflow:hidden; }
.bgv-bar,.bgv-bottom,.bgv-inspector { position:relative; z-index:1; padding:8px; min-width:0; overflow-wrap:anywhere;
  pointer-events:auto; border:1px solid var(--bgv-line); border-radius:12px;
  background:var(--bgv-panel); }
.bgv-bar { grid-row:1; }
.bgv-bottom { grid-row:3; }
.bgv-row { display:flex; align-items:center; gap:6px; flex-wrap:wrap; }
.bgv button,.bgv-pill { font:inherit; padding:4px 9px; border:1px solid var(--bgv-line);
  border-radius:999px; color:inherit; background:var(--bgv-bg); }
.bgv button { cursor:pointer; }
.bgv button[aria-pressed="true"],.bgv-pill { color:var(--bgv-accent); border-color:currentColor; }
.bgv button[aria-pressed="true"] { background:var(--bgv-accent-soft); }
.bgv button.bgv-primary { background:var(--bgv-cta-bg); color:var(--bgv-accent-text);
  border-color:var(--bgv-cta-bg); font-weight:750; max-width:100%; }
.bgv input { flex:1; min-width:100px; accent-color:var(--bgv-accent); }
.bgv-labels { position:absolute; inset:0; pointer-events:none; overflow:hidden; }
.bgv-labels span { position:absolute; top:0; left:0; padding:1px 5px; border-radius:5px;
  max-width:160px; white-space:nowrap; overflow:hidden; text-overflow:ellipsis;
  background:var(--bgv-panel); color:var(--bgv-ink); }
.bgv-labels .selected { color:var(--bgv-accent); font-weight:750; }
.bgv-inspector { grid-row:2; justify-self:end; align-self:start; width:min(290px,100%);
  box-sizing:border-box; max-height:200px; overflow:auto; }
@container (max-width:640px) {
  .bgv-hud { grid-template-rows:auto minmax(220px,1fr) auto auto; }
  .bgv-viewport { position:relative; inset:auto; grid-row:2; min-height:220px; border-radius:12px; }
  .bgv-inspector { grid-row:3; width:100%; max-height:128px; }
  .bgv-bottom { grid-row:4; }
}
.bgv-inspector h3,.bgv-inspector p,.bgv-inspector ul { margin:6px 0; }
.bgv-epoch,.bgv-hint { color:var(--bgv-muted); margin:4px 0; }
.bgv [data-drift="true"] { color:var(--warm); }
.bgv [data-status="bounded"] { color:var(--gold); }
.bgv [data-status="unresolved"] { color:var(--bgv-secondary); }
.bgv [data-status="proven_absent"] { color:var(--bgv-muted); }
`;

const fallbackCss = `
.bgv-fallback { position:relative; min-height:240px; border-radius:16px; overflow:hidden;
  border:1px solid var(--bgv-line,#2b3544); background:var(--bgv-bg,#0d1117); color:var(--bgv-ink,#e6edf3);
  font:500 13px/1.4 system-ui,sans-serif; }
.bgv-fallback img,.bgv-fallback picture { display:block; width:100%; height:auto; }
.bgv-fallback-note { margin:0; padding:10px 14px; border-top:1px solid var(--bgv-line,#2b3544); }
`;

const statuses = {
  exact: "Exact", bounded: "Bounded", unresolved: "Unresolved", proven_absent: "ProvenAbsent",
};

function parseRgbColor(value) {
  const hex = /^#([\da-f]{3,4}|[\da-f]{6}|[\da-f]{8})$/i.exec(value.trim())?.[1];
  if (hex) {
    const bytes = hex.length < 5 ? [...hex].map(c => c + c) : hex.match(/../g);
    const rgba = bytes.map(c => parseInt(c, 16) / 255);
    if (rgba.length === 3) rgba.push(1);
    return rgba;
  }
  const rgb = /^rgba?\(([^()]+)\)$/i.exec(value.trim())?.[1];
  if (!rgb) return;
  const [channels, opacity, extra] = rgb.split("/");
  const legacy = channels.includes(",");
  const parts = channels.trim().split(legacy ? /\s*,\s*/ : /\s+/);
  const alpha = legacy ? parts.splice(3) : opacity === undefined ? [] : [opacity.trim()];
  if (parts.length !== 3 || alpha.length > 1 || extra !== undefined ||
      (legacy && (opacity !== undefined || parts.some(c => c.endsWith("%") !== parts[0].endsWith("%"))))) return;
  if (![...parts, ...alpha].every(c => /^[+-]?(?:\d+|\d*\.\d+)(?:e[+-]?\d+)?%?$/i.test(c))) return;
  const component = (c, max) => Math.min(1, Math.max(0, parseFloat(c) / (c.endsWith("%") ? 100 : max)));
  return [...parts.map(c => component(c, 255)), component(alpha[0] ?? "1", 1)];
}

function parseCssColor(value, context) {
  if (typeof value !== "string") return;
  if (context && typeof window.getComputedStyle === "function") {
    context.style.color = "";
    context.style.color = value;
    if (context.style.color) value = window.getComputedStyle(context).color || value;
  }
  const rgb = parseRgbColor(value);
  if (rgb || typeof document === "undefined") return rgb;
  const probe = document.createElement("canvas");
  probe.width = probe.height = 1;
  const ctx = probe.getContext?.("2d");
  if (!ctx) return;
  // Invalid assignments preserve fillStyle, even if one sentinel is the requested color.
  ctx.fillStyle = "#000";
  ctx.fillStyle = value;
  const color = ctx.fillStyle;
  ctx.fillStyle = "#fff";
  ctx.fillStyle = value;
  if (ctx.fillStyle !== color) return;
  ctx.fillRect(0, 0, 1, 1);
  return Array.from(ctx.getImageData(0, 0, 1, 1).data, byte => byte / 255);
}

function isContextLost() {
  return contextLost || rendererContext?.isContextLost?.();
}

function waitForRenderer(widget, signal) {
  return new Promise((resolve, reject) => {
    let frame;
    const finish = error => {
      cancelAnimationFrame(frame);
      clearTimeout(timer);
      signal?.removeEventListener("abort", abort);
      canvas.removeEventListener("webglcontextcreationerror", contextError);
      canvas.removeEventListener("webglcontextlost", lost);
      if (error) reject(error);
      else resolve();
    };
    const abort = () => finish(signal.reason || new Error("Aborted"));
    const contextError = () => finish(new Error("WebGL2 renderer context failed"));
    const lost = () => finish(new Error("WebGL2 context lost"));
    const timer = setTimeout(() => finish(new Error("WebGL2 renderer did not become ready in 10s")), 10_000);
    signal?.addEventListener("abort", abort, { once: true });
    canvas.addEventListener("webglcontextcreationerror", contextError);
    canvas.addEventListener("webglcontextlost", lost);
    const check = () => {
      try {
        if (signal?.aborted) return abort();
        if (isContextLost()) return lost();
        const error = widget.init_error?.();
        if (error) throw new Error(error);
        if (widget.is_ready?.() === false) {
          frame = requestAnimationFrame(check);
          return;
        }
        // Only ask the bound canvas for a context after Bevy has created it.
        if (!rendererContext && typeof canvas.getContext === "function") {
          rendererContext = canvas.getContext("webgl2");
        }
        if (isContextLost()) return lost();
        finish();
      } catch (error) {
        finish(error);
      }
    };
    check();
  });
}

export async function mount(container, ctx) {
  // ctx = { id, wasmUrl, assetBaseUrl, props, theme, reducedMotion, signal }
  const signal = ctx.signal;
  signal?.throwIfAborted();
  const prefersReducedMotion = Boolean(ctx.reducedMotion) || matchMedia("(prefers-reduced-motion: reduce)").matches;
  if (isContextLost()) throw new Error("WebGL2 context lost");
  const probe = document.createElement("canvas");
  if (typeof probe.getContext === "function") {
    const gl = probe.getContext("webgl2");
    if (!gl) throw new Error("WebGL2 is unavailable");
    gl.getExtension?.("WEBGL_lose_context")?.loseContext();
  }
  const wasmUrl = ctx.wasmUrl || new URL("./bevy_graph_view_bg.wasm", import.meta.url).href;
  const assetBase = ctx.assetBaseUrl ? ctx.assetBaseUrl.replace(/\/?$/, "/") : import.meta.url;
  const dataUrl = () => new URL(ctx.props?.dataUrl ?? "./story-control-atlas.json",
    new URL(assetBase, import.meta.url));
  wasm ||= init({ module_or_path: wasmUrl }).catch(error => { wasm = undefined; throw error; });
  const [graphData] = await Promise.all([
    ctx.props?.graphData ?? fetch(dataUrl(), { signal }).then(response => {
      if (!response.ok) throw new Error(`Graph data: HTTP ${response.status}`);
      return response.text();
    }),
    wasm,
  ]);
  signal?.throwIfAborted();
  if (owner) throw new Error("Only one graph widget can use this WASM instance at a time");
  if (isContextLost()) throw new Error("WebGL2 context lost");
  // Keep the raw JSON for WASM so large integer bounds never round-trip through JS numbers.
  const graphJson = typeof graphData === "string" ? graphData : JSON.stringify(graphData);
  const graph = typeof graphData === "string" ? JSON.parse(graphJson) : graphData;
  const controller = new AbortController();
  const on = (el, name, fn, options = {}) =>
    el.addEventListener(name, fn, { ...options, signal: controller.signal });
  const add = (parent, tag, text, cls) => {
    const el = parent.appendChild(document.createElement(tag));
    if (text != null) el.textContent = text;
    if (cls) el.className = cls;
    return el;
  };
  const button = (parent, text, fn) => {
    const el = add(parent, "button", text);
    el.type = "button";
    on(el, "click", fn);
    return el;
  };
  const pressed = (el, value) => el.setAttribute("aria-pressed", String(value));
  const focus = id => {
    widget.select_node(id);
    widget.focus_node(id);
  };
  const root = document.createElement("section");
  root.className = "bgv";
  root.setAttribute("aria-label", graph.metadata?.title || "Governance graph");
  add(root, "style", css);
  const colorContext = add(root, "span");
  colorContext.hidden = true;
  if (!canvas) {
    canvas = document.createElement("canvas");
    do { canvas.id = `bgv-canvas-${++nextCanvas}`; } while (document.getElementById(canvas.id));
    canvas.tabIndex = 0;
    canvas.setAttribute("aria-label", "3D graph. Drag to orbit; Shift-drag or right-drag to pan.");
    canvas.addEventListener("webglcontextlost", () => { contextLost = true; });
  }
  const hud = add(root, "div", null, "bgv-hud");
  const viewport = add(hud, "div", null, "bgv-viewport");
  viewport.append(canvas);
  const labels = add(viewport, "div", null, "bgv-labels");
  labels.setAttribute("aria-hidden", "true");
  const labelSlots = Array.from({ length: 24 }, () => {
    const el = add(labels, "span");
    el.hidden = true;
    return el;
  });
  const bar = add(hud, "div", null, "bgv-bar bgv-row");
  const orbital = button(bar, "Orbital 3D", () => setMode("orbital"));
  const timeline = button(bar, "Timeline 3D", () => setMode("timeline"));
  const driftButton = button(bar, "Disclosure Drift", () => {
    drift = !drift;
    pressed(driftButton, drift);
    widget.set_highlight_drift(drift);
    lastHud = null;
  });
  pressed(driftButton, false);
  button(bar, "Fit View", () => widget.fit_camera());
  button(bar, "+", () => widget.wheel_zoom(1));
  button(bar, "−", () => widget.wheel_zoom(-1));
  if (graph.provenance === "synthetic") add(bar, "span", "Synthetic Demo", "bgv-pill");
  const inspector = add(hud, "aside", null, "bgv-inspector");
  inspector.hidden = true;
  inspector.setAttribute("aria-label", "Control inspector");
  const bottom = add(hud, "div", null, "bgv-bottom");
  const scrub = add(bottom, "div", null, "bgv-row");
  const next = button(scrub, "", () => seek(slot + 1 < epochs.length ? slot + 1 : 0));
  next.className = "bgv-primary";
  next.hidden = true;
  const play = button(scrub, "Play", () => setPlaying(!playing));
  const slider = add(scrub, "input");
  slider.type = "range";
  slider.min = "0";
  slider.step = "1";
  slider.setAttribute("aria-label", "Graph epoch");
  const epochNote = add(bottom, "div", null, "bgv-epoch");
  const jumps = add(bottom, "div", null, "bgv-row");
  const chips = add(bottom, "div", null, "bgv-row");
  const hint = add(bottom, "p", "On the graph: Esc leave.", "bgv-hint");
  const hintId = `${canvas.id}-keys`;
  hint.setAttribute("id", hintId);
  canvas.setAttribute("aria-describedby", hintId);
  if (graph.metadata?.disclaimer) bottom.title = graph.metadata.disclaimer;

  let epochs, jumpButtons;
  let widget, observer, raf, lastHud, lastDetails, nextEpoch, pointer, dprQuery;
  let visible = true, playing = false, mounted = true, drift = false, slot = 0;
  const size = () => [
    Math.max(1, Math.round(viewport.clientWidth)),
    Math.max(1, Math.round(viewport.clientHeight)),
    window.devicePixelRatio || 1,
  ];
  const dark = theme => {
    if (theme?.scheme === "light" || theme?.scheme === "dark") return theme.scheme === "dark";
    return !(theme === "light" || theme?.mode === "light" || theme?.colorScheme === "light" || theme?.dark === false);
  };
  function onThemeChange(theme) {
    if (!mounted) return;
    const isDark = dark(theme);
    root.style.colorScheme = isDark ? "dark" : "light";
    const defaults = isDark
      ? ["#080a0d", "#151920ed", "#edf2f7", "#b0baca", "#394456", "#93e3c3", "#080a0d", "#c7a6fa"]
      : ["#e8eff7", "#f8fbffed", "#18263a", "#4d6078", "#a7b5c7", "#0d624e", "#e8eff7", "#6d438f"];
    const tokens = ["paper", "surface", "ink", "inkSoft", "line", "accent", "accentSoft", "secondary"];
    ["bg", "panel", "ink", "muted", "line", "accent", "accent-soft", "secondary"].forEach((key, i) => {
      const token = theme?.[tokens[i]];
      const valid = typeof token === "string" &&
        (globalThis.CSS?.supports?.("color", token) ?? Boolean(parseCssColor(token)));
      root.style.setProperty(`--bgv-${key}`, valid ? token : defaults[i]);
    });
    const bg = parseCssColor(theme?.paper, colorContext) ?? parseCssColor(theme?.surface, colorContext) ??
      (isDark ? [8 / 255, 10 / 255, 13 / 255, 1] : [0.91, 0.94, 0.97, 1]);
    const accent = parseCssColor(theme?.accent, colorContext);
    const cta = accent ?? parseRgbColor(defaults[5]);
    const mix = [0, 1, 2].map(i => cta[i] * cta[3] + bg[i] * (1 - cta[3]));
    const lum = mix.reduce((sum, c, i) => sum + [0.2126, 0.7152, 0.0722][i] *
      (c <= 0.03928 ? c / 12.92 : ((c + 0.055) / 1.055) ** 2.4), 0);
    const ctaHex = `rgb(${mix.map(c => Math.round(c * 255)).join(" ")})`;
    root.style.setProperty("--bgv-cta-bg", ctaHex);
    root.style.setProperty("--bgv-accent-text", (lum + 0.05) / 0.05 >= 1.05 / (lum + 0.05) ? "#000" : "#fff");
    root.style.setProperty("--warm", isDark ? "#ff9b83" : "#9e2c1f");
    root.style.setProperty("--gold", isDark ? "#ffd180" : "#78510b");
    widget?.set_theme_json(JSON.stringify({
      background: bg,
      ...(accent && { selected: accent, hovered: accent }),
    }));
  }
  function setMode(mode) {
    widget.set_layout_mode(mode);
    pressed(orbital, mode === "orbital");
    pressed(timeline, mode === "timeline");
  }
  function setPlaying(value) {
    playing = value && visible && epochs.length > 1;
    play.textContent = playing ? "Pause" : "Play";
    nextEpoch = performance.now() + 3200;
  }
  function jump(index, follow = false) {
    const epoch = epochs[index];
    if (!epoch) return;
    slot = index;
    slider.value = String(index);
    slider.setAttribute("aria-valuetext", epoch.label);
    jumpButtons.forEach((el, i) => pressed(el, i === index));
    widget.set_epoch(epoch.id);
    epochNote.textContent = epoch.summary ?? "";
    if (epochs.length > 1) {
      next.textContent = index + 1 < epochs.length
        ? `Next: ${epochs[index + 1].label} →`
        : `Restart at ${epochs[0].label}`;
    }
    if (follow && epoch.focus_node) focus(epoch.focus_node);
  }
  function seek(index) {
    setPlaying(false);
    if (index !== slot) jump(index, true);
  }
  function drawHud(state) {
    labelSlots.forEach((el, i) => {
      const label = state.labels?.[i];
      el.hidden = !label;
      if (!label) return;
      el.textContent = label.label;
      el.style.transform = `translate3d(${label.x + 8}px,${label.y - 10}px,0)`;
      el.style.opacity = label.opacity ?? 1;
      el.classList.toggle("selected", label.selected);
      el.dataset.drift = drift && label.drift;
    });
    const node = state.selected;
    const details = JSON.stringify(node ?? null);
    if (details === lastDetails) return;
    lastDetails = details;
    inspector.hidden = !node;
    inspector.replaceChildren();
    if (!node) return;
    add(inspector, "h3", node.label);
    const badges = add(inspector, "div", null, "bgv-row");
    if (statuses[node.completeness]) {
      add(badges, "span", statuses[node.completeness], "bgv-pill").dataset.status = node.completeness;
    }
    if (node.drift) add(badges, "span", "Drift", "bgv-pill").dataset.drift = "true";
    if (node.control_layer) add(badges, "span", node.control_layer, "bgv-pill");
    add(inspector, "h3", "Configured vs. Effective Control");
    for (const [label, summary] of [
      ["Configured", node.configured_summary], ["Effective", node.effective_summary],
    ]) {
      const p = add(inspector, "p");
      add(p, "strong", `${label}: `);
      p.append(summary || "Not provided");
    }
    if (node.witness_paths?.length) {
      add(inspector, "h3", "Resolver blast radius");
      const list = add(inspector, "ul");
      const seen = new Set();
      for (const path of node.witness_paths) {
        const text = path.summary || `${path.target_nodes.length} targets, ${path.edge_ids.length} edges`;
        const key = `${path.label}\0${text}`;
        if (seen.has(key)) continue;
        seen.add(key);
        const item = add(list, "li");
        add(item, "strong", path.label);
        item.append(` — ${text}`);
      }
    }
  }
  function frame(now) {
    if (!mounted || !visible) return;
    if (playing && now >= nextEpoch) {
      if (slot + 1 < epochs.length) jump(slot + 1);
      else setPlaying(false);
      nextEpoch = now + 3200;
    }
    const hud = widget.poll_hud_state();
    if (hud && hud !== lastHud) {
      lastHud = hud;
      drawHud(JSON.parse(hud));
    }
    raf = requestAnimationFrame(frame);
  }
  function onVisibilityChange(value) {
    if (!mounted || visible === Boolean(value)) return;
    visible = Boolean(value);
    widget.set_visible(visible);
    if (visible) raf = requestAnimationFrame(frame);
    else {
      if (pointer != null && canvas.hasPointerCapture(pointer)) canvas.releasePointerCapture(pointer);
      pointer = undefined;
      setPlaying(false);
      cancelAnimationFrame(raf);
    }
  }
  function unmount() {
    if (!mounted) return;
    mounted = false;
    playing = false;
    controller.abort();
    observer?.disconnect();
    cancelAnimationFrame(raf);
    if (pointer != null && canvas.hasPointerCapture(pointer)) canvas.releasePointerCapture(pointer);
    try {
      widget?.unmount();
    } finally {
      try {
        widget?.free();
      } finally {
        if (owner === root) owner = undefined;
        if (root.parentNode === container) root.remove();
      }
    }
  }
  const previous = Array.from(container.childNodes ?? []);
  function restoreFallback() {
    try {
      unmount();
    } finally {
      container.replaceChildren(...previous);
    }
  }
  function onContextLost() {
    try {
      unmount();
    } finally {
      if (previous.length) {
        container.replaceChildren(...previous);
      } else {
        const card = document.createElement("div");
        card.className = "bgv-fallback";
        for (const prop of ["--bgv-bg", "--bgv-ink", "--bgv-line"]) {
          const val = root.style.getPropertyValue?.(prop);
          if (val) card.style.setProperty(prop, val);
        }
        add(card, "style", fallbackCss);
        const siblingPoster = container
          .closest?.("[data-plinth-widget]")
          ?.querySelector?.(".pp-widget-fallback picture, .pp-widget-fallback img");
        if (siblingPoster && typeof siblingPoster.cloneNode === "function") {
          card.append(siblingPoster.cloneNode(true));
        }
        add(card, "p", "WebGL2 context lost — showing static preview. Reload to restore interactive 3D.", "bgv-fallback-note");
        container.replaceChildren(card);
      }
      if (typeof container.dispatchEvent === "function") {
        const event = typeof CustomEvent === "function"
          ? new CustomEvent("plinth:widget-error", {
            bubbles: true,
            detail: { id: ctx.id ?? "", reason: "webglcontextlost" },
          })
          : new Event("plinth:widget-error", { bubbles: true });
        container.dispatchEvent(event);
      }
    }
  }
  owner = root;
  try {
    container.replaceChildren(root);
    widget = start_widget(`#${CSS.escape(canvas.id)}`, graphJson, ...size(),
      dark(ctx.theme), prefersReducedMotion);
    onThemeChange(ctx.theme);
    epochs = JSON.parse(widget.epochs_json() ?? "[]");
    slider.max = String(Math.max(0, epochs.length - 1));
    slider.disabled = epochs.length < 2;
    play.disabled = slider.disabled;
    next.hidden = slider.disabled;
    hint.textContent = slider.disabled
      ? "On the graph: Esc leave."
      : "On the graph: ←/→ step · Home/End jump · Space play/pause · Esc leave.";
    jumpButtons = epochs.map((epoch, i) => button(jumps, epoch.label, () => {
      setPlaying(false);
      jump(i, true);
    }));
    const quickIds = [...new Set(epochs.map(epoch => epoch.focus_node).filter(Boolean))];
    for (const id of (quickIds.length ? quickIds : graph.nodes.slice(0, 5).map(node => node.id))) {
      const node = graph.nodes.find(node => node.id === id);
      if (!node) continue;
      const active = epoch => widget.node_active_at_epoch(id, epoch.id);
      const preferred = epochs.findIndex(epoch => epoch.focus_node === id && active(epoch));
      const target = preferred < 0 ? epochs.findIndex(active) : preferred;
      if (epochs.length && target < 0) continue;
      button(chips, node.label, () => {
        setPlaying(false);
        if (epochs.length && !active(epochs[slot])) jump(target);
        focus(id);
      });
    }
    setMode("orbital");
    const initialEpoch = ctx.props?.initialEpoch;
    jump(Number.isInteger(initialEpoch) ? Math.max(0, Math.min(initialEpoch, epochs.length - 1)) : 0, true);
    setPlaying(ctx.props?.autoplay === true && !prefersReducedMotion);
    const resize = () => { if (mounted) widget.resize(...size()); };
    observer = new ResizeObserver(resize);
    observer.observe(viewport);
    const watchDpr = () => {
      dprQuery = matchMedia(`(resolution: ${window.devicePixelRatio || 1}dppx)`);
      on(dprQuery, "change", () => { resize(); watchDpr(); }, { once: true });
    };
    watchDpr();
    const point = e => {
      const r = canvas.getBoundingClientRect();
      const [width, height] = size();
      return [(e.clientX - r.left) * width / (r.width || 1),
        (e.clientY - r.top) * height / (r.height || 1)];
    };
    on(slider, "input", () => { setPlaying(false); jump(Number(slider.value)); });
    on(canvas, "pointerdown", e => {
      if (pointer != null || (e.button !== 0 && e.button !== 2)) return;
      pointer = e.pointerId;
      canvas.focus({ preventScroll: true });
      canvas.setPointerCapture(pointer);
      widget.pointer_down(...point(e), e.shiftKey || e.button === 2);
    });
    on(canvas, "pointermove", e => {
      if (pointer == null || e.pointerId === pointer) widget.pointer_move(...point(e));
    });
    on(canvas, "pointerup", e => {
      if (e.pointerId !== pointer) return;
      widget.pointer_up(...point(e));
      pointer = undefined;
    });
    const leave = () => { pointer = undefined; widget.pointer_leave(); };
    on(canvas, "pointerleave", () => { if (pointer == null) leave(); });
    on(canvas, "pointercancel", leave);
    on(canvas, "lostpointercapture", () => { if (pointer != null) leave(); });
    on(canvas, "contextmenu", e => e.preventDefault());
    on(canvas, "wheel", e => {
      if (!(e.ctrlKey || e.metaKey || document.activeElement === canvas)) return;
      e.preventDefault();
      const factor = e.deltaMode === 1 ? 16 : e.deltaMode === 2 ? viewport.clientHeight : 1;
      widget.wheel_zoom(Math.max(-4, Math.min(4, -e.deltaY * factor * 0.012)));
    }, { passive: false });
    on(canvas, "keydown", e => {
      if (e.key === "Escape") { canvas.blur(); return; }
      if (epochs.length < 2 || e.altKey || e.ctrlKey || e.metaKey) return;
      let index;
      switch (e.key) {
        case "ArrowLeft": index = Math.max(0, slot - 1); break;
        case "ArrowRight": index = Math.min(epochs.length - 1, slot + 1); break;
        case "Home": index = 0; break;
        case "End": index = epochs.length - 1; break;
        case " ":
          e.preventDefault();
          if (!e.repeat) setPlaying(!playing);
          return;
        default: return;
      }
      e.preventDefault();
      seek(index);
    });
    await waitForRenderer(widget, signal);
    signal?.throwIfAborted();
    on(canvas, "webglcontextlost", onContextLost);
    if (signal) on(signal, "abort", unmount, { once: true });
    raf = requestAnimationFrame(frame);
  } catch (error) {
    restoreFallback();
    throw error;
  }
  return { unmount, onThemeChange, onVisibilityChange };
}
