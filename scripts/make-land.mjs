// Writes apps/shared/land.js from Natural Earth (public domain, https://www.naturalearthdata.com):
//   node scripts/make-land.mjs ne_50m_land.geojson ne_110m_admin_0_boundary_lines_land.geojson
// Files: https://github.com/nvkelso/natural-earth-vector/tree/master/geojson
import { readFileSync, writeFileSync } from 'node:fs';

const TOLERANCE = 0.12;
const SMALLEST = 0.35;

/** Douglas-Peucker: drops points closer than the tolerance to the line without them. */
function simplify(points) {
  if (points.length < 3) return points;
  const [ax, ay] = points[0];
  const [bx, by] = points.at(-1);
  const length = Math.hypot(bx - ax, by - ay);
  let far = 0;
  let at = 0;
  for (let i = 1; i < points.length - 1; i++) {
    const [x, y] = points[i];
    const distance = length ? Math.abs((by - ay) * x - (bx - ax) * y + bx * ay - by * ax) / length : Math.hypot(x - ax, y - ay);
    if (distance > far) { far = distance; at = i; }
  }
  if (far <= TOLERANCE) return [points[0], points.at(-1)];
  return [...simplify(points.slice(0, at + 1)).slice(0, -1), ...simplify(points.slice(at))];
}
const size = (points) => { const xs = points.map((p) => p[0]); const ys = points.map((p) => p[1]); return Math.max(Math.max(...xs) - Math.min(...xs), Math.max(...ys) - Math.min(...ys)); };
/** Tenths of a degree, each point relative to the one before. */
const pack = (points) => { let px = 0; let py = 0; return points.flatMap(([lon, lat]) => { const x = Math.round(lon * 10); const y = Math.round(lat * 10); const out = [x - px, y - py]; px = x; py = y; return out; }); };
const features = (file) => JSON.parse(readFileSync(file, 'utf8')).features.map((feature) => feature.geometry).filter(Boolean);

const rings = features(process.argv[2]).flatMap((g) => (g.type === 'Polygon' ? g.coordinates : g.coordinates.flat())).filter((ring) => size(ring) > SMALLEST).map((ring) => pack(simplify(ring))).filter((ring) => ring.length >= 8);
const lines = features(process.argv[3]).flatMap((g) => (g.type === 'LineString' ? [g.coordinates] : g.coordinates)).map((line) => pack(simplify(line)));
const text = `// Land and borders from Natural Earth (public domain), made by scripts/make-land.mjs.\n// Longitude and latitude in tenths of a degree, each point relative to the one before.\nexport const LAND = ${JSON.stringify(rings)};\nexport const BORDERS = ${JSON.stringify(lines)};\n`;
writeFileSync(new URL('../apps/shared/land.js', import.meta.url), text);
console.log(`apps/shared/land.js: ${rings.length} coastlines, ${lines.length} borders, ${text.length} bytes`);
