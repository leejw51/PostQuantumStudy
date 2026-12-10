// Motion graphics for the pq-mcp console.
//
//   ambient  a full-window three.js particle field (a lattice that breathes,
//            drifts and ripples on every page change)
//   stage    the attack scene: client and server joined by a two-strand
//            particle stream, an attacker, packets with trails, shields and
//            particle shatters
//   burst    2D particle sparks from a button when an action succeeds or fails
//   DOM      Motion springs and tweens: page entrances, the tab highlight,
//            count-ups, text that resolves out of noise, press feedback
//
// The application logic is in Rust (Leptos). It reaches this file through
// `window.pqFx`. Everything here is an enhancement: without WebGL or Motion,
// or with reduced motion (system setting or `?still=1`), the page works the
// same and all content ends fully visible.

import * as THREE from "./vendor/three.module.js";

const M = () => window.Motion;
export const reduced = () =>
  document.documentElement.classList.contains("still") ||
  window.matchMedia("(prefers-reduced-motion: reduce)").matches;

/** Exponential in/out, for tweens. */
export function expoInOut(t) {
  if (t <= 0) return 0;
  if (t >= 1) return 1;
  return t < 0.5 ? Math.pow(2, 20 * t - 10) / 2 : (2 - Math.pow(2, -20 * t + 10)) / 2;
}
const expoOut = (t) => (t >= 1 ? 1 : 1 - Math.pow(2, -10 * t));
const lerp = (a, b, t) => a + (b - a) * t;

/** Springs, the way a phone moves. */
export const SPRING = {
  smooth: { type: "spring", stiffness: 260, damping: 30, mass: 1 },
  snappy: { type: "spring", stiffness: 480, damping: 34, mass: 1 },
  bouncy: { type: "spring", stiffness: 560, damping: 18, mass: 1 },
};

/** Tween 0 → 1; resolves when done. Motion drives the clock when present. */
function tween(seconds, onUpdate, ease = expoInOut) {
  if (reduced() || seconds <= 0) {
    onUpdate(1);
    return Promise.resolve();
  }
  const m = M();
  if (m && m.animate) {
    return new Promise((resolve) => {
      m.animate(0, 1, { duration: seconds, ease, onUpdate, onComplete: resolve });
    });
  }
  return new Promise((resolve) => {
    const start = performance.now();
    const frame = (now) => {
      const t = Math.min(1, (now - start) / (seconds * 1000));
      onUpdate(ease(t));
      if (t < 1) requestAnimationFrame(frame);
      else resolve();
    };
    requestAnimationFrame(frame);
  });
}

const state = {
  mode: "none", // stage: "webgl" | "static" | "none"
  ambient: "none",
  played: 0, // steps really drawn in the stage (read by the self-test)
  run: 0,
};

// ------------------------------------------------------------------ colours --

const PALETTE = {
  dark: { mint: 0x5eead4, blue: 0x7aa2ff, amber: 0xff9f0a, red: 0xff453a, green: 0x30d158, ink: 0x000000, dim: 0x1c1c1e, blend: THREE.AdditiveBlending },
  light: { mint: 0x0d9488, blue: 0x3b6cf6, amber: 0xd97706, red: 0xdc2626, green: 0x16a34a, ink: 0xffffff, dim: 0xe5e7eb, blend: THREE.NormalBlending },
};
const theme = () => (document.documentElement.dataset.theme === "light" ? "light" : "dark");
const C = () => PALETTE[theme()];

/** A soft round sprite, drawn once: halos and glowing particles. */
let glowTexture = null;
function glow() {
  if (glowTexture) return glowTexture;
  const size = 128;
  const c = document.createElement("canvas");
  c.width = c.height = size;
  const g = c.getContext("2d");
  const grad = g.createRadialGradient(size / 2, size / 2, 0, size / 2, size / 2, size / 2);
  grad.addColorStop(0, "rgba(255,255,255,1)");
  grad.addColorStop(0.18, "rgba(255,255,255,0.85)");
  grad.addColorStop(0.45, "rgba(255,255,255,0.22)");
  grad.addColorStop(1, "rgba(255,255,255,0)");
  g.fillStyle = grad;
  g.fillRect(0, 0, size, size);
  glowTexture = new THREE.CanvasTexture(c);
  glowTexture.colorSpace = THREE.SRGBColorSpace;
  return glowTexture;
}

function makeRenderer(canvas, opts = {}) {
  const renderer = new THREE.WebGLRenderer({ canvas, antialias: !!opts.antialias, alpha: true, powerPreference: opts.power || "default" });
  renderer.setPixelRatio(Math.min(window.devicePixelRatio || 1, opts.maxRatio || 2));
  renderer.setClearColor(0x000000, 0);
  return renderer;
}

// ------------------------------------------------------------------ ambient --
// A lattice of glowing points (the "L" in MLWE). The vertex shader makes it
// breathe and drift; a ripple travels out from the centre on page changes;
// the camera leans toward the pointer.

const AMBIENT_VS = `
  uniform float uTime, uSize, uRipple, uRippleAt, uPixel, uAspect, uPush, uShockR, uShockA;
  uniform vec2 uPointer, uShock;
  attribute float aSeed;
  varying float vAlpha, vMix;
  void main() {
    vec3 p = position;
    float t = uTime * 0.35 + aSeed * 6.2831;
    p += vec3(sin(t), cos(t * 0.8), sin(t * 0.6)) * 0.28;
    float r = length(p);
    float wave = exp(-pow((r - uRippleAt) * 0.9, 2.0)) * uRipple;
    p *= 1.0 + wave * 0.08;
    vec4 mv = modelViewMatrix * vec4(p, 1.0);
    gl_Position = projectionMatrix * mv;
    // Screen space: points part around the pointer like a lens, and a tap
    // sends a ring out that pushes them aside as it passes.
    vec2 ndc = gl_Position.xy / gl_Position.w;
    vec2 d = (ndc - uPointer) * vec2(uAspect, 1.0);
    float lens = exp(-dot(d, d) * 9.0) * uPush;
    vec2 e = (ndc - uShock) * vec2(uAspect, 1.0);
    float ring = exp(-pow((length(e) - uShockR) * 7.0, 2.0)) * uShockA;
    vec2 away = normalize(d + 1e-4) * lens * 0.10 + normalize(e + 1e-4) * ring * 0.07;
    gl_Position.xy += away * vec2(1.0 / uAspect, 1.0) * gl_Position.w;
    float twinkle = 0.55 + 0.45 * sin(uTime * 1.7 + aSeed * 40.0);
    float lift = wave * 1.8 + lens * 1.6 + ring * 2.2;
    gl_PointSize = uSize * uPixel * (1.0 + lift) * (14.0 / -mv.z) * (0.7 + 0.3 * twinkle);
    vAlpha = clamp(1.2 - (-mv.z) / 34.0, 0.0, 1.0) * (0.35 + 0.65 * twinkle) + wave * 0.8 + lens * 0.9 + ring * 1.1;
    vMix = clamp(aSeed + wave + ring, 0.0, 1.0);
  }`;
const AMBIENT_FS = `
  uniform sampler2D uTex;
  uniform vec3 uA, uB;
  uniform float uOpacity;
  varying float vAlpha, vMix;
  void main() {
    vec4 tex = texture2D(uTex, gl_PointCoord);
    gl_FragColor = vec4(mix(uA, uB, vMix), tex.a * vAlpha * uOpacity);
  }`;

function ambient(canvas) {
  if (!canvas || reduced()) return "none";
  let renderer;
  try {
    renderer = makeRenderer(canvas, { power: "low-power", maxRatio: 1.5 });
  } catch (_) {
    return "none";
  }
  const small = Math.min(window.innerWidth, window.innerHeight) < 700;
  const scene = new THREE.Scene();
  const camera = new THREE.PerspectiveCamera(55, 1, 0.1, 100);
  camera.position.set(0, 0, 18);

  const n = small ? 9 : 12;
  const gap = small ? 2.5 : 2.1;
  const positions = [];
  const seeds = [];
  for (let x = 0; x < n; x++) for (let y = 0; y < n; y++) for (let z = 0; z < n; z++) {
    positions.push((x - (n - 1) / 2) * gap, (y - (n - 1) / 2) * gap, (z - (n - 1) / 2) * gap);
    seeds.push(Math.random());
  }
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.Float32BufferAttribute(positions, 3));
  geometry.setAttribute("aSeed", new THREE.Float32BufferAttribute(seeds, 1));
  const uniforms = {
    uTime: { value: 0 },
    uSize: { value: small ? 2.6 : 2.2 },
    uPixel: { value: renderer.getPixelRatio() },
    uRipple: { value: 0 },
    uRippleAt: { value: 0 },
    uAspect: { value: 1 },
    uPointer: { value: new THREE.Vector2(9, 9) },
    uPush: { value: 0 },
    uShock: { value: new THREE.Vector2(9, 9) },
    uShockR: { value: 0 },
    uShockA: { value: 0 },
    uTex: { value: glow() },
    uA: { value: new THREE.Color(C().mint) },
    uB: { value: new THREE.Color(C().blue) },
    uOpacity: { value: theme() === "light" ? 0.55 : 0.9 },
  };
  const material = new THREE.ShaderMaterial({
    vertexShader: AMBIENT_VS,
    fragmentShader: AMBIENT_FS,
    uniforms,
    transparent: true,
    depthWrite: false,
    blending: C().blend,
  });
  const group = new THREE.Group();
  group.add(new THREE.Points(geometry, material));
  group.rotation.set(0.35, 0.5, 0);
  scene.add(group);

  const size = () => {
    const w = window.innerWidth, h = window.innerHeight;
    renderer.setSize(w, h, false);
    camera.aspect = w / h;
    uniforms.uAspect.value = w / h;
    camera.updateProjectionMatrix();
  };
  size();
  window.addEventListener("resize", size);

  // The pointer, damped: the lens trails the finger the way a lens would.
  const pointer = { x: 0, y: 0 }, lens = { x: 9, y: 9, push: 0, target: 0, seen: false };
  let idleAt = 0;
  window.addEventListener("pointermove", (e) => {
    pointer.x = (e.clientX / window.innerWidth) * 2 - 1;
    pointer.y = (e.clientY / window.innerHeight) * 2 - 1;
    if (!lens.seen) { lens.x = pointer.x; lens.y = -pointer.y; lens.seen = true; }
    lens.target = 1;
    idleAt = performance.now() + 1400;
    kick();
  }, { passive: true });
  document.addEventListener("mouseout", (e) => { if (!e.relatedTarget) lens.target = 0; });
  // A tap anywhere sends a shockwave through the field.
  window.addEventListener("pointerdown", (e) => {
    uniforms.uShock.value.set((e.clientX / window.innerWidth) * 2 - 1, 1 - (e.clientY / window.innerHeight) * 2);
    if (e.pointerType !== "mouse") { lens.x = (e.clientX / window.innerWidth) * 2 - 1; lens.y = 1 - (e.clientY / window.innerHeight) * 2; lens.seen = true; }
    tween(1.6, (t) => { uniforms.uShockR.value = t * 2.6; uniforms.uShockA.value = 1 - t; }, expoOut);
    kick();
  }, { passive: true });
  // Scrolling tilts the field a little, on a damped spring.
  let scrollAim = 0, scrollNow = 0;
  window.addEventListener("scroll", () => { scrollAim = window.scrollY; kick(); }, { passive: true });

  // Page changes turn the lattice to a new attitude and send a ripple out.
  let from = { x: 0.35, y: 0.5, z: 18 }, to = { ...from }, at = 1;
  const turn = () => {
    from = { x: group.rotation.x, y: group.rotation.y, z: camera.position.z };
    to = { x: from.x + (Math.random() - 0.5) * 0.9, y: from.y + 0.7 + Math.random() * 0.5, z: 15 + Math.random() * 5 };
    at = 0;
    tween(1.8, (t) => { at = t; });
    uniforms.uRipple.value = 1;
    tween(2.2, (t) => {
      uniforms.uRippleAt.value = t * 26;
      uniforms.uRipple.value = 1 - t;
    }, (t) => t);
    kick();
  };

  // Full frame rate while something moves; about 30 fps when idle; nothing
  // in a hidden tab.
  let busyUntil = 0, last = performance.now(), queued = false, lost = false;
  const kick = () => {
    busyUntil = performance.now() + 2400;
    schedule(true);
  };
  const frame = (now) => {
    queued = false;
    if (lost || document.hidden) return;
    const dt = Math.min(0.1, (now - last) / 1000);
    last = now;
    uniforms.uTime.value += dt;
    if (at < 1) {
      group.rotation.x = lerp(from.x, to.x, at);
      group.rotation.y = lerp(from.y, to.y, at);
      camera.position.z = lerp(from.z, to.z, at);
    } else {
      group.rotation.y += dt * 0.025;
      group.rotation.x += dt * 0.01;
    }
    // Exponential damping: frame-rate independent.
    const k = (rate) => 1 - Math.exp(-rate * dt);
    if (now > idleAt) lens.target = 0;
    lens.x += (pointer.x - lens.x) * k(9);
    lens.y += (-pointer.y - lens.y) * k(9);
    lens.push += (lens.target - lens.push) * k(4);
    uniforms.uPointer.value.set(lens.x, lens.y);
    uniforms.uPush.value = lens.push;
    scrollNow += (scrollAim - scrollNow) * k(5);
    const scrolled = Math.min(scrollNow, 4000) / 4000;
    camera.position.x += (pointer.x * 1.4 - camera.position.x) * k(2.4);
    camera.position.y += (-pointer.y * 0.9 + scrolled * 3.2 - camera.position.y) * k(2.4);
    group.position.y = scrolled * 2.4;
    camera.lookAt(0, 0, 0);
    renderer.render(scene, camera);
    schedule(false);
  };
  const schedule = (now) => {
    if (queued || lost || document.hidden) return;
    queued = true;
    if (now || performance.now() < busyUntil) requestAnimationFrame(frame);
    else setTimeout(() => requestAnimationFrame(frame), 33);
  };
  document.addEventListener("visibilitychange", () => { last = performance.now(); schedule(true); });
  canvas.addEventListener("webglcontextlost", (e) => {
    e.preventDefault();
    lost = true;
    canvas.style.display = "none";
    state.ambient = "none";
  });
  state.ambientTurn = turn;
  state.ambientTheme = () => {
    uniforms.uA.value.setHex(C().mint);
    uniforms.uB.value.setHex(C().blue);
    uniforms.uOpacity.value = theme() === "light" ? 0.55 : 0.9;
    material.blending = C().blend;
    material.needsUpdate = true;
    kick();
  };
  kick();
  return "webgl";
}

// -------------------------------------------------------------------- stage --
// Client ←→ server over two twisted strands of flowing particles (classical
// and post-quantum). The attacker rises from below; each attempt is a packet
// with a trail. A refusal throws up a hexagonal shield and shatters the
// packet into particles; a step that got through flashes red on the node.

const STREAM_VS = `
  uniform float uTime, uPixel, uSize;
  attribute float aT, aStrand, aSeed;
  varying float vAlpha, vStrand;
  void main() {
    float t = fract(aT + uTime * (0.07 + aSeed * 0.05) * (aStrand > 0.5 ? -1.0 : 1.0));
    float a = t * 6.2831 * 3.0 + aStrand * 3.14159;
    float r = 0.16 + 0.05 * sin(uTime * 2.0 + aSeed * 30.0);
    vec3 p = vec3(-3.0 + 6.0 * t, 0.9 + sin(a) * r, cos(a) * r);
    vec4 mv = modelViewMatrix * vec4(p, 1.0);
    gl_Position = projectionMatrix * mv;
    gl_PointSize = uSize * uPixel * (0.6 + aSeed) * (8.0 / -mv.z);
    vAlpha = smoothstep(0.0, 0.08, t) * smoothstep(1.0, 0.92, t);
    vStrand = aStrand;
  }`;
const STREAM_FS = `
  uniform sampler2D uTex;
  uniform vec3 uColor, uColorB;
  uniform float uOpacity;
  varying float vAlpha, vStrand;
  void main() {
    vec4 tex = texture2D(uTex, gl_PointCoord);
    gl_FragColor = vec4(mix(uColor, uColorB, vStrand), tex.a * vAlpha * uOpacity);
  }`;

let three = null;

function halo(color, scale) {
  const s = new THREE.Sprite(new THREE.SpriteMaterial({ map: glow(), color, transparent: true, depthWrite: false, blending: C().blend, opacity: 0.55 }));
  s.scale.setScalar(scale);
  return s;
}

function node(geometry, color) {
  const g = new THREE.Group();
  const solid = new THREE.Mesh(geometry, new THREE.MeshBasicMaterial({ color: C().ink, transparent: true, opacity: 0.85 }));
  const wire = new THREE.LineSegments(new THREE.EdgesGeometry(geometry), new THREE.LineBasicMaterial({ color, transparent: true, opacity: 0.95 }));
  const glowSprite = halo(color, 2.6);
  g.add(glowSprite, solid, wire);
  g.userData = { solid, wire, glow: glowSprite, color };
  return g;
}

/** A pool of particles for shatters, sparks and trails. */
function particlePool(count) {
  const positions = new Float32Array(count * 3);
  // RGBA: a spent particle fades by its alpha, so on the light theme it
  // vanishes instead of turning into a dark dot.
  const colors = new Float32Array(count * 4);
  const geometry = new THREE.BufferGeometry();
  geometry.setAttribute("position", new THREE.BufferAttribute(positions, 3));
  geometry.setAttribute("color", new THREE.BufferAttribute(colors, 4));
  const material = new THREE.PointsMaterial({ size: 0.11, map: glow(), vertexColors: true, transparent: true, depthWrite: false, blending: C().blend, sizeAttenuation: true });
  const points = new THREE.Points(geometry, material);
  points.frustumCulled = false;
  const live = []; // {i, p:Vector3, v:Vector3, life, max, color}
  let next = 0;
  const color = new THREE.Color();
  const pool = {
    points,
    emit(at, hex, n, speed = 2.2, spread = 1) {
      color.setHex(hex);
      for (let k = 0; k < n; k++) {
        const i = next;
        next = (next + 1) % count;
        const dir = new THREE.Vector3(Math.random() - 0.5, Math.random() - 0.5, Math.random() - 0.5).normalize();
        const p = { i, p: at.clone(), v: dir.multiplyScalar(speed * (0.3 + Math.random()) * spread), life: 0, max: 0.6 + Math.random() * 0.7, r: color.r, g: color.g, b: color.b };
        const old = live.findIndex((x) => x.i === i);
        if (old >= 0) live.splice(old, 1);
        live.push(p);
      }
    },
    trail(at, hex) {
      color.setHex(hex);
      const i = next;
      next = (next + 1) % count;
      live.push({ i, p: at.clone(), v: new THREE.Vector3((Math.random() - 0.5) * 0.3, (Math.random() - 0.5) * 0.3, (Math.random() - 0.5) * 0.3), life: 0, max: 0.45, r: color.r, g: color.g, b: color.b });
    },
    step(dt) {
      for (let k = live.length - 1; k >= 0; k--) {
        const q = live[k];
        q.life += dt;
        const fade = Math.max(0, 1 - q.life / q.max);
        q.v.multiplyScalar(Math.pow(0.12, dt));
        q.v.y -= dt * 1.2;
        q.p.addScaledVector(q.v, dt);
        positions.set([q.p.x, q.p.y, q.p.z], q.i * 3);
        colors.set([q.r, q.g, q.b, fade], q.i * 4);
        if (fade <= 0) live.splice(k, 1);
      }
      geometry.attributes.position.needsUpdate = true;
      geometry.attributes.color.needsUpdate = true;
      return live.length > 0;
    },
    get active() { return live.length > 0; },
  };
  return pool;
}

function toStatic(canvas) {
  if (three && three.raf) cancelAnimationFrame(three.raf);
  three = null;
  state.mode = "static";
  const stage = canvas && canvas.closest("[data-stage]");
  if (stage) stage.dataset.static = "1";
}

function stage(canvasId) {
  const canvas = document.getElementById(canvasId);
  if (three || !canvas || state.mode === "static") return state.mode;
  try {
    const renderer = makeRenderer(canvas, { antialias: true });
    const scene = new THREE.Scene();
    const camera = new THREE.PerspectiveCamera(36, 2, 0.1, 100);
    camera.position.set(0, 0.5, 7.6);
    const c = C();

    // Backdrop: a slow ring of lattice points.
    const backdrop = new THREE.Group();
    {
      const pts = [];
      for (let i = 0; i < 520; i++) {
        const a = Math.random() * Math.PI * 2, r = 4 + Math.random() * 5, y = (Math.random() - 0.5) * 6;
        pts.push(Math.cos(a) * r, y, Math.sin(a) * r - 5);
      }
      const g = new THREE.BufferGeometry();
      g.setAttribute("position", new THREE.Float32BufferAttribute(pts, 3));
      backdrop.add(new THREE.Points(g, new THREE.PointsMaterial({ color: c.blue, size: 0.05, map: glow(), transparent: true, opacity: 0.6, depthWrite: false, blending: c.blend })));
    }
    scene.add(backdrop);

    const client = node(new THREE.IcosahedronGeometry(0.6, 1), c.mint);
    client.position.set(-3.6, 0.9, 0);
    const server = node(new THREE.IcosahedronGeometry(0.6, 1), c.blue);
    server.position.set(3.6, 0.9, 0);
    const attacker = node(new THREE.OctahedronGeometry(0.46, 0), c.amber);
    attacker.position.set(0, -0.85, 0.9);
    attacker.scale.setScalar(0.001);
    scene.add(client, server, attacker);

    // Orbiting rings around the two ends.
    const orbit = (color) => {
      const ring = new THREE.Mesh(new THREE.TorusGeometry(0.95, 0.012, 8, 96), new THREE.MeshBasicMaterial({ color, transparent: true, opacity: 0.6 }));
      ring.rotation.x = Math.PI / 2.4;
      return ring;
    };
    const clientRing = orbit(c.mint), serverRing = orbit(c.blue);
    client.add(clientRing);
    server.add(serverRing);

    // The channel: two strands of flowing particles.
    const strandCount = 1400;
    const aT = new Float32Array(strandCount), aStrand = new Float32Array(strandCount), aSeed = new Float32Array(strandCount);
    for (let i = 0; i < strandCount; i++) { aT[i] = Math.random(); aStrand[i] = i % 2; aSeed[i] = Math.random(); }
    const sg = new THREE.BufferGeometry();
    sg.setAttribute("position", new THREE.Float32BufferAttribute(new Float32Array(strandCount * 3), 3));
    sg.setAttribute("aT", new THREE.BufferAttribute(aT, 1));
    sg.setAttribute("aStrand", new THREE.BufferAttribute(aStrand, 1));
    sg.setAttribute("aSeed", new THREE.BufferAttribute(aSeed, 1));
    const streamUniforms = (color) => ({ uTime: { value: 0 }, uPixel: { value: renderer.getPixelRatio() }, uSize: { value: 3.2 }, uTex: { value: glow() }, uColor: { value: new THREE.Color(color) }, uColorB: { value: new THREE.Color(c.blue) }, uOpacity: { value: 0.9 } });
    const streamU = streamUniforms(c.mint);
    const stream = new THREE.Points(sg, new THREE.ShaderMaterial({ vertexShader: STREAM_VS, fragmentShader: STREAM_FS, uniforms: streamU, transparent: true, depthWrite: false, blending: c.blend }));
    stream.frustumCulled = false;
    scene.add(stream);

    // The packet: a bright core in a halo.
    const packet = new THREE.Group();
    const core = new THREE.Mesh(new THREE.SphereGeometry(0.1, 20, 20), new THREE.MeshBasicMaterial({ color: c.amber, transparent: true }));
    const packetHalo = halo(c.amber, 0.9);
    packet.add(packetHalo, core);
    packet.visible = false;
    scene.add(packet);

    // The shield: a hexagon that flashes where a packet is refused.
    const shield = new THREE.Group();
    const hex = new THREE.Mesh(new THREE.CircleGeometry(0.75, 6), new THREE.MeshBasicMaterial({ color: c.mint, transparent: true, opacity: 0, side: THREE.DoubleSide, depthWrite: false, blending: c.blend }));
    const hexEdge = new THREE.LineSegments(new THREE.EdgesGeometry(new THREE.CircleGeometry(0.78, 6)), new THREE.LineBasicMaterial({ color: c.mint, transparent: true, opacity: 0 }));
    shield.add(hex, hexEdge);
    scene.add(shield);

    const shock = new THREE.Mesh(new THREE.RingGeometry(0.7, 0.76, 64), new THREE.MeshBasicMaterial({ color: c.mint, transparent: true, opacity: 0, side: THREE.DoubleSide, depthWrite: false }));
    scene.add(shock);

    const particles = particlePool(900);
    scene.add(particles.points);

    const s3 = { renderer, scene, camera, client, server, attacker, packet, core, packetHalo, shield, hex, hexEdge, shock, particles, stream, streamU, backdrop, clientRing, serverRing, pointer: { x: 0, y: 0 }, raf: 0, onScreen: true, hold: 0 };
    three = s3;

    const resize = () => {
      const w = canvas.clientWidth || 600, h = canvas.clientHeight || 300;
      renderer.setSize(w, h, false);
      camera.aspect = w / h;
      camera.position.z = w / h < 2.3 ? 7.6 * (2.3 / (w / h)) : 7.6;
      camera.updateProjectionMatrix();
      renderer.render(scene, camera);
    };
    resize();
    new ResizeObserver(resize).observe(canvas);
    canvas.addEventListener("webglcontextlost", (e) => { e.preventDefault(); toStatic(canvas); });
    canvas.addEventListener("pointermove", (e) => {
      const r = canvas.getBoundingClientRect();
      s3.pointer.x = ((e.clientX - r.left) / r.width) * 2 - 1;
      s3.pointer.y = ((e.clientY - r.top) / r.height) * 2 - 1;
      s3.wake();
    });
    canvas.addEventListener("pointerleave", () => { s3.pointer.x = 0; s3.pointer.y = 0; });

    // Drag to turn the scene: it follows the finger, keeps its momentum when
    // let go, and a damped spring brings it home. A tap pings what it hits.
    s3.yaw = 0; s3.yawV = 0; s3.drag = null;
    canvas.style.touchAction = "pan-y";
    canvas.addEventListener("pointerdown", (e) => {
      s3.drag = { x: e.clientX, y: e.clientY, last: e.clientX, t: performance.now(), moved: false, id: e.pointerId };
      s3.wake();
    });
    canvas.addEventListener("pointermove", (e) => {
      const d = s3.drag;
      if (!d || d.id !== e.pointerId) return;
      const now = performance.now();
      const dx = e.clientX - d.last;
      if (Math.abs(e.clientX - d.x) > 6) {
        if (!d.moved) { d.moved = true; try { canvas.setPointerCapture(e.pointerId); } catch (_) {} }
        s3.yaw += dx * 0.006;
        s3.yawV = (dx * 0.006) / Math.max(0.008, (now - d.t) / 1000);
      }
      d.last = e.clientX;
      d.t = now;
    });
    const raycaster = new THREE.Raycaster();
    const release = (e) => {
      const d = s3.drag;
      if (!d || d.id !== e.pointerId) return;
      s3.drag = null;
      if (d.moved || e.type === "pointercancel") return;
      const r = canvas.getBoundingClientRect();
      raycaster.setFromCamera(new THREE.Vector2(((e.clientX - r.left) / r.width) * 2 - 1, -((e.clientY - r.top) / r.height) * 2 + 1), camera);
      const k = C();
      const hits = [[client, k.mint], [server, k.blue], [attacker, k.amber]]
        .filter(([n]) => n.scale.x > 0.5 && raycaster.intersectObject(n.userData.solid, false).length);
      if (hits.length) {
        const [n, color] = hits[0];
        const at = n.getWorldPosition(new THREE.Vector3());
        particles.emit(at, color, 90, 3.4);
        const base = n === attacker ? 1 : 1;
        if (M() && M().animate) M().animate(1.35, base, { ...SPRING.bouncy, onUpdate: (v) => n.scale.setScalar(v) });
      } else {
        // Empty space: a spark where the finger met the plane of the scene.
        const p = new THREE.Vector3();
        raycaster.ray.intersectPlane(new THREE.Plane(new THREE.Vector3(0, 0, 1), 0), p);
        particles.emit(p, Math.random() < 0.5 ? k.mint : k.blue, 40, 2);
      }
      s3.wake();
    };
    canvas.addEventListener("pointerup", release);
    canvas.addEventListener("pointercancel", release);

    const still = reduced();
    let last = performance.now();
    const canRun = () => three === s3 && s3.onScreen && !document.hidden;
    const frame = (now) => {
      s3.raf = 0;
      if (three !== s3) return;
      const dt = Math.min(0.05, (now - last) / 1000);
      last = now;
      if (!still) {
        streamU.uTime.value += dt;
        backdrop.rotation.y += dt * 0.03;
        client.rotation.y += dt * 0.4;
        server.rotation.y -= dt * 0.4;
        clientRing.rotation.z += dt * 0.8;
        serverRing.rotation.z -= dt * 0.8;
        attacker.rotation.y += dt * 1.1;
        attacker.position.y = -0.85 + Math.sin(now / 600) * 0.06;
        const pulse = 0.5 + 0.08 * Math.sin(now / 500);
        client.userData.glow.material.opacity = pulse;
        server.userData.glow.material.opacity = pulse;
        particles.step(dt);
      }
      if (!s3.drag) {
        // Under-damped spring home (stiffness 18, damping 5.5), plus coasting.
        s3.yawV += (-18 * s3.yaw - 5.5 * s3.yawV) * dt;
        s3.yaw += s3.yawV * dt;
      }
      s3.yaw = Math.max(-1.2, Math.min(1.2, s3.yaw));
      scene.rotation.y += (s3.pointer.x * 0.2 + s3.yaw - scene.rotation.y) * (1 - Math.exp(-10 * dt));
      scene.rotation.x += (s3.pointer.y * 0.08 - scene.rotation.x) * 0.06;
      renderer.render(scene, camera);
      if (!still && canRun()) s3.raf = requestAnimationFrame(frame);
    };
    s3.wake = () => {
      if (s3.raf || !canRun()) return;
      last = performance.now();
      s3.raf = requestAnimationFrame(frame);
    };
    if ("IntersectionObserver" in window) {
      new IntersectionObserver((entries) => {
        s3.onScreen = entries[entries.length - 1].isIntersecting;
        s3.wake();
      }).observe(canvas);
    }
    document.addEventListener("visibilitychange", () => s3.wake());
    if (still) s3.redraw = () => renderer.render(scene, camera);
    s3.recolor = () => {
      const k = C();
      client.userData.wire.material.color.setHex(k.mint);
      client.userData.glow.material.color.setHex(k.mint);
      server.userData.wire.material.color.setHex(k.blue);
      server.userData.glow.material.color.setHex(k.blue);
      attacker.userData.wire.material.color.setHex(k.amber);
      for (const n of [client, server, attacker]) {
        n.userData.solid.material.color.setHex(k.ink);
        n.userData.glow.material.blending = k.blend;
        n.userData.glow.material.needsUpdate = true;
      }
      clientRing.material.color.setHex(k.mint);
      serverRing.material.color.setHex(k.blue);
      streamU.uColor.value.setHex(k.mint);
      streamU.uColorB.value.setHex(k.blue);
      stream.material.blending = k.blend;
      stream.material.needsUpdate = true;
      particles.points.material.blending = k.blend;
      particles.points.material.needsUpdate = true;
      if (s3.redraw) s3.redraw();
      s3.wake();
    };
    s3.wake();
    state.mode = "webgl";
  } catch (error) {
    console.warn("3D view unavailable:", error);
    toStatic(canvas);
  }
  return state.mode;
}

/** One step of a demo: `{ ok, executed, toClient }`. */
async function playStep(step, run) {
  if (!three) return;
  state.played += 1;
  const s3 = three;
  const k = C();
  const { packet, core, packetHalo, shield, hex, hexEdge, shock, particles, attacker, camera } = s3;
  const target = step.toClient ? s3.client : s3.server;
  const from = attacker.position.clone();
  const to = target.position.clone();
  const stop = step.ok ? from.clone().lerp(to, 0.8) : to.clone();
  const tint = !step.executed ? k.amber : step.ok ? k.amber : k.red;
  core.material.color.setHex(tint);
  packetHalo.material.color.setHex(tint);
  packet.position.copy(from);
  packet.scale.setScalar(1);
  packet.visible = true;
  core.material.opacity = 1;
  packetHalo.material.opacity = 0.9;
  s3.wake();

  // Out of the attacker: a small burst, then an arc with a trail.
  particles.emit(from, k.amber, 18, 1.4);
  await tween(0.8, (t) => {
    packet.position.set(lerp(from.x, stop.x, t), lerp(from.y, stop.y, t) + Math.sin(t * Math.PI) * 0.8, lerp(from.z, stop.z, t));
    particles.trail(packet.position, tint);
  });
  if (run !== state.run || three !== s3) return;

  if (!step.executed) {
    await tween(0.5, (t) => { core.material.opacity = 1 - t; packetHalo.material.opacity = 0.9 * (1 - t); });
    packet.visible = false;
    return;
  }

  const hitColor = step.ok ? k.mint : k.red;
  shock.position.copy(step.ok ? packet.position : to);
  shock.lookAt(camera.position);
  shock.material.color.setHex(hitColor);
  if (step.ok) {
    // Refused: a shield goes up and the packet shatters.
    shield.position.copy(packet.position);
    shield.lookAt(camera.position);
    hex.material.color.setHex(k.mint);
    hexEdge.material.color.setHex(k.mint);
    particles.emit(packet.position, k.amber, 70, 3.2);
    particles.emit(packet.position, k.mint, 40, 2.4);
    packet.visible = false;
  } else {
    // Got through: the node flashes red.
    particles.emit(to, k.red, 60, 2.6);
    target.userData.glow.material.color.setHex(k.red);
  }
  await tween(0.75, (t) => {
    shock.material.opacity = (1 - t) * 0.9;
    shock.scale.setScalar(lerp(0.5, 2.4, t));
    if (step.ok) {
      const f = Math.sin(Math.min(1, t * 1.4) * Math.PI);
      hex.material.opacity = f * 0.22;
      hexEdge.material.opacity = f * 0.95;
      shield.scale.setScalar(lerp(0.6, 1.05, expoOut(t)));
    } else {
      packet.scale.setScalar(1 - t);
      core.material.opacity = 1 - t;
      packetHalo.material.opacity = 0.9 * (1 - t);
    }
  }, (t) => t);
  shock.material.opacity = 0;
  hex.material.opacity = 0;
  hexEdge.material.opacity = 0;
  packet.visible = false;
  if (!step.ok) target.userData.glow.material.color.setHex(step.toClient ? k.mint : k.blue);
  if (three && three.redraw) three.redraw();
}

/** Play a report: `{ executed, steps: [{ ok, toClient }] }`. Resolves to
 *  whether this run was still the current one when it ended. */
async function play(report, onStep) {
  const run = ++state.run;
  const current = () => run === state.run;
  const steps = (report && report.steps) || [];
  if (three) {
    const a = three.attacker;
    const from = a.scale.x;
    three.wake();
    await tween(0.6, (t) => a.scale.setScalar(lerp(from, 1, t)));
  }
  for (let i = 0; i < steps.length; i++) {
    if (!current()) return false;
    if (onStep) onStep(i);
    await playStep({ ...steps[i], executed: !!report.executed }, run);
  }
  if (!current()) return false;
  if (onStep) onStep(-1);
  if (three) {
    const a = three.attacker;
    await tween(0.6, (t) => a.scale.setScalar(lerp(1, 0.001, t)));
    if (three && three.redraw) three.redraw();
  }
  return current();
}

// ------------------------------------------------------------------- bursts --
// Sparks from a button, on one shared 2D canvas over the page (no extra
// WebGL context): mint for success, red shards for a refusal.

let sparkCanvas = null, sparkCtx = null, sparks = [], sparkRaf = 0;
function sparkLayer() {
  if (sparkCanvas) return sparkCtx;
  sparkCanvas = document.createElement("canvas");
  sparkCanvas.setAttribute("aria-hidden", "true");
  sparkCanvas.className = "fx-sparks";
  document.body.append(sparkCanvas);
  sparkCtx = sparkCanvas.getContext("2d");
  const size = () => {
    const r = Math.min(window.devicePixelRatio || 1, 2);
    sparkCanvas.width = window.innerWidth * r;
    sparkCanvas.height = window.innerHeight * r;
    sparkCtx.setTransform(r, 0, 0, r, 0, 0);
  };
  size();
  window.addEventListener("resize", size);
  return sparkCtx;
}
const CSS_COLORS = { ok: ["#5EEAD4", "#30D158", "#A7F3D0"], bad: ["#FF453A", "#FF9F0A", "#FCA5A5"], info: ["#7AA2FF", "#5EEAD4", "#C7D2FE"] };
function burst(id, kind = "ok") {
  const el = typeof id === "string" ? document.getElementById(id) : id;
  if (!el || reduced()) return;
  const r = el.getBoundingClientRect();
  if (!r.width) return;
  const ctx = sparkLayer();
  const cx = r.left + r.width / 2, cy = r.top + r.height / 2;
  const colors = CSS_COLORS[kind] || CSS_COLORS.ok;
  const n = kind === "bad" ? 26 : 36;
  for (let i = 0; i < n; i++) {
    const a = Math.random() * Math.PI * 2;
    const v = 2.5 + Math.random() * 5.5;
    sparks.push({
      x: cx + Math.cos(a) * r.width * 0.25, y: cy + Math.sin(a) * r.height * 0.3,
      vx: Math.cos(a) * v, vy: Math.sin(a) * v - 2.5,
      life: 0, max: 40 + Math.random() * 30, size: kind === "bad" ? 2 + Math.random() * 3 : 1.5 + Math.random() * 2.5,
      color: colors[i % colors.length], shard: kind === "bad", rot: Math.random() * 6, vr: (Math.random() - 0.5) * 0.4,
    });
  }
  if (!sparkRaf) sparkRaf = requestAnimationFrame(sparkFrame);
  const m = M();
  if (m && m.animate) {
    if (kind === "bad") m.animate(el, { x: [0, -7, 7, -5, 5, -2, 0] }, { duration: 0.45, ease: "easeOut" });
    else m.animate(el, { scale: [1, 1.04, 1] }, SPRING.bouncy);
  }
}
function sparkFrame() {
  sparkRaf = 0;
  const ctx = sparkCtx;
  ctx.clearRect(0, 0, window.innerWidth, window.innerHeight);
  ctx.globalCompositeOperation = theme() === "dark" ? "lighter" : "source-over";
  for (let i = sparks.length - 1; i >= 0; i--) {
    const p = sparks[i];
    p.life += 1;
    p.vx *= 0.94;
    p.vy = p.vy * 0.94 + 0.22;
    p.x += p.vx;
    p.y += p.vy;
    p.rot += p.vr;
    const f = 1 - p.life / p.max;
    if (f <= 0) { sparks.splice(i, 1); continue; }
    ctx.globalAlpha = f;
    ctx.fillStyle = p.color;
    if (p.shard) {
      ctx.save();
      ctx.translate(p.x, p.y);
      ctx.rotate(p.rot);
      ctx.fillRect(-p.size, -p.size / 3, p.size * 2, p.size / 1.5);
      ctx.restore();
    } else {
      ctx.beginPath();
      ctx.arc(p.x, p.y, p.size * f + 0.4, 0, Math.PI * 2);
      ctx.fill();
    }
  }
  ctx.globalAlpha = 1;
  if (sparks.length) sparkRaf = requestAnimationFrame(sparkFrame);
}

// ---------------------------------------------------------------------- DOM --

/** End an element's entrance now and leave it fully visible. */
function settle(el) {
  const e = el._entry;
  if (!e) return;
  el._entry = null;
  clearTimeout(e.timer);
  for (const a of e.animations) { try { a.stop(); } catch (_) { /* over */ } }
  el.style.opacity = "";
  el.style.transform = "";
  el.style.filter = "";
}

/** Rise, fade and un-blur elements in, staggered. */
function enterElements(list, { y = 14, stagger = 0.04, duration = 0.5, blur = 6 } = {}) {
  const m = M();
  if (!list.length || reduced() || !m || !m.animate) return;
  list.forEach((el, i) => {
    settle(el);
    const delay = Math.min(i, 8) * stagger;
    const animations = [
      m.animate(el, { opacity: [0, 1], filter: [`blur(${blur}px)`, "blur(0px)"] }, { duration, delay, ease: expoOut }),
      m.animate(el, { y: [y, 0], scale: [0.985, 1] }, { ...SPRING.smooth, delay }),
    ];
    const timer = setTimeout(() => settle(el), (duration + delay) * 1000 + 600);
    el._entry = { animations, timer };
  });
}

/** Children of every element matching `selector`. */
function enter(selector) {
  const list = [];
  for (const root of document.querySelectorAll(selector)) list.push(...root.children);
  enterElements(list, { y: 10, stagger: 0.035, duration: 0.42, blur: 4 });
}

/** A page came on screen. */
function page(id) {
  const root = document.getElementById(`page-${id}`);
  if (root) {
    enterElements(Array.from(root.querySelectorAll("[data-enter]")));
    countUp(root);
    for (const el of root.querySelectorAll("[data-scramble]")) scramble(el);
  }
  if (state.ambientTurn) state.ambientTurn();
  if (id === "crack" && three) three.wake();
  requestAnimationFrame(moveIndicators);
  if (state.titleUpdate) requestAnimationFrame(state.titleUpdate);
}

/** Count numbers up when shown. */
function countUp(root = document) {
  for (const el of root.querySelectorAll("[data-count]")) {
    const target = Number(el.dataset.count);
    if (!Number.isFinite(target)) continue;
    tween(1.3, (t) => { el.textContent = String(Math.round(target * t)); }, expoOut);
  }
}

/** Text resolves out of random hex into its real value. */
const NOISE = "0123456789abcdef";
function scramble(target) {
  const el = typeof target === "string" ? document.getElementById(target) : target;
  if (!el || reduced()) return;
  const isField = "value" in el && el.tagName !== "BUTTON";
  const finalText = isField ? el.value : el.textContent;
  if (!finalText) return;
  // Long values: only the first stretch is animated, the rest appears at once.
  const head = finalText.slice(0, 420);
  const tail = finalText.slice(420);
  const run = (el._scramble = (el._scramble || 0) + 1);
  const start = performance.now();
  const total = 700;
  const frame = (now) => {
    if (el._scramble !== run) return;
    const t = Math.min(1, (now - start) / total);
    const shown = Math.floor(expoOut(t) * head.length);
    let out = head.slice(0, shown);
    for (let i = shown; i < head.length; i++) out += head[i] === " " || head[i] === "\n" ? head[i] : NOISE[(Math.random() * 16) | 0];
    const text = out + (t >= 1 ? tail : "");
    if (isField) el.value = text; else el.textContent = text;
    if (t < 1) requestAnimationFrame(frame);
    else if (isField) el.value = finalText; else el.textContent = finalText;
  };
  requestAnimationFrame(frame);
}

/** The highlight under the active tab / menu item, on a spring. */
function moveIndicators(animate = true) {
  for (const bar of document.querySelectorAll("[data-indicator]")) {
    const pill = bar.querySelector(":scope > .fx-pill");
    // Menus mark the current page; segmented controls the checked option.
    const active = bar.querySelector(":scope > [aria-current='page'], :scope > [aria-checked='true']");
    if (!pill) continue;
    if (!active || !active.offsetParent) { pill.style.opacity = "0"; continue; }
    const to = { x: active.offsetLeft, y: active.offsetTop, width: active.offsetWidth, height: active.offsetHeight };
    const m = M();
    if (pill._anim) pill._anim.stop();
    if (!animate || reduced() || !m || !m.animate || !pill._placed) {
      pill.style.transform = `translate(${to.x}px, ${to.y}px)`;
      pill.style.width = `${to.width}px`;
      pill.style.height = `${to.height}px`;
      if (m && m.animate) m.animate(pill, to, { duration: 0 });
      pill._placed = true;
      pill.style.opacity = "1";
      continue;
    }
    pill.style.opacity = "1";
    pill._anim = m.animate(pill, to, SPRING.snappy);
  }
}

/** Buttons give under the finger and spring back. */
function pressFeedback() {
  const m = M();
  if (!m || !m.animate) return;
  const pick = (e) => e.target.closest && e.target.closest("button, [data-press]");
  document.addEventListener("pointerdown", (e) => {
    const el = pick(e);
    if (!el || reduced() || el.disabled) return;
    el._pressed = true;
    m.animate(el, { scale: el.dataset.press === "soft" ? 0.985 : 0.95 }, { type: "spring", stiffness: 700, damping: 34 });
  });
  const release = (e) => {
    const el = pick(e);
    if (!el || !el._pressed) return;
    el._pressed = false;
    m.animate(el, { scale: 1 }, SPRING.bouncy);
  };
  for (const type of ["pointerup", "pointerout", "pointercancel"]) document.addEventListener(type, release);
}

/** A pointer-following sheen on cards marked `data-sheen`. */
function sheen() {
  if (reduced()) return;
  document.addEventListener("pointermove", (e) => {
    const card = e.target.closest && e.target.closest("[data-sheen]");
    if (!card) return;
    const r = card.getBoundingClientRect();
    card.style.setProperty("--mx", `${e.clientX - r.left}px`);
    card.style.setProperty("--my", `${e.clientY - r.top}px`);
  }, { passive: true });
}

// ------------------------------------------------------------ interaction --
// Everything here moves on damped springs integrated per frame, so it keeps
// its velocity when the target changes mid-flight, the way iOS does.

/** A damped spring toward `target`. */
class Spring {
  constructor(value = 0, stiffness = 170, damping = 20) {
    this.value = value; this.target = value; this.v = 0; this.k = stiffness; this.c = damping;
  }
  step(dt) {
    // Semi-implicit Euler in small slices: stable at any frame rate.
    for (let left = dt; left > 0; left -= 1 / 240) {
      const h = Math.min(left, 1 / 240);
      this.v += (this.k * (this.target - this.value) - this.c * this.v) * h;
      this.value += this.v * h;
    }
    return Math.abs(this.v) > 1e-3 || Math.abs(this.target - this.value) > 1e-3;
  }
  snap(v) { this.value = this.target = v; this.v = 0; }
}

/** One frame loop for every spring; it sleeps when nothing moves. */
const springs = new Set();
let springRaf = 0, springLast = 0;
function animateSprings(item) {
  springs.add(item);
  if (springRaf) return;
  springLast = performance.now();
  const frame = (now) => {
    const dt = Math.min(0.05, (now - springLast) / 1000);
    springLast = now;
    for (const it of springs) if (!it.step(dt)) springs.delete(it);
    springRaf = springs.size ? requestAnimationFrame(frame) : 0;
  };
  springRaf = requestAnimationFrame(frame);
}

const hoverable = () => window.matchMedia("(hover: hover) and (pointer: fine)").matches;
const TILT = ".wallet-card, .stat, .demo, .doc-card, .step-card, .hero-actions .btn";

/**
 * Cards lean toward the pointer in 3D, with a glare that follows it, and
 * settle back on a spring. Uses the `rotate` and `translate` properties so
 * Motion's press scale (on `transform`) composes with it.
 */
function tilt() {
  const strength = (el) => (el.classList.contains("wallet-card") ? 11 : el.classList.contains("btn") ? 8 : 6);
  const get = (el) => {
    if (el._tilt) return el._tilt;
    const t = { el, x: new Spring(0, 220, 18), y: new Spring(0, 220, 18), lift: new Spring(0, 260, 22) };
    t.step = (dt) => {
      const a = t.x.step(dt), b = t.y.step(dt), c = t.lift.step(dt);
      const rx = t.x.value, ry = t.y.value, angle = Math.hypot(rx, ry);
      el.style.rotate = angle > 0.01 ? `${rx / angle} ${ry / angle} 0 ${angle}deg` : "";
      el.style.translate = t.lift.value > 0.01 ? `0 ${-t.lift.value}px` : "";
      return a || b || c;
    };
    return (el._tilt = t);
  };
  document.addEventListener("pointermove", (e) => {
    if (reduced() || (e.pointerType === "mouse" && !hoverable())) return;
    const el = e.target.closest && e.target.closest(TILT);
    if (!el) return;
    const r = el.getBoundingClientRect();
    const px = (e.clientX - r.left) / r.width - 0.5, py = (e.clientY - r.top) / r.height - 0.5;
    const t = get(el), s = strength(el);
    t.x.target = -py * s;
    t.y.target = px * s;
    t.lift.target = el.classList.contains("btn") ? 0 : 4;
    el.style.setProperty("--gx", `${(px + 0.5) * 100}%`);
    el.style.setProperty("--gy", `${(py + 0.5) * 100}%`);
    el.dataset.tilting = "1";
    animateSprings(t);
  }, { passive: true });
  const settle = (e) => {
    const el = e.target.closest && e.target.closest(TILT);
    if (!el || !el._tilt) return;
    if (e.type === "pointerout" && el.contains(e.relatedTarget)) return;
    el._tilt.x.target = 0; el._tilt.y.target = 0; el._tilt.lift.target = 0;
    delete el.dataset.tilting;
    animateSprings(el._tilt);
  };
  for (const type of ["pointerout", "pointerup", "pointercancel"]) document.addEventListener(type, settle, { passive: true });
}

/** Primary buttons lean toward a nearby cursor, then spring back. */
function magnetic() {
  if (!hoverable()) return;
  document.addEventListener("pointermove", (e) => {
    if (reduced()) return;
    const el = e.target.closest && e.target.closest(".btn-primary");
    if (!el || el.closest(".hero-actions")) return;
    const r = el.getBoundingClientRect();
    const t = el._mag || (el._mag = { x: new Spring(0, 300, 16), y: new Spring(0, 300, 16), step(dt) { const a = this.x.step(dt), b = this.y.step(dt); el.style.translate = `${this.x.value}px ${this.y.value}px`; return a || b; } });
    t.x.target = (e.clientX - (r.left + r.width / 2)) * 0.18;
    t.y.target = (e.clientY - (r.top + r.height / 2)) * 0.3;
    animateSprings(t);
  }, { passive: true });
  document.addEventListener("pointerout", (e) => {
    const el = e.target.closest && e.target.closest(".btn-primary");
    if (!el || !el._mag || el.contains(e.relatedTarget)) return;
    el._mag.x.target = 0; el._mag.y.target = 0;
    animateSprings(el._mag);
  }, { passive: true });
}

/** A soft light that trails the cursor over the whole page (mouse only). */
function cursorLight() {
  if (!hoverable() || reduced()) return;
  const light = document.createElement("div");
  light.className = "fx-light";
  light.setAttribute("aria-hidden", "true");
  document.body.prepend(light);
  const x = new Spring(window.innerWidth / 2, 90, 19), y = new Spring(window.innerHeight / 3, 90, 19);
  const item = { step(dt) { const a = x.step(dt), b = y.step(dt); light.style.transform = `translate(${x.value}px, ${y.value}px)`; return a || b; } };
  x.snap(window.innerWidth / 2); y.snap(window.innerHeight / 3);
  window.addEventListener("pointermove", (e) => {
    if (e.pointerType !== "mouse") return;
    x.target = e.clientX; y.target = e.clientY;
    light.style.opacity = "1";
    animateSprings(item);
  }, { passive: true });
  document.addEventListener("mouseout", (e) => { if (!e.relatedTarget) light.style.opacity = "0"; });
}

/** The tab icon hops when its tab becomes current. */
function tabHop() {
  new MutationObserver((records) => {
    const m = M();
    if (!m || !m.animate || reduced()) return;
    for (const r of records) {
      const el = r.target;
      if (!el.classList || !el.classList.contains("tab") || el.getAttribute("aria-current") !== "page") continue;
      const icon = el.querySelector(".icon");
      if (icon) m.animate(icon, { scale: [1, 1.3, 1], y: [0, -4, 0], rotate: [0, -8, 0] }, { duration: 0.55, ease: [0.34, 1.56, 0.64, 1] });
    }
  }).observe(document.body, { attributes: true, attributeFilter: ["aria-current"], subtree: true });
}

/**
 * The phone's large title: it collapses into a small centred title in the
 * bar as it scrolls under it, and stretches when the page is pulled down.
 */
function largeTitle() {
  const update = () => {
    const bar = document.querySelector(".phonebar");
    const small = document.querySelector(".phone-title");
    if (!bar || !small || !bar.offsetParent) return;
    const page = document.querySelector(".page:not([hidden])");
    const title = page && page.querySelector(".large-title, .hero-title");
    if (!title) return;
    const barBottom = bar.getBoundingClientRect().bottom;
    const r = title.getBoundingClientRect();
    // 0 while the large title is clear of the bar, 1 once it is under it.
    const p = Math.max(0, Math.min(1, (barBottom - r.top) / Math.max(1, r.height)));
    small.style.opacity = String(Math.max(0, (p - 0.45) / 0.55));
    small.style.translate = `0 ${(1 - p) * 8}px`;
    title.style.opacity = String(1 - p * 0.85);
    // Rubber band: Safari reports a negative scroll while overscrolled.
    const pull = Math.max(0, -window.scrollY);
    title.style.transformOrigin = "left bottom";
    title.style.scale = pull ? String(1 + Math.min(pull, 160) / 900) : "";
    bar.dataset.collapsed = p > 0.6 ? "1" : "";
  };
  let queued = false;
  const queue = () => { if (!queued) { queued = true; requestAnimationFrame(() => { queued = false; update(); }); } };
  window.addEventListener("scroll", queue, { passive: true });
  window.addEventListener("resize", queue);
  new MutationObserver(queue).observe(document.body, { attributes: true, attributeFilter: ["hidden"], subtree: true });
  state.titleUpdate = update;
}

/**
 * Sheets follow the finger down from their grabber or header; let go far
 * enough (or fast enough) and they close, otherwise they spring back.
 */
function sheetDrag() {
  let drag = null;
  document.addEventListener("pointerdown", (e) => {
    const handle = e.target.closest && e.target.closest(".sheet .grabber, .sheet .sheet-head");
    if (!handle || e.target.closest("button")) return;
    const sheet = handle.closest(".sheet");
    if (!sheet.hasAttribute("data-open") || !window.matchMedia("(max-width: 767px), (max-height: 539px)").matches) return;
    drag = { sheet, y: e.clientY, last: e.clientY, t: performance.now(), v: 0, id: e.pointerId };
    sheet.style.transition = "none";
    try { handle.setPointerCapture(e.pointerId); } catch (_) {}
  });
  document.addEventListener("pointermove", (e) => {
    if (!drag || drag.id !== e.pointerId) return;
    const now = performance.now();
    let dy = e.clientY - drag.y;
    // Dragging up meets resistance; down follows the finger.
    if (dy < 0) dy = -Math.sqrt(-dy) * 2.5;
    drag.v = (e.clientY - drag.last) / Math.max(1, now - drag.t);
    drag.last = e.clientY; drag.t = now; drag.dy = dy;
    drag.sheet.style.transform = `translate(-50%, ${dy}px)`;
    const scrim = document.querySelector(".scrim");
    if (scrim) scrim.style.opacity = String(Math.max(0, 1 - Math.max(0, dy) / 400));
  });
  const end = (e) => {
    if (!drag || drag.id !== e.pointerId) return;
    const { sheet, dy = 0, v } = drag;
    drag = null;
    sheet.style.transition = "";
    const scrim = document.querySelector(".scrim");
    if (scrim) scrim.style.opacity = "";
    const close = dy > 110 || (v > 0.55 && dy > 20);
    // Let the stylesheet animate from where the finger left it.
    requestAnimationFrame(() => {
      sheet.style.transform = "";
      if (close && scrim) scrim.click();
    });
  };
  document.addEventListener("pointerup", end);
  document.addEventListener("pointercancel", end);
}

// ---------------------------------------------------------------- waiting --
// Everything the user waits for shows progress:
//   bar      a hairline at the top that eases toward the end while requests
//            are open, then completes, glows and fades
//   capsule  says what is being computed, with a progress ring and a timer;
//            afterwards it shows the result (on a phone it then goes away)
//   button   the pressed button fills from left to right
//   card     a scanning light passes over the card that is working
// Progress cannot be known, so it approaches the end along 1 - e^(-t/τ) and
// a damped spring smooths whatever the target does.

const work = { tasks: new Map(), nextId: 1, net: 0, pressed: null, pressedAt: 0 };

function waiting() {
  // Remember what was pressed: work that starts right after belongs to it.
  document.addEventListener("click", (e) => {
    const el = e.target.closest && e.target.closest("button, [data-demo]");
    if (el) { work.pressed = el; work.pressedAt = performance.now(); }
  }, true);

  // The bar.
  const bar = document.createElement("div");
  bar.className = "fx-bar";
  bar.setAttribute("aria-hidden", "true");
  bar.innerHTML = '<i class="fx-bar-fill"><b class="fx-bar-head"></b></i>';
  document.body.append(bar);
  const fill = bar.firstChild;
  const p = new Spring(0, 90, 19);
  let started = 0, finishing = false;
  const barItem = {
    step(dt) {
      const busy = work.net > 0 || work.tasks.size > 0;
      if (busy) {
        const t = (performance.now() - started) / 1000;
        p.target = Math.max(p.target, 0.08 + 0.86 * (1 - Math.exp(-t / 1.8)));
      }
      const moving = p.step(dt);
      fill.style.transform = `scaleX(${Math.max(0, Math.min(1, p.value))})`;
      if (!busy && !finishing && p.target >= 1 && p.value > 0.995) {
        finishing = true;
        bar.classList.remove("on");
        bar.classList.add("done");
        setTimeout(() => {
          finishing = false;
          if (work.net > 0 || work.tasks.size > 0) return;
          bar.classList.remove("done");
          p.snap(0);
          fill.style.transform = "scaleX(0)";
        }, 650);
      }
      return busy || moving;
    },
  };
  const barStart = () => {
    if (!bar.classList.contains("on")) {
      started = performance.now();
      finishing = false;
      bar.classList.remove("done");
      p.snap(0);
      p.target = 0.08;
      bar.classList.add("on");
    }
    animateSprings(barItem);
  };
  const barEnd = () => {
    if (work.net > 0 || work.tasks.size > 0) return;
    p.target = 1;
    animateSprings(barItem);
  };

  // The capsule.
  const cap = document.createElement("div");
  cap.className = "fx-island";
  cap.setAttribute("aria-hidden", "true");
  cap.innerHTML =
    '<span class="fx-island-in">' +
    '<svg class="fx-ring" viewBox="0 0 24 24"><circle class="track" cx="12" cy="12" r="9"/><circle class="arc" cx="12" cy="12" r="9"/><path class="tick" d="M7.5 12.4l3 3 6-6.6"/><path class="cross" d="M8.5 8.5l7 7M15.5 8.5l-7 7"/></svg>' +
    '<span class="fx-island-text"></span><span class="fx-island-time"></span></span>';
  document.body.append(cap);
  const inner = cap.firstChild;
  const ring = cap.querySelector(".arc");
  const text = cap.querySelector(".fx-island-text");
  const time = cap.querySelector(".fx-island-time");
  const RING = 2 * Math.PI * 9;
  ring.style.strokeDasharray = `${RING}`;
  const width = new Spring(0, 260, 24);
  const prog = new Spring(0, 120, 20);
  let hideTimer = 0, current = null;
  const setText = (value) => {
    if (text.textContent === value) return;
    const m = M();
    text.textContent = value;
    if (m && m.animate && !reduced()) m.animate(text, { opacity: [0, 1], filter: ["blur(6px)", "blur(0px)"], y: [6, 0] }, { duration: 0.35, ease: expoOut });
  };
  const capItem = {
    step(dt) {
      if (current) {
        const t = (performance.now() - current.start) / 1000;
        prog.target = 0.06 + 0.88 * (1 - Math.exp(-t / 2.2));
        time.textContent = t < 10 ? `${t.toFixed(1)} s` : `${Math.round(t)} s`;
      }
      const a = prog.step(dt);
      ring.style.strokeDashoffset = String(RING * (1 - Math.max(0, Math.min(1, prog.value))));
      width.target = Math.ceil(inner.scrollWidth);
      const b = width.step(dt);
      cap.style.width = `${Math.max(0, width.value)}px`;
      return Boolean(current) || a || b;
    },
  };

  const findTarget = () => {
    const el = performance.now() - work.pressedAt < 400 ? work.pressed : null;
    return el && el.isConnected ? el : null;
  };

  // A pressed button fills; its card is scanned.
  const decorate = (task) => {
    const el = task.el;
    if (!el) return;
    const btn = el.matches("button") ? el : null;
    if (btn && !btn.classList.contains("tab") && !btn.classList.contains("side-item")) {
      let line = btn.querySelector(":scope > .btn-progress");
      if (!line) { line = document.createElement("i"); line.className = "btn-progress"; line.setAttribute("aria-hidden", "true"); btn.append(line); }
      const s = new Spring(0, 110, 20);
      task.btn = { line, s, step(dt) {
        if (task.open) s.target = 0.1 + 0.85 * (1 - Math.exp(-((performance.now() - task.start) / 1000) / 1.6));
        const moving = s.step(dt);
        line.style.transform = `scaleX(${Math.max(0, Math.min(1, s.value))})`;
        return task.open || moving;
      } };
      line.classList.remove("done");
      line.classList.add("on");
      animateSprings(task.btn);
    }
    const card = el.closest(".card, .demo, .wallet-card, .stat");
    if (card) {
      let scan = card.querySelector(":scope > .fx-scan");
      if (!scan) { scan = document.createElement("i"); scan.className = "fx-scan"; scan.setAttribute("aria-hidden", "true"); card.append(scan); }
      card.dataset.working = String((Number(card.dataset.working) || 0) + 1);
      task.card = card;
    }
  };
  const undecorate = (task, ok) => {
    if (task.btn) {
      task.btn.s.target = 1;
      animateSprings(task.btn);
      const line = task.btn.line;
      line.classList.toggle("bad", !ok);
      setTimeout(() => { line.classList.remove("on"); line.classList.add("done"); }, 380);
      setTimeout(() => { line.classList.remove("done", "bad"); line.style.transform = "scaleX(0)"; }, 1000);
    }
    if (task.card) {
      const n = (Number(task.card.dataset.working) || 1) - 1;
      if (n > 0) task.card.dataset.working = String(n);
      else delete task.card.dataset.working;
    }
  };

  const show = (task) => {
    current = task;
    clearTimeout(hideTimer);
    cap.classList.remove("ok", "bad", "idle");
    cap.classList.add("on", "working");
    setText(task.label);
    prog.snap(Math.min(prog.value, 0.1));
    if (!width.value) { width.snap(0); }
    animateSprings(capItem);
  };

  window.pqFx.workBegin = (label) => {
    const id = work.nextId++;
    const task = { id, label, start: performance.now(), el: findTarget(), open: true };
    work.tasks.set(id, task);
    decorate(task);
    show(task);
    barStart();
    return id;
  };
  window.pqFx.workEnd = (id, summary, ok, generic) => {
    const task = work.tasks.get(id);
    if (!task) return;
    task.open = false;
    work.tasks.delete(id);
    undecorate(task, ok);
    barEnd();
    // Another task still running takes the capsule back.
    const rest = Array.from(work.tasks.values());
    if (rest.length) { show(rest[rest.length - 1]); return; }
    current = null;
    prog.target = 1;
    cap.classList.remove("working");
    cap.classList.add(ok ? "ok" : "bad");
    const ms = Math.round(performance.now() - task.start);
    time.textContent = ms < 1000 ? `${ms} ms` : `${(ms / 1000).toFixed(1)} s`;
    setText(summary);
    animateSprings(capItem);
    const m = M();
    if (m && m.animate && !reduced()) m.animate(cap, { scale: [1, 1.06, 1] }, { duration: 0.45, ease: [0.34, 1.56, 0.64, 1] });
    hideTimer = setTimeout(() => {
      cap.classList.remove("ok", "bad");
      // A plain "Done" has nothing to keep showing.
      if (generic) cap.classList.remove("on");
      cap.classList.add("idle");
      time.textContent = "";
      animateSprings(capItem);
    }, 2600);
  };
  window.pqFx.net = (delta) => {
    work.net = Math.max(0, work.net + delta);
    if (delta > 0) barStart(); else barEnd();
  };
}

/** Embedded documents are as tall as their content. */
function fitFrame(frame) {
  if (frame._fit) { frame._fit.disconnect(); frame._fit = null; }
  let doc = null;
  try { doc = frame.contentDocument; } catch (_) { return; }
  const main = doc && doc.querySelector("main");
  if (!main || !doc.documentElement.hasAttribute("data-embed")) return;
  const fit = () => {
    const h = Math.ceil(main.getBoundingClientRect().height);
    if (h < 80) return;
    frame.style.height = `${h + 2}px`;
    frame.style.minHeight = "0";
    doc.documentElement.style.overflowY = "hidden";
  };
  fit();
  // The frame's own width changes too (menu layout, window): Safari may then
  // leave the newly exposed strip unpainted unless the document lays out again.
  if ("ResizeObserver" in window) {
    frame._fit = new ResizeObserver(() => { doc.documentElement.style.width = `${frame.clientWidth}px`; fit(); });
    frame._fit.observe(main);
    frame._fit.observe(frame);
  }
}
function watchFrames() {
  const hook = (frame) => {
    if (frame._hooked) return;
    frame._hooked = true;
    frame.addEventListener("load", () => fitFrame(frame));
    fitFrame(frame);
  };
  document.querySelectorAll("iframe[data-fit]").forEach(hook);
  new MutationObserver(() => document.querySelectorAll("iframe[data-fit]").forEach(hook))
    .observe(document.body, { childList: true, subtree: true });
}

/** Copy text; works on plain-HTTP pages too, where navigator.clipboard is absent. */
async function copy(text) {
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text);
      return true;
    }
  } catch (_) { /* fall back */ }
  // The text may be a mnemonic: the helper goes away whatever happens.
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

function setTheme() {
  if (state.ambientTheme) state.ambientTheme();
  if (three && three.recolor) three.recolor();
}

function boot() {
  state.ambient = ambient(document.getElementById("ambient"));
  pressFeedback();
  sheen();
  tilt();
  magnetic();
  cursorLight();
  tabHop();
  largeTitle();
  sheetDrag();
  waiting();
  watchFrames();
  window.addEventListener("resize", () => moveIndicators(false));
  // Follow the active item wherever the app moves it.
  new MutationObserver(() => moveIndicators(true)).observe(document.body, {
    attributes: true, attributeFilter: ["aria-current", "aria-checked"], subtree: true,
  });
  new MutationObserver(setTheme).observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
  // The splash: the mark draws in, then the app shows.
  const splash = document.getElementById("splash");
  if (splash) {
    const m = M();
    const gone = () => splash.remove();
    if (reduced() || !m || !m.animate) gone();
    else m.animate(splash, { opacity: [1, 0], filter: ["blur(0px)", "blur(10px)"] }, { duration: 0.6, delay: 0.35, ease: expoInOut }).then(gone, gone);
  }
}

window.pqFx = {
  stage, play, page, enter, burst, scramble, copy, countUp,
  theme: setTheme, indicators: moveIndicators, state, SPRING, expoInOut,
};
boot();
window.dispatchEvent(new Event("pqfx-ready"));
