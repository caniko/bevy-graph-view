// Run with node --test tests/web_widget.mjs (Node 22.15+).
import assert from "node:assert/strict";
import { registerHooks } from "node:module";
import { test } from "node:test";
import { setImmediate as tick } from "node:timers/promises";

const epochs = [
  { id: "E1", label: "Early", focus_node: "oracle" },
  { id: "E5", label: "Late", focus_node: "guardian" },
  { id: "E6", label: "Later" },
];
const calls = [];
let ready = true, starts = 0, theme, canvas, lost = false, disconnects = 0;
const gl = { isContextLost: () => lost };
globalThis.startMock = () => {
  starts++;
  return new Proxy({
    init_error: () => undefined,
    is_ready: () => ready,
    epochs_json: () => JSON.stringify(epochs),
    node_active_at_epoch: (node, epoch) => node === "oracle" || epoch !== "E1",
    set_theme_json: json => { theme = JSON.parse(json); },
  }, { get: (obj, key) => obj[key] ?? ((...args) => calls.push([key, ...args])) });
};
registerHooks({ resolve(specifier, context, next) {
  if (specifier === "./bevy_graph_view.js") return {
    shortCircuit: true,
    url: "data:text/javascript,export default async () => {}; export const start_widget = globalThis.startMock;",
  };
  return next(specifier, context);
} });
const { mount } = await import("../web/index.js");

class Element extends EventTarget {
  childNodes = [];
  style = {
    setProperty(key, value) { this[key] = value; },
    getPropertyValue(key) { return this[key] ?? ""; },
  };
  appendChild(el) { el.remove(); this.childNodes.push(el); el.parentNode = this; return el; }
  append(...els) { els.forEach(el => this.appendChild(el)); }
  replaceChildren(...els) { for (const el of [...this.childNodes]) el.remove(); this.append(...els); }
  setAttribute() {}
  remove() {
    if (this.parentNode) this.parentNode.childNodes = this.parentNode.childNodes.filter(el => el !== this);
    this.parentNode = null;
  }
  get clientWidth() { return 800; }
  get clientHeight() { return 500; }
  set id(id) { this.canvasId = id; canvas = this; }
  get id() { return this.canvasId; }
  getContext(kind) {
    if (kind === "webgl2") return gl;
    const colors = new Map([
      ["#000", [0, 0, 0, 255]], ["#fff", [255, 255, 255, 255]],
      ["rebeccapurple", [102, 51, 153, 255]], ["hsl(120 100% 25%)", [0, 128, 0, 255]],
    ]);
    let color = "#000";
    return {
      set fillStyle(value) { if (colors.has(value)) color = value; },
      get fillStyle() { return color; },
      fillRect() {},
      getImageData: () => ({ data: colors.get(color) }),
    };
  }
}
Object.assign(globalThis, {
  document: { createElement: () => new Element(), getElementById: () => null },
  window: { devicePixelRatio: 1 }, CSS: { escape: s => s, supports: () => true },
  ResizeObserver: class { observe() {} disconnect() { disconnects++; } }, matchMedia: () => new EventTarget(),
  requestAnimationFrame: callback => setImmediate(() => callback(performance.now())),
  cancelAnimationFrame: clearImmediate,
});
const graphData = { nodes: [{ id: "oracle", label: "Oracle" }, { id: "guardian", label: "Guardian Multisig" }] };
const ctx = { props: { graphData }, reducedMotion: true, theme: { paper: "hsl(120 100% 25%)", accent: "rebeccapurple" } };
const container = new Element(), poster = new Element();
const walk = el => [el, ...el.childNodes.flatMap(walk)];
const click = text => walk(container).find(el => el.textContent === text).dispatchEvent(new Event("click"));

await test("CSS colors and quick focus", async () => {
  const widget = await mount(container, ctx);
  try {
    assert.deepEqual(theme, { background: [0, 128 / 255, 0, 1], selected: [0.4, 0.2, 0.6, 1], hovered: [0.4, 0.2, 0.6, 1] });
    widget.onThemeChange({ paper: "invalid", surface: "rgba(255, 0, 0, .5)", accent: "#0f0" });
    assert.deepEqual(theme.background, [1, 0, 0, 0.5]);
    assert.deepEqual(theme.selected, [0, 1, 0, 1]);
    window.getComputedStyle = el => {
      const root = container.childNodes[0];
      assert.equal(el.parentNode, root);
      assert.equal(el.hidden, true);
      if (el.style.color === "currentColor") return { color: root.style["--bgv-ink"] };
      assert.equal(el.style.color, "light-dark(white, black)");
      return { color: root.style.colorScheme === "dark" ? "rgb(0, 0, 0)" : "rgb(255, 255, 255)" };
    };
    const ink = "rgb(51, 102, 153)";
    widget.onThemeChange({ scheme: "light", ink, paper: "currentColor", accent: "light-dark(white, black)" });
    assert.deepEqual(theme, { background: [0.2, 0.4, 0.6, 1], selected: [1, 1, 1, 1], hovered: [1, 1, 1, 1] });
    widget.onThemeChange({ scheme: "dark", ink, paper: "light-dark(white, black)", accent: "currentColor" });
    assert.deepEqual(theme, { background: [0, 0, 0, 1], selected: [0.2, 0.4, 0.6, 1], hovered: [0.2, 0.4, 0.6, 1] });
    calls.length = 0;
    click("Guardian Multisig");
    assert.deepEqual(calls, [["set_epoch", "E5"], ["select_node", "guardian"], ["focus_node", "guardian"]]);
    click("Later");
    calls.length = 0;
    click("Guardian Multisig");
    assert.deepEqual(calls, [["select_node", "guardian"], ["focus_node", "guardian"]]);
  } finally {
    delete window.getComputedStyle;
    widget.unmount();
  }
});

await test("falsy abort rejects and restores poster", async () => {
  container.append(poster);
  ready = false;
  const controller = new AbortController();
  const aborted = mount(container, { ...ctx, signal: controller.signal });
  await tick();
  assert.equal(starts, 2);
  controller.abort("");
  await assert.rejects(aborted, /Aborted/);
  assert.deepEqual(container.childNodes, [poster]);
});

await test("remount waits for readiness and rejects a lost context", async () => {
  let resolved = false;
  const remount = mount(container, ctx).then(handle => { resolved = true; return handle; });
  await tick();
  assert.equal(resolved, false);
  assert.equal(starts, 3);
  ready = true;
  (await remount).unmount();
  container.append(poster);
  lost = true;
  await assert.rejects(mount(container, ctx), /WebGL2 context lost/);
  assert.deepEqual(container.childNodes, [poster]);
  lost = false;
});

await test("post-mount context loss restores the poster and stops HUD polling", async () => {
  const widget = await mount(container, { ...ctx, reducedMotion: false });
  const initialDisconnects = disconnects;
  calls.length = 0;
  await tick();
  assert.ok(calls.some(([name]) => name === "poll_hud_state"));
  calls.length = 0;
  canvas.dispatchEvent(new Event("webglcontextlost"));
  assert.deepEqual(container.childNodes, [poster]);
  assert.equal(disconnects, initialDisconnects + 1);
  assert.deepEqual(calls, [["unmount"], ["free"]]);
  widget.unmount();
  await tick();
  assert.deepEqual(calls, [["unmount"], ["free"]]);
  await assert.rejects(mount(container, ctx), /WebGL2 context lost/);
  assert.equal(starts, 4);
  assert.deepEqual(container.childNodes, [poster]);
});

await test("post-mount context loss in an empty Plinth stage clones sibling poster and dispatches plinth:widget-error", async () => {
  const { mount: mountFresh } = await import("../web/index.js?plinth-sibling");
  const siblingImg = new Element();
  siblingImg.src = "phemus-atlas-poster.png";
  siblingImg.cloneNode = () => {
    const copy = new Element();
    copy.src = siblingImg.src;
    copy.cloned = true;
    return copy;
  };
  const host = new Element();
  host.querySelector = sel => (sel.includes(".pp-widget-fallback") ? siblingImg : null);
  const stage = new Element();
  stage.closest = sel => (sel === "[data-plinth-widget]" ? host : null);
  let widgetError;
  stage.addEventListener("plinth:widget-error", event => { widgetError = event; });
  await mountFresh(stage, { ...ctx, id: "phemus-atlas", reducedMotion: false });
  calls.length = 0;
  await tick();
  assert.ok(calls.some(([name]) => name === "poll_hud_state"));
  calls.length = 0;
  canvas.dispatchEvent(new Event("webglcontextlost"));
  assert.equal(stage.childNodes.length, 1);
  const [card] = stage.childNodes;
  assert.equal(card.className, "bgv-fallback");
  assert.ok(card.style.getPropertyValue("--bgv-bg"));
  assert.ok(card.style.getPropertyValue("--bgv-ink"));
  assert.ok(card.style.getPropertyValue("--bgv-line"));
  assert.match(card.childNodes[0].textContent, /\.bgv-fallback/);
  assert.equal(card.childNodes[1].cloned, true);
  assert.equal(card.childNodes[1].src, "phemus-atlas-poster.png");
  assert.ok(widgetError);
  assert.equal(widgetError.detail.id, "phemus-atlas");
  assert.equal(widgetError.detail.reason, "webglcontextlost");
  assert.deepEqual(calls, [["unmount"], ["free"]]);
  await tick();
  assert.deepEqual(calls, [["unmount"], ["free"]]);
});
