// The geometry of the globe, without drawing. A view is the place in the middle: { lat, lon }.
const RAD = Math.PI / 180;

/** Seen from far away: x to the right, y up, z towards the viewer, all in earth radii. */
export function project({ lat, lon }, view, height = 1) {
  const phi = lat * RAD;
  const phi0 = view.lat * RAD;
  const turn = (lon - view.lon) * RAD;
  const flat = Math.cos(phi) * Math.cos(turn);
  return {
    x: height * Math.cos(phi) * Math.sin(turn),
    y: height * (Math.cos(phi0) * Math.sin(phi) - Math.sin(phi0) * flat),
    z: height * (Math.sin(phi0) * Math.sin(phi) + Math.cos(phi0) * flat),
  };
}

/** Whether the earth does not hide a projected point. */
export const isVisible = ({ x, y, z }) => z > 0 || x * x + y * y > 1;

const vector = ({ lat, lon }) => [Math.cos(lat * RAD) * Math.cos(lon * RAD), Math.cos(lat * RAD) * Math.sin(lon * RAD), Math.sin(lat * RAD)];
const place = ([x, y, z]) => ({ lat: Math.asin(Math.max(-1, Math.min(1, z))) / RAD, lon: Math.atan2(y, x) / RAD });

/** The angle between two places in degrees. */
export function angleBetween(a, b) {
  const [u, v] = [vector(a), vector(b)];
  return Math.acos(Math.max(-1, Math.min(1, u[0] * v[0] + u[1] * v[1] + u[2] * v[2]))) / RAD;
}

/** Points of the shortest way from a to b, rising between them: the farther, the higher. */
export function arc(a, b, steps = 48) {
  const angle = angleBetween(a, b) * RAD;
  const rise = 0.04 + 0.32 * (angle / Math.PI);
  const [u, v] = [vector(a), vector(b)];
  return Array.from({ length: steps + 1 }, (_, i) => {
    const t = i / steps;
    // Opposite places have no single shortest way; any will do.
    const [p, q] = Math.sin(angle) < 1e-6 ? [1 - t, t] : [Math.sin((1 - t) * angle) / Math.sin(angle), Math.sin(t * angle) / Math.sin(angle)];
    return { ...place([0, 1, 2].map((k) => u[k] * p + v[k] * q)), height: 1 + rise * Math.sin(Math.PI * t) };
  });
}

/** Points of a circle around a place, `radius` in degrees. */
export function circle({ lat, lon }, radius, steps = 48) {
  const [phi, r] = [lat * RAD, radius * RAD];
  return Array.from({ length: steps + 1 }, (_, i) => {
    const bearing = (2 * Math.PI * i) / steps;
    const phi2 = Math.asin(Math.sin(phi) * Math.cos(r) + Math.cos(phi) * Math.sin(r) * Math.cos(bearing));
    return { lat: phi2 / RAD, lon: lon + Math.atan2(Math.sin(bearing) * Math.sin(r) * Math.cos(phi), Math.cos(r) - Math.sin(phi) * Math.sin(phi2)) / RAD };
  });
}

/** Where the sun is overhead, within about four degrees: enough to show day and night. */
export function sunPlace(date) {
  const day = (Date.UTC(date.getUTCFullYear(), date.getUTCMonth(), date.getUTCDate()) - Date.UTC(date.getUTCFullYear(), 0, 1)) / 86_400_000;
  const hours = date.getUTCHours() + date.getUTCMinutes() / 60;
  return { lat: -23.44 * Math.cos((2 * Math.PI * (day + 10)) / 365.25), lon: (12 - hours) * 15 };
}

/** Nodes with a known position, one entry per position. */
export function clusters(nodes) {
  const found = new Map();
  for (const node of nodes) {
    if (node.place?.lat === null || node.place?.lat === undefined || node.place.lon === null) continue;
    const key = `${node.place.lat}/${node.place.lon}`;
    const known = found.get(key);
    if (known) known.count++; else found.set(key, { ...node.place, count: 1 });
  }
  return [...found.values()];
}

/** The shortest turn from one longitude to another, in degrees. */
export const turnTo = (from, to) => ((((to - from) % 360) + 540) % 360) - 180;
