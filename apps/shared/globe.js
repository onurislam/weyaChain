// The earth with the network on it. A shader draws the globe, lit by the real position of the
// sun; a second canvas on top draws nodes, connections and new blocks. The pages say the same in
// text, so both canvases are hidden from screen readers.
import { arc, circle, clusters, isVisible, project, sunPlace, turnTo } from './globe-math.js';
import { BORDERS, LAND } from './land.js';

const LAMP = '255, 184, 56';
const WIRE = '106, 203, 245';
const FRAME = 1000 / 30;
/** Without a graphics card a picture takes long and would slow the miner down. */
const SLOW_FRAME = 1000 / 3;
const PULSE = 3200;
const TURN_PER_SECOND = 2.2;

const VERTEX = 'attribute vec2 at; void main() { gl_Position = vec4(at, 0.0, 1.0); }';
const FRAGMENT = `
precision highp float;
uniform vec2 center; uniform float radius; uniform vec2 view; uniform vec2 sun; uniform sampler2D map;
const float PI = 3.14159265;
vec2 uvOf(vec2 lonLat) { return vec2(lonLat.x / (2.0 * PI) + 0.5, 0.5 - lonLat.y / PI); }
vec3 vectorOf(vec2 p) { return vec3(cos(p.y) * cos(p.x), cos(p.y) * sin(p.x), sin(p.y)); }
void main() {
  vec2 p = (gl_FragCoord.xy - center) / radius;
  float d = length(p);
  vec3 sunAt = vectorOf(sun);
  // Which side of the rim the sun lights.
  float s = sin(view.y), c = cos(view.y);
  float turn = sun.x - view.x;
  vec2 sunSide = vec2(cos(sun.y) * sin(turn), c * sin(sun.y) - s * cos(sun.y) * cos(turn));
  float rimLight = 0.35 + 0.65 * smoothstep(-0.5, 0.9, dot(p / max(d, 0.001), sunSide));
  float pixel = 1.5 / radius;
  // The air around the earth, gone before the edge of the picture.
  float out_ = max(d - 1.0, 0.0);
  float haze = (exp(-out_ * 15.0) * 0.6 + exp(-out_ * 5.0) * 0.12) * (1.0 - smoothstep(0.0, 0.19, out_)) * rimLight;
  vec4 air = vec4(vec3(0.27, 0.62, 0.85) * haze, haze);
  if (d > 1.0 + pixel) { gl_FragColor = air; return; }
  float z = sqrt(max(0.0, 1.0 - d * d));
  float lat = asin(clamp(p.y * c + z * s, -1.0, 1.0));
  float lon = view.x + atan(p.x, z * c - p.y * s);
  lon = mod(lon + PI, 2.0 * PI) - PI;
  vec2 uv = uvOf(vec2(lon, lat));
  vec2 texel = texture2D(map, uv).rg;
  float land = smoothstep(0.35, 0.65, texel.r);
  // The coast: how much the surroundings differ from this point.
  float around = 0.0;
  vec2 step_ = vec2(0.0026 / max(cos(lat), 0.2), 0.0052);
  for (int i = 0; i < 8; i++) { float w = float(i) * PI / 4.0; around += texture2D(map, uv + vec2(cos(w), sin(w)) * step_).r; }
  around /= 8.0;
  float shelf = (1.0 - land) * smoothstep(0.0, 0.7, around);
  float shore = land * smoothstep(0.0, 0.6, 1.0 - around);
  float light = dot(vectorOf(vec2(lon, lat)), sunAt);
  float day = smoothstep(-0.14, 0.32, light);
  vec3 sea = mix(vec3(0.020, 0.088, 0.138), vec3(0.035, 0.225, 0.345), day);
  sea += shelf * mix(vec3(0.02, 0.09, 0.13), vec3(0.05, 0.22, 0.28), day);
  vec3 ground = mix(vec3(0.088, 0.195, 0.240), vec3(0.350, 0.520, 0.490), day);
  ground += shore * mix(vec3(0.07, 0.16, 0.20), vec3(0.16, 0.20, 0.16), day);
  ground -= texel.g * mix(vec3(0.030, 0.055, 0.065), vec3(0.10, 0.13, 0.12), day) * 0.8;
  vec3 color = mix(sea, ground, land);
  // A band of evening light between day and night.
  color += vec3(0.28, 0.12, 0.02) * exp(-pow((light - 0.03) * 9.0, 2.0)) * (0.20 + 0.35 * land);
  // Lines every 15 degrees.
  vec2 grid = abs(fract(vec2(lon, lat) * 12.0 / PI) - 0.5);
  float width = 0.018 / max(z, 0.25);
  float line = max(smoothstep(0.5 - width / max(cos(lat), 0.15), 0.5, grid.x), smoothstep(0.5 - width, 0.5, grid.y));
  color += line * vec3(0.05, 0.10, 0.13) * (0.25 + 0.5 * day) * (1.0 - 0.6 * land);
  // The sun on the water.
  vec3 toSun = vec3(sunSide, s * sin(sun.y) + c * cos(sun.y) * cos(turn));
  vec3 normal = vec3(p, z);
  float glint = pow(max(0.0, dot(reflect(-toSun, normal), vec3(0.0, 0.0, 1.0))), 22.0);
  color += (1.0 - land) * glint * vec3(0.45, 0.50, 0.42) * 0.55;
  float rim = pow(1.0 - z, 3.2);
  color = color * (0.55 + 0.45 * z) + vec3(0.22, 0.56, 0.80) * rim * 0.95 * rimLight;
  float edge = 1.0 - smoothstep(1.0 - pixel, 1.0 + pixel, d);
  gl_FragColor = mix(air, vec4(color, 1.0), edge);
}`;

function unpack(line, visit) {
  let x = 0;
  let y = 0;
  for (let i = 0; i < line.length; i += 2) { x += line[i]; y += line[i + 1]; visit(x / 10, y / 10, i === 0); }
}

/** Land in red, borders in green, as a flat map. */
function drawMap() {
  const map = document.createElement('canvas');
  map.width = 2048;
  map.height = 1024;
  const pen = map.getContext('2d');
  const trace = (line) => unpack(line, (lon, lat, first) => { const x = ((lon + 180) / 360) * map.width; const y = ((90 - lat) / 180) * map.height; if (first) pen.moveTo(x, y); else pen.lineTo(x, y); });
  pen.fillStyle = '#000';
  pen.fillRect(0, 0, map.width, map.height);
  pen.globalCompositeOperation = 'lighter';
  pen.fillStyle = '#f00';
  pen.beginPath();
  LAND.forEach(trace);
  pen.fill('evenodd');
  pen.strokeStyle = '#0f0';
  pen.lineWidth = 1.4;
  pen.beginPath();
  BORDERS.forEach(trace);
  pen.stroke();
  return map;
}

/** Prepares the shader, or returns null where WebGL is missing. */
function createEarth(canvas) {
  const gl = canvas.getContext('webgl', { alpha: true, antialias: false, powerPreference: 'low-power' });
  if (!gl) return null;
  const program = gl.createProgram();
  for (const [type, source] of [[gl.VERTEX_SHADER, VERTEX], [gl.FRAGMENT_SHADER, FRAGMENT]]) {
    const shader = gl.createShader(type);
    gl.shaderSource(shader, source);
    gl.compileShader(shader);
    if (!gl.getShaderParameter(shader, gl.COMPILE_STATUS)) { console.warn(gl.getShaderInfoLog(shader)); return null; }
    gl.attachShader(program, shader);
  }
  gl.linkProgram(program);
  gl.useProgram(program);
  gl.bindBuffer(gl.ARRAY_BUFFER, gl.createBuffer());
  gl.bufferData(gl.ARRAY_BUFFER, new Float32Array([-1, -1, 3, -1, -1, 3]), gl.STATIC_DRAW);
  gl.enableVertexAttribArray(0);
  gl.bindAttribLocation(program, 0, 'at');
  gl.vertexAttribPointer(gl.getAttribLocation(program, 'at'), 2, gl.FLOAT, false, 0, 0);
  gl.bindTexture(gl.TEXTURE_2D, gl.createTexture());
  gl.texImage2D(gl.TEXTURE_2D, 0, gl.RGBA, gl.RGBA, gl.UNSIGNED_BYTE, drawMap());
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_S, gl.REPEAT);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_WRAP_T, gl.CLAMP_TO_EDGE);
  gl.texParameteri(gl.TEXTURE_2D, gl.TEXTURE_MIN_FILTER, gl.LINEAR);
  const at = Object.fromEntries(['center', 'radius', 'view', 'sun'].map((name) => [name, gl.getUniformLocation(program, name)]));
  const rad = Math.PI / 180;
  return ({ x, y, r }, view, sun) => {
    gl.viewport(0, 0, canvas.width, canvas.height);
    gl.uniform2f(at.center, x, canvas.height - y);
    gl.uniform1f(at.radius, r);
    gl.uniform2f(at.view, view.lon * rad, view.lat * rad);
    gl.uniform2f(at.sun, sun.lon * rad, sun.lat * rad);
    gl.drawArrays(gl.TRIANGLES, 0, 3);
  };
}

/** The globe without WebGL: outlines only. */
function drawOutlines(pen, { x, y, r }, view) {
  pen.fillStyle = '#082230';
  pen.beginPath();
  pen.arc(x, y, r, 0, 2 * Math.PI);
  pen.fill();
  pen.strokeStyle = '#4d7f8e';
  pen.lineWidth = r / 400;
  pen.beginPath();
  for (const line of LAND) {
    let joined = false;
    unpack(line, (lon, lat) => { const p = project({ lat, lon }, view); if (p.z <= 0) { joined = false; return; } if (joined) pen.lineTo(x + p.x * r, y - p.y * r); else pen.moveTo(x + p.x * r, y - p.y * r); joined = true; });
  }
  pen.stroke();
}

/**
 * Puts a globe into `host`. `frame(width, height)` gives its middle and radius in CSS pixels.
 * With `interactive` it can be turned by dragging, with `labels` cities have names.
 */
export function createGlobe(host, { frame, interactive = false, labels = false }) {
  const canvases = [0, 1].map(() => { const canvas = document.createElement('canvas'); canvas.setAttribute('aria-hidden', 'true'); host.append(canvas); return canvas; });
  const [below, above] = canvases;
  let drawEarth = createEarth(below);
  const pen = above.getContext('2d');
  const still = matchMedia('(prefers-reduced-motion: reduce)');
  let view = { lat: 24, lon: 10 };
  let target = null;
  let spinning = true;
  let own = null;
  /** Whether the globe has been turned to where it starts. */
  let placed = false;
  let points = [];
  let arcs = [];
  let pulses = [];
  let scale = 1;
  let box = { x: 0, y: 0, r: 1 };
  let last = 0;
  let queued = 0;
  let onScreen = true;
  let frameTime = FRAME;
  let late = 0;

  const at = (p) => [box.x + p.x * box.r, box.y - p.y * box.r];

  function stroke(line, style) {
    pen.beginPath();
    let joined = false;
    for (const spot of line) {
      const p = project(spot, view, spot.height ?? 1);
      if (!isVisible(p)) { joined = false; continue; }
      if (joined) pen.lineTo(...at(p)); else pen.moveTo(...at(p));
      joined = true;
    }
    Object.assign(pen, style);
    pen.stroke();
  }

  function drawPoint(spot, isOwn) {
    const p = project(spot, view);
    if (p.z <= 0.02) return null;
    const [x, y] = at(p);
    const size = scale * (isOwn ? 5 : 3.4 + 1.6 * Math.log2(spot.count)) * Math.min(1, 0.45 + p.z);
    const glow = pen.createRadialGradient(x, y, 0, x, y, size * 5);
    glow.addColorStop(0, `rgba(${LAMP}, .55)`);
    glow.addColorStop(1, `rgba(${LAMP}, 0)`);
    pen.fillStyle = glow;
    pen.beginPath();
    pen.arc(x, y, size * 5, 0, 2 * Math.PI);
    pen.fill();
    pen.fillStyle = isOwn ? '#fff' : `rgb(${LAMP})`;
    pen.beginPath();
    pen.arc(x, y, size, 0, 2 * Math.PI);
    pen.fill();
    if (isOwn) { pen.lineWidth = 2 * scale; pen.strokeStyle = `rgb(${LAMP})`; pen.beginPath(); pen.arc(x, y, size + 4 * scale, 0, 2 * Math.PI); pen.stroke(); }
    return { x, y, size, z: p.z };
  }

  function drawNames(drawn) {
    pen.font = `600 ${14 * scale}px 'Familjen Grotesk', system-ui, sans-serif`;
    pen.textBaseline = 'middle';
    const taken = [];
    for (const { spot, x, y, size } of drawn.filter((item) => item.z > 0.2).sort((a, b) => b.z - a.z)) {
      const text = (spot.city ?? spot.country ?? '') + (spot.count > 1 ? ` ×${spot.count}` : '');
      const width = pen.measureText(text).width;
      const left = x + size + 9 * scale;
      if (taken.some((t) => left < t.right && left + width > t.left && Math.abs(y - t.y) < 18 * scale)) continue;
      taken.push({ left, right: left + width, y });
      pen.lineWidth = 4 * scale;
      pen.lineJoin = 'round';
      pen.strokeStyle = 'rgba(4, 16, 24, .85)';
      pen.strokeText(text, left, y);
      pen.fillStyle = '#eef6f9';
      pen.fillText(text, left, y);
    }
  }

  function draw(now) {
    pen.clearRect(0, 0, above.width, above.height);
    if (drawEarth) drawEarth(box, view, sunPlace(new Date())); else drawOutlines(pen, box, view);
    for (const [index, line] of arcs.entries()) {
      stroke(line, { lineWidth: 1.6 * scale, strokeStyle: `rgba(${WIRE}, .55)`, lineCap: 'round' });
      if (still.matches) continue;
      // A light travels along each connection, in turn in both directions.
      const phase = (now / 4200 + index * 0.37) % 2;
      const head = Math.floor((phase < 1 ? phase : 2 - phase) * (line.length - 1));
      stroke(line.slice(Math.max(0, head - 3), head + 4), { lineWidth: 3 * scale, strokeStyle: `rgba(255, 236, 196, .95)`, lineCap: 'round' });
    }
    pulses = pulses.filter((pulse) => now - pulse.start < PULSE);
    for (const { spot, start } of pulses) {
      const age = (now - start) / PULSE;
      for (const delay of [0, 0.18]) if (age > delay) { const t = (age - delay) / (1 - delay); stroke(circle(spot, 1 + 26 * (1 - (1 - t) ** 2)), { lineWidth: (4 - 3 * t) * scale, strokeStyle: `rgba(${LAMP}, ${(1 - t) ** 1.4})` }); }
    }
    const drawn = [...points.map((spot) => ({ spot, ...drawPoint(spot, false) })), ...(own ? [{ spot: own, ...drawPoint(own, true) }] : [])].filter((item) => item.x !== undefined);
    if (labels) drawNames(drawn);
  }

  function step(now) {
    queued = 0;
    const waited = now - last;
    if (waited < frameTime - 4) { queue(); return; }
    last = now;
    if (frameTime === FRAME && waited < 1000) { late = waited > 85 ? late + 1 : 0; if (late > 20) frameTime = SLOW_FRAME; }
    const seconds = Math.min(waited, 200) / 1000;
    if (target) {
      const turn = turnTo(view.lon, target.lon);
      const tilt = target.lat - view.lat;
      const share = still.matches ? 1 : 1 - Math.exp(-seconds * 3.5);
      view = { lat: view.lat + tilt * share, lon: view.lon + turn * share };
      if (Math.abs(turn) + Math.abs(tilt) < 0.2) target = null;
    } else if (spinning && !still.matches) view = { ...view, lon: turnTo(0, view.lon + TURN_PER_SECOND * seconds) };
    draw(now);
    // Without motion the picture changes only when something happens.
    if (!still.matches || pulses.length || target) queue();
  }
  function queue() { if (!queued && !document.hidden && onScreen) queued = requestAnimationFrame(step); }

  function resize() {
    const { clientWidth: width, clientHeight: height } = host;
    if (!width || !height) return;
    scale = Math.min(devicePixelRatio || 1, 2);
    for (const canvas of canvases) { canvas.width = Math.round(width * scale); canvas.height = Math.round(height * scale); }
    const { x, y, r } = frame(width, height);
    box = { x: x * scale, y: y * scale, r: r * scale };
    draw(performance.now());
    queue();
  }
  new ResizeObserver(resize).observe(host);
  new IntersectionObserver(([entry]) => { onScreen = entry.isIntersecting; queue(); }).observe(host);
  document.addEventListener('visibilitychange', queue);
  still.addEventListener('change', queue);
  document.fonts?.ready.then(queue);
  below.addEventListener('webglcontextlost', (event) => event.preventDefault());
  below.addEventListener('webglcontextrestored', () => { drawEarth = createEarth(below); queue(); });

  if (interactive) {
    let from = null;
    above.classList.add('turnable');
    above.addEventListener('pointerdown', (event) => { from = { x: event.clientX, y: event.clientY, view }; target = null; spinning = false; placed = true; above.setPointerCapture(event.pointerId); });
    above.addEventListener('pointermove', (event) => {
      if (!from) return;
      const degrees = 57 / (box.r / scale);
      view = { lon: from.view.lon - (event.clientX - from.x) * degrees, lat: Math.max(-80, Math.min(80, from.view.lat + (event.clientY - from.y) * degrees)) };
      queue();
    });
    for (const type of ['pointerup', 'pointercancel']) above.addEventListener(type, () => { from = null; });
  }

  return {
    /** Takes an answer of `/network`. */
    show({ self, nodes }) {
      own = clusters([self])[0] ?? null;
      points = clusters(nodes).filter((spot) => !own || spot.lat !== own.lat || spot.lon !== own.lon);
      arcs = own ? points.map((spot) => arc(own, spot)) : [];
      const start = own ?? points[0];
      if (!placed && start) view = { lat: Math.max(-35, Math.min(35, start.lat * 0.6)), lon: start.lon };
      placed ||= Boolean(start);
      queue();
    },
    /** A ring that spreads from a place. */
    pulse(spot) { if (spot && spot.lat !== null) { pulses.push({ spot, start: performance.now() }); queue(); } },
    /** Turns the globe to a place and stops its own turning. */
    turnTo(spot) { if (spot && spot.lat !== null) { spinning = false; placed = true; target = { lat: Math.max(-60, Math.min(60, spot.lat)), lon: spot.lon }; queue(); } },
    /** For the tests in a browser. */
    get view() { return view; },
  };
}
