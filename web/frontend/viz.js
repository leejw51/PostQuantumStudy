// Visual layer of the pq-mcp test console: a three.js scene of the channel
// and Motion-driven transitions. The application logic is in Rust (WASM);
// this file only draws what the Rust side hands it through `window.pqViz`.
//
// Everything here is an enhancement: if WebGL or Motion is missing, or the
// user prefers reduced motion, the console works the same without it.

import * as THREE from "./vendor/three.module.js";

/** Exponential in/out easing: entrances and the tweens of the 3D scenes.
 *  (Hover and colour feedback is quick ease-out, in the stylesheet.) */
export function expoInOut(t) {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  return t < 0.5 ? Math.pow(2, 20 * t - 10) / 2 : (2 - Math.pow(2, -20 * t + 10)) / 2;
}

// `?still=1` (class on <html>) turns motion off the same way the system
// setting does; used for screenshots.
const reduced = () =>
  document.documentElement.classList.contains("still") ||
  window.matchMedia("(prefers-reduced-motion: reduce)").matches;
const motion = () => window.Motion;

/** Tween 0 → 1 over `seconds` with expo in/out; resolves when done. */
function tween(seconds, onUpdate) {
  if (reduced() || seconds <= 0) {
    onUpdate(1);
    return Promise.resolve();
  }
  const m = motion();
  if (m && m.animate) {
    // Motion drives the clock; the easing is ours.
    return new Promise((resolve) => {
      m.animate(0, 1, { duration: seconds, ease: expoInOut, onUpdate, onComplete: resolve });
    });
  }
  return new Promise((resolve) => {
    const start = performance.now();
    const frame = (now) => {
      const t = Math.min(1, (now - start) / (seconds * 1000));
      onUpdate(expoInOut(t));
      if (t < 1) requestAnimationFrame(frame);
      else resolve();
    };
    requestAnimationFrame(frame);
  });
}

/** Animate DOM elements in (page changes, new report cards). */
/** Damped springs, the way a phone's interface moves. */
const SPRING = {
  // settles without overshoot: pages, panels
  smooth: { type: "spring", stiffness: 260, damping: 28, mass: 1 },
  // a small overshoot: the menu highlight, things that travel
  snappy: { type: "spring", stiffness: 420, damping: 30, mass: 1 },
  // a visible bounce: letting go of a button
  bouncy: { type: "spring", stiffness: 520, damping: 16, mass: 1 },
};

/** End an element's entrance now and leave it fully visible. */
function settle(el) {
  const entry = el._entry;
  if (!entry) return;
  el._entry = null;
  clearTimeout(entry.timer);
  for (const animation of entry.animations) {
    try { animation.stop(); } catch (_) { /* already over */ }
  }
  el.style.opacity = "";
  el.style.transform = "";
}

/** Animate DOM elements in: a short rise and fade, so content is readable
 *  almost at once. An entrance still running on an element is replaced. */
function enter(elements, { y = 9, stagger = 0.025, duration = 0.3 } = {}) {
  const list = Array.from(elements || []);
  const m = motion();
  if (!list.length || reduced() || !m || !m.animate) return;
  list.forEach((el, i) => {
    settle(el);
    const delay = Math.min(i, 5) * stagger;
    // Fade on the exponential curve; rise on a spring.
    const animations = [
      m.animate(el, { opacity: [0, 1] }, { duration, delay, ease: expoInOut }),
      m.animate(el, { y: [y, 0] }, { ...SPRING.smooth, delay }),
    ];
    // Whatever happens to the animation, the content must end up visible.
    const timer = setTimeout(() => settle(el), (duration + delay) * 1000 + 500);
    el._entry = { animations, timer };
  });
}

const COLORS = {
  mint: 0x5eead4,
  blue: 0x7aa2ff,
  amber: 0xfbbf24,
  red: 0xf87171,
  line: 0x2b3b4e,
};

const state = {
  mode: "none", // "webgl" | "static" | "none"
  played: 0, // steps really drawn in the 3D scene (read by the page's self-check)
  run: 0, // increments on every play(), so an older run stops
};

let three = null;

function wireNode(geometry, color) {
  const group = new THREE.Group();
  const solid = new THREE.Mesh(
    geometry,
    new THREE.MeshBasicMaterial({ color: 0x0e141b, transparent: true, opacity: 0.9 }),
  );
  const wire = new THREE.LineSegments(
    new THREE.EdgesGeometry(geometry),
    new THREE.LineBasicMaterial({ color }),
  );
  group.add(solid, wire);
  return group;
}

function lattice() {
  // A cubic lattice of points with nearest-neighbour edges: the "L" in MLWE.
  const n = 5;
  const gap = 1.25;
  const points = [];
  const edges = [];
  const at = (i) => (i - (n - 1) / 2) * gap;
  for (let x = 0; x < n; x++)
    for (let y = 0; y < n; y++)
      for (let z = 0; z < n; z++) {
        points.push(at(x), at(y), at(z));
        if (x + 1 < n) edges.push(at(x), at(y), at(z), at(x + 1), at(y), at(z));
        if (y + 1 < n) edges.push(at(x), at(y), at(z), at(x), at(y + 1), at(z));
        if (z + 1 < n) edges.push(at(x), at(y), at(z), at(x), at(y), at(z + 1));
      }
  const group = new THREE.Group();
  const pg = new THREE.BufferGeometry();
  pg.setAttribute("position", new THREE.Float32BufferAttribute(points, 3));
  group.add(new THREE.Points(pg, new THREE.PointsMaterial({ color: COLORS.mint, size: 0.045, transparent: true, opacity: 0.55 })));
  const eg = new THREE.BufferGeometry();
  eg.setAttribute("position", new THREE.Float32BufferAttribute(edges, 3));
  group.add(new THREE.LineSegments(eg, new THREE.LineBasicMaterial({ color: COLORS.line, transparent: true, opacity: 0.5 })));
  return group;
}

/** WebGL is gone (never started, or the context was lost): show the still
 *  picture instead. Tweens that are under way find `three` empty and stop. */
function toStatic(canvas) {
  if (three && three.raf) cancelAnimationFrame(three.raf);
  three = null;
  state.mode = "static";
  const stage = canvas && canvas.closest(".stage");
  if (stage) stage.classList.add("static");
}

function init(canvas) {
  // Once the still picture has taken over (no WebGL, or the context was
  // lost) it stays: the stage is already marked static.
  if (three || !canvas || state.mode === "static") return state.mode;
  try {
    const renderer = new THREE.WebGLRenderer({ canvas, antialias: true, alpha: true });
    renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 2));
    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(38, 2, 0.1, 100);
    camera.position.set(0, 0.35, 7.4);

    const grid = lattice();
    grid.position.set(0, 0.6, -4);
    scene.add(grid);

    const client = wireNode(new THREE.IcosahedronGeometry(0.62, 0), COLORS.mint);
    client.position.set(-3.6, 0.9, 0);
    const server = wireNode(new THREE.IcosahedronGeometry(0.62, 0), COLORS.blue);
    server.position.set(3.6, 0.9, 0);
    const attacker = wireNode(new THREE.OctahedronGeometry(0.5, 0), COLORS.amber);
    attacker.position.set(0, -0.75, 0.8);
    attacker.scale.setScalar(0.001);
    scene.add(client, server, attacker);

    // The channel: two strands (classical and post-quantum) twisted together.
    const strands = [COLORS.mint, COLORS.blue].map((color, k) => {
      const pts = [];
      for (let i = 0; i <= 80; i++) {
        const t = i / 80;
        const a = t * Math.PI * 6 + k * Math.PI;
        pts.push(new THREE.Vector3(-3 + 6 * t, 0.9 + Math.sin(a) * 0.13, Math.cos(a) * 0.13));
      }
      const line = new THREE.Line(
        new THREE.BufferGeometry().setFromPoints(pts),
        new THREE.LineBasicMaterial({ color, transparent: true, opacity: 0.85 }),
      );
      scene.add(line);
      return line;
    });

    const packet = new THREE.Mesh(
      new THREE.SphereGeometry(0.13, 16, 16),
      new THREE.MeshBasicMaterial({ color: COLORS.amber, transparent: true, opacity: 0 }),
    );
    scene.add(packet);

    const ringGeometry = new THREE.RingGeometry(0.8, 0.86, 48);
    const ring = new THREE.Mesh(
      ringGeometry,
      new THREE.MeshBasicMaterial({ color: COLORS.mint, transparent: true, opacity: 0, side: THREE.DoubleSide }),
    );
    scene.add(ring);

    const scene3d = { renderer, scene, camera, grid, client, server, attacker, strands, packet, ring, pointer: { x: 0, y: 0 }, raf: 0, onScreen: true };
    three = scene3d;

    const resize = () => {
      const w = canvas.clientWidth || 600;
      const h = canvas.clientHeight || 300;
      renderer.setSize(w, h, false);
      camera.aspect = w / h;
      // Keep both end nodes in view on narrow screens.
      camera.position.z = w / h < 2.4 ? 7.4 * (2.4 / (w / h)) : 7.4;
      camera.updateProjectionMatrix();
      // setSize clears the canvas. With motion off nothing else would draw
      // it again, so draw once here.
      renderer.render(scene, camera);
    };
    resize();
    new ResizeObserver(resize).observe(canvas);
    canvas.addEventListener("webglcontextlost", (event) => {
      event.preventDefault();
      toStatic(canvas);
    });

    // Interactive: the scene leans toward the pointer.
    canvas.addEventListener("pointermove", (e) => {
      const r = canvas.getBoundingClientRect();
      three.pointer.x = ((e.clientX - r.left) / r.width) * 2 - 1;
      three.pointer.y = ((e.clientY - r.top) / r.height) * 2 - 1;
    });
    canvas.addEventListener("pointerleave", () => {
      three.pointer.x = 0;
      three.pointer.y = 0;
    });

    const still = reduced();
    let last = performance.now();
    // The loop runs only while the stage can be seen: not on another page of
    // the console, not scrolled away, not in a hidden tab.
    const canRun = () => three === scene3d && scene3d.onScreen && !document.hidden;
    const frame = (now) => {
      scene3d.raf = 0;
      if (three !== scene3d) return;
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      if (!still) {
        grid.rotation.y += dt * 0.06;
        grid.rotation.x += dt * 0.02;
        client.rotation.y += dt * 0.35;
        server.rotation.y -= dt * 0.35;
        attacker.rotation.y += dt * 0.9;
      }
      scene.rotation.y += (scene3d.pointer.x * 0.22 - scene.rotation.y) * 0.06;
      scene.rotation.x += (scene3d.pointer.y * 0.1 - scene.rotation.x) * 0.06;
      renderer.render(scene, camera);
      if (!still && canRun()) scene3d.raf = requestAnimationFrame(frame);
    };
    // Start the loop again (a tween moved something, or the stage came back).
    scene3d.wake = () => {
      if (scene3d.raf || !canRun()) return;
      last = performance.now();
      scene3d.raf = requestAnimationFrame(frame);
    };
    if ("IntersectionObserver" in window) {
      new IntersectionObserver((entries) => {
        scene3d.onScreen = entries[entries.length - 1].isIntersecting;
        scene3d.wake();
      }).observe(canvas);
    }
    document.addEventListener("visibilitychange", () => scene3d.wake());
    scene3d.wake();
    if (still) scene3d.redraw = () => renderer.render(scene, camera);
    state.mode = "webgl";
  } catch (error) {
    // No WebGL (or it failed to start): the page shows a still image instead.
    console.warn("3D view unavailable:", error);
    toStatic(canvas);
  }
  return state.mode;
}

const lerp = (a, b, t) => a + (b - a) * t;

/** Animate one step of a demo: `{ ok, executed, toClient }`. */
async function playStep(step, run) {
  if (!three) return;
  // Counted only when there is a scene to draw it in.
  state.played += 1;
  const { packet, ring, attacker, server, client, camera } = three;
  const target = step.toClient ? client : server;
  const from = attacker.position.clone();
  const to = target.position.clone();
  // The channel stops the packet just short of the node when it is refused.
  const stop = step.ok ? from.clone().lerp(to, 0.78) : to;
  const color = !step.executed ? COLORS.amber : step.ok ? COLORS.amber : COLORS.red;
  packet.material.color.setHex(color);
  packet.position.copy(from);
  packet.material.opacity = 1;
  packet.scale.setScalar(1);

  await tween(0.75, (t) => {
    packet.position.set(lerp(from.x, stop.x, t), lerp(from.y, stop.y, t) + Math.sin(t * Math.PI) * 0.7, lerp(from.z, stop.z, t));
  });
  if (run !== state.run) return;

  if (!step.executed) {
    // Explained only: the packet fades without touching anything.
    await tween(0.5, (t) => (packet.material.opacity = 1 - t));
    return;
  }
  ring.position.copy(to);
  ring.lookAt(camera.position);
  ring.material.color.setHex(step.ok ? COLORS.mint : COLORS.red);
  await tween(0.6, (t) => {
    ring.material.opacity = Math.sin(t * Math.PI) * 0.95;
    ring.scale.setScalar(lerp(0.7, 1.5, t));
    if (step.ok) {
      // Refused: the packet falls back and breaks up.
      packet.position.y = stop.y - t * 0.7;
      packet.scale.setScalar(1 - t * 0.7);
      packet.material.opacity = 1 - t;
    } else {
      packet.material.opacity = 1 - t * 0.3;
    }
  });
  packet.material.opacity = 0;
  ring.material.opacity = 0;
  if (three && three.redraw) three.redraw();
}

/**
 * Play a report: `{ executed, steps: [{ ok, toClient }] }`. `onStep(i)` is
 * called as each step starts so the page can highlight its row.
 *
 * Resolves to whether this run was still the current one when it ended:
 * `false` means a newer `play()` took over, and the caller must not go on
 * to its next report.
 */
async function play(report, onStep) {
  const run = ++state.run;
  const current = () => run === state.run;
  const steps = (report && report.steps) || [];
  if (three) {
    const attacker = three.attacker;
    const from = attacker.scale.x;
    if (three.wake) three.wake();
    await tween(0.6, (t) => attacker.scale.setScalar(lerp(from, 1, t)));
  }
  for (let i = 0; i < steps.length; i++) {
    if (!current()) return false;
    if (onStep) onStep(i);
    await playStep({ ...steps[i], executed: !!report.executed }, run);
  }
  if (!current()) return false;
  if (onStep) onStep(-1);
  if (three) {
    const attacker = three.attacker;
    await tween(0.6, (t) => attacker.scale.setScalar(lerp(1, 0.001, t)));
    if (three && three.redraw) three.redraw();
  }
  return current();
}

// ---------------------------------------------------------------- chrome --
// Motion for the page itself: springs for things that travel, expo in/out
// for entrances.

/** Copy text; works on plain-HTTP pages too, where navigator.clipboard is absent. */
async function copy(text) {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch (_) { /* fall through to the older way */ }
  // The text may be an exported mnemonic: the helper element goes away
  // whatever happens, so the secret is never left in the page.
  const area = document.createElement("textarea");
  try {
    area.value = text;
    area.setAttribute("readonly", "");
    area.style.cssText = "position:fixed;left:-9999px;top:0;opacity:0";
    document.body.append(area);
    area.select();
    return document.execCommand("copy");
  } catch (_) {
    return false;
  } finally {
    area.value = "";
    area.remove();
  }
}

/** Slide the highlight pill to the active menu item, on a spring. Works for
 *  the menu at the side (moves down) and along the top (moves across). */
function moveIndicator(animate = true) {
  const pill = document.querySelector(".navs .ind");
  const active = document.querySelector(".navs button.active");
  if (!pill || !active || getComputedStyle(pill).display === "none") return;
  const to = { x: active.offsetLeft, y: active.offsetTop, width: active.offsetWidth, height: active.offsetHeight };
  pill.style.opacity = "1";
  const m = motion();
  if (pill._anim) pill._anim.stop();
  if (!animate || reduced() || !m || !m.animate || !pill._placed) {
    pill.style.transform = `translateX(${to.x}px) translateY(${to.y}px)`;
    pill.style.width = `${to.width}px`;
    pill.style.height = `${to.height}px`;
    if (m && m.animate) m.animate(pill, to, { duration: 0 });
    pill._placed = true;
    return;
  }
  pill._anim = m.animate(pill, to, SPRING.snappy);
}

/** The menu when it scrolls sideways (on a phone, or along the top): which
 *  edges have more to show. The stylesheet fades those edges. */
function navFade() {
  edgeFade(document.querySelector(".navs"));
}

/** Mark the edges of a sideways scroller that have more to show. */
function edgeFade(box) {
  if (!box) return;
  const max = box.scrollWidth - box.clientWidth;
  const edges = [];
  if (max > 1 && box.scrollLeft > 2) edges.push("l");
  if (max > 1 && box.scrollLeft < max - 2) edges.push("r");
  const fade = edges.join(" ");
  if (fade) { if (box.dataset.fade !== fade) box.dataset.fade = fade; }
  else if ("fade" in box.dataset) delete box.dataset.fade;
}

/** The same cue for every table that scrolls sideways. The Rust side writes
 *  tables in at any time, so they are looked up again on each change. */
function tableFades() {
  document.querySelectorAll(".table-scroll").forEach(edgeFade);
}

/** Bring the active menu item into view. Only the menu itself is scrolled,
 *  never the page. */
function revealActive(smooth = true) {
  const navs = document.querySelector(".navs");
  const active = navs && navs.querySelector("button.active");
  if (!active || navs.scrollWidth <= navs.clientWidth + 1) return navFade();
  const left = Math.max(0, active.offsetLeft - (navs.clientWidth - active.offsetWidth) / 2);
  if (navs.scrollTo) navs.scrollTo({ left, behavior: smooth && !reduced() ? "smooth" : "auto" });
  else navs.scrollLeft = left;
  navFade();
}

/** Embedded documents (same origin) are as tall as their content, so the
 *  frame never scrolls inside the page. Until a height has been measured,
 *  and if it never can be, the frame keeps the height the stylesheet gives it
 *  and scrolls on its own. */
function fitFrame(frame) {
  if (frame._fit) { frame._fit.disconnect(); frame._fit = null; }
  let doc = null;
  try { doc = frame.contentDocument; } catch (_) { return; }
  const main = doc && doc.querySelector("main");
  // Not one of our documents in embedded form (or still about:blank).
  if (!main || !doc.documentElement.hasAttribute("data-embed")) return;
  const fit = () => {
    const height = Math.ceil(main.getBoundingClientRect().height);
    if (height < 80) return; // its page is not shown now: keep the last size
    const border = frame.offsetHeight - frame.clientHeight;
    frame.style.height = `${height + border}px`;
    frame.style.minHeight = "0";
    doc.documentElement.style.overflowY = "hidden";
  };
  fit();
  if ("ResizeObserver" in window) {
    frame._fit = new ResizeObserver(fit);
    frame._fit.observe(main);
  }
}
function fitFrames() {
  for (const frame of document.querySelectorAll("iframe.doc-frame")) {
    frame.addEventListener("load", () => fitFrame(frame));
    fitFrame(frame);
  }
}

/** Buttons give under the finger and spring back. */
function pressFeedback() {
  const m = motion();
  if (!m || !m.animate) return;
  const target = (event) => event.target.closest && event.target.closest(".btn, .demo, .icon-btn, .rail button");
  document.addEventListener("pointerdown", (event) => {
    const el = target(event);
    if (!el || reduced()) return;
    el._pressed = true;
    m.animate(el, { scale: 0.95 }, { type: "spring", stiffness: 600, damping: 32 });
  });
  const release = (event) => {
    const el = target(event);
    if (!el || !el._pressed) return;
    el._pressed = false;
    m.animate(el, { scale: 1 }, SPRING.bouncy);
  };
  document.addEventListener("pointerup", release);
  document.addEventListener("pointerout", release);
  document.addEventListener("pointercancel", release);
}

/** The theme and layout switches turn their icon over as they change. */
function flipIcon(button) {
  const m = motion();
  if (!m || !m.animate || reduced() || !button) return;
  m.animate(button, { rotate: [-90, 0], scale: [0.7, 1] }, SPRING.bouncy);
}

/** Count numbers up from zero when they come into view. */
function countUp(root = document) {
  for (const el of root.querySelectorAll("[data-count]")) {
    const target = Number(el.dataset.count);
    if (!Number.isFinite(target)) continue;
    tween(1.1, (t) => { el.textContent = String(Math.round(target * t)); });
  }
}

/** A slow field of lattice points behind the page. */
function ambient(canvas) {
  if (!canvas || reduced()) return "none";
  let renderer;
  try {
    renderer = new THREE.WebGLRenderer({ canvas, antialias: false, alpha: true, powerPreference: "low-power" });
  } catch (_) {
    return "none";
  }
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, 1.5));
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(50, 1, 0.1, 100);
  camera.position.set(0, 0, 16);
  // A cubic lattice of points: the picture of the hard problem underneath.
  const n = 9, gap = 2.2, positions = [];
  for (let x = 0; x < n; x++) for (let y = 0; y < n; y++) for (let z = 0; z < n; z++) {
    positions.push((x - (n - 1) / 2) * gap, (y - (n - 1) / 2) * gap, (z - (n - 1) / 2) * gap);
  }
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.Float32BufferAttribute(positions, 3));
  const points = new THREE.Points(geometry, new THREE.PointsMaterial({ color: 0x5eead4, size: 0.055, transparent: true, opacity: 0.55 }));
  const group = new THREE.Group();
  group.add(points);
  scene.add(group);
  const size = () => {
    const w = window.innerWidth, h = window.innerHeight;
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    camera.updateProjectionMatrix();
  };
  size();
  window.addEventListener("resize", size);
  // Each page change eases the lattice to a new attitude.
  let from = { x: 0.3, y: 0.4, z: 16 }, to = { ...from }, at = 1;
  const turn = () => {
    from = { x: group.rotation.x, y: group.rotation.y, z: camera.position.z };
    to = { x: from.x + (Math.random() - 0.5) * 1.2, y: from.y + 0.9 + Math.random() * 0.6, z: 13 + Math.random() * 5 };
    at = 0;
    tween(1.6, (t) => { at = t; });
  };
  // This canvas covers the whole window, so it is drawn sparingly: every
  // frame only while it turns to a new attitude (1.6 s after a page change),
  // about 20 times a second while it drifts, and not at all in a hidden tab.
  const IDLE_MS = 50;
  let last = performance.now(), queued = false, lost = false;
  const frame = (now) => {
    queued = false;
    if (lost || document.hidden) return;
    const dt = Math.min(0.1, (now - last) / 1000);
    last = now;
    if (at < 1) {
      group.rotation.x = lerp(from.x, to.x, at);
      group.rotation.y = lerp(from.y, to.y, at);
      camera.position.z = lerp(from.z, to.z, at);
    } else {
      group.rotation.y += dt * 0.03;
      group.rotation.x += dt * 0.012;
    }
    renderer.render(scene, camera);
    schedule();
  };
  const schedule = () => {
    if (queued || lost || document.hidden) return;
    queued = true;
    if (at < 1) requestAnimationFrame(frame);
    else setTimeout(() => requestAnimationFrame(frame), IDLE_MS);
  };
  document.addEventListener("visibilitychange", () => {
    last = performance.now();
    schedule();
  });
  canvas.addEventListener("webglcontextlost", (event) => {
    event.preventDefault();
    lost = true;
    canvas.style.display = "none";
    state.ambient = "none";
  });
  schedule();
  state.ambientTurn = () => {
    turn();
    // The idle wait may be pending: the turn itself runs at full rate.
    if (!queued && !lost && !document.hidden) { queued = true; requestAnimationFrame(frame); }
  };
  return "webgl";
}

function chrome() {
  state.ambient = ambient(document.getElementById("ambient"));
  moveIndicator(false);
  revealActive(false);
  fitFrames();
  countUp();
  // Follow page changes made by the Rust side (it toggles `active`).
  const navs = document.querySelector(".navs");
  if (navs) {
    let shown = document.querySelector(".page.active");
    new MutationObserver(() => {
      moveIndicator(true);
      revealActive(true);
      const page = document.querySelector(".page.active");
      // Several buttons change class for one page change: act on it once.
      if (page === shown) return;
      shown = page;
      if (state.ambientTurn) state.ambientTurn();
      if (page) countUp(page);
    }).observe(navs, { attributes: true, attributeFilter: ["class"], subtree: true });
    navs.addEventListener("scroll", navFade, { passive: true });
  }
  window.addEventListener("resize", () => {
    moveIndicator(false);
    revealActive(false);
    tableFades();
  });
  // Tables: scroll does not bubble, so it is caught on the way down.
  document.addEventListener("scroll", (e) => {
    const box = e.target;
    if (box instanceof Element && box.classList.contains("table-scroll")) edgeFade(box);
  }, { capture: true, passive: true });
  const main = document.querySelector("main");
  if (main) {
    let due = false;
    new MutationObserver(() => {
      if (due) return;
      due = true;
      requestAnimationFrame(() => { due = false; tableFades(); });
    }).observe(main, { childList: true, subtree: true, attributes: true, attributeFilter: ["class"] });
  }
  tableFades();
  pressFeedback();
  // Theme and layout are attributes on <html>, set by the Rust side.
  new MutationObserver((changes) => {
    for (const change of changes) {
      const name = change.attributeName.replace("data-", "");
      flipIcon(document.querySelector(`[data-action="${name}"]`));
      if (name === "layout") {
        // The menu has a new shape: place the pill, then let the page settle in.
        const pill = document.querySelector(".navs .ind");
        if (pill) pill._placed = false;
        requestAnimationFrame(() => {
          moveIndicator(false);
          revealActive(false);
        });
        enter(document.querySelectorAll(".navs button"), { y: 6, stagger: 0.012, duration: 0.25 });
      }
    }
  }).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme", "data-layout"] });
}

window.pqViz = { init, play, enter, expoInOut, copy, state, SPRING };
chrome();
window.dispatchEvent(new Event("pqviz-ready"));
