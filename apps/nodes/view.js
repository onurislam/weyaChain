// What the list of nodes says, without the page: tested in tests/web/nodes.test.js.
import { formatDuration, formatNumber } from '../shared/format.js';

export const placeName = (place) => (place ? [place.city, place.country ?? place.code].filter(Boolean).join(', ') : 'Unknown place');

/** The rows of the list: this node first, then the others in the order of their connection. */
export function rows(view) {
  // Heights are what the nodes claim; one too large for a number must not stop the page.
  const [self, ...nodes] = [view.self, ...view.nodes].map((node) => ({ ...node, height: Number(node.height) }));
  const best = Math.max(self.height, ...nodes.map((node) => node.height));
  const progress = ({ height, sync }) => (sync ? { late: true, text: `Catching up: block ${formatNumber(sync.height)} of ${formatNumber(sync.target)}` } : height >= best ? { late: false, text: 'up to date' } : { late: true, text: `${formatNumber(best - height)} ${best - height === 1 ? 'block' : 'blocks'} behind` });
  const row = (node, own) => ({
    own, place: node.place, code: node.place?.code ?? '', country: node.place?.country ?? '', name: placeName(node.place),
    height: `Block ${formatNumber(node.height)}`, progress: progress(node), version: node.version ? `Version ${node.version}` : 'Unknown version',
    link: own ? 'You are looking through this one' : `${node.inbound ? 'Connected to us' : 'We connected'} ${formatDuration(node.connected_secs).split(' ').slice(0, 2).join(' ')} ago`,
  });
  return [row(self, true), ...nodes.map((node) => row(node, false))];
}

export function summary(list) {
  const countries = new Set(list.map((row) => row.code).filter(Boolean)).size;
  const late = list.filter((row) => row.progress.late).length;
  const parts = [`${formatNumber(list.length)} ${list.length === 1 ? 'node' : 'nodes'}`];
  if (countries) parts.push(`in ${countries} ${countries === 1 ? 'country' : 'countries'}`);
  return `${parts.join(' ')}, ${late ? `${late} behind` : list.length === 1 ? 'up to date' : 'all up to date'}`;
}

/** Countries for the filter, with their number of nodes. */
export function countries(list) {
  const found = new Map();
  for (const { code, country } of list) { const known = found.get(code) ?? { code, country: country || code || 'Unknown place', count: 0 }; known.count++; found.set(code, known); }
  return [...found.values()].sort((a, b) => a.country.localeCompare(b.country));
}

/** A place on the globe in this country, if one of its nodes has one. Nodes at home have none. */
export const placeIn = (list, code) => list.find((row) => row.code === code && row.place.lat !== null)?.place ?? null;

export function minersText(miners = []) {
  if (!miners.length) return 'Nobody mines in a browser right now.';
  const total = miners.reduce((sum, item) => sum + item.count, 0);
  const named = miners.map((item) => `${item.country ?? item.code ?? 'unknown'} ${formatNumber(item.count)}`).join(', ');
  return `${formatNumber(total)} mining in a browser: ${named}.`;
}
