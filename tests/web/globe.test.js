import assert from 'node:assert/strict';
import test from 'node:test';
import { angleBetween, arc, circle, clusters, isVisible, project, sunPlace, turnTo } from '../../apps/shared/globe-math.js';
import { LAND } from '../../apps/shared/land.js';

const near = (a, b, by = 1e-6) => assert.ok(Math.abs(a - b) <= by, `${a} is not ${b}`);
const ISTANBUL = { lat: 41.01, lon: 28.98 };
const SAO_PAULO = { lat: -23.56, lon: -46.64 };

test('the middle of the view is in the middle, east is right, north is up', () => {
  const middle = project(ISTANBUL, ISTANBUL);
  near(middle.x, 0); near(middle.y, 0); near(middle.z, 1);
  assert.ok(project({ lat: 41, lon: 40 }, ISTANBUL).x > 0);
  assert.ok(project({ lat: 60, lon: 28.98 }, ISTANBUL).y > 0);
  const behind = project({ lat: -41.01, lon: -151.02 }, ISTANBUL);
  near(behind.z, -1);
  assert.equal(isVisible(behind), false);
  assert.equal(isVisible({ x: 1.2, y: 0, z: -0.3 }), true, 'an arc rises over the edge');
});

test('an arc starts and ends at its places and rises between them', () => {
  const line = arc(ISTANBUL, SAO_PAULO);
  near(line[0].lat, ISTANBUL.lat); near(line[0].lon, ISTANBUL.lon); near(line[0].height, 1);
  near(line.at(-1).lat, SAO_PAULO.lat); near(line.at(-1).lon, SAO_PAULO.lon); near(line.at(-1).height, 1);
  near(angleBetween(line[0], line[24]), angleBetween(ISTANBUL, SAO_PAULO) / 2);
  assert.ok(line[24].height > 1.1);
  for (const pair of [[ISTANBUL, ISTANBUL], [{ lat: 0, lon: 0 }, { lat: 0, lon: 180 }]]) for (const { lat, lon, height } of arc(...pair)) assert.ok([lat, lon, height].every(Number.isFinite));
});

test('a circle keeps its distance', () => {
  for (const spot of circle(ISTANBUL, 20)) near(angleBetween(ISTANBUL, spot), 20);
});

test('nodes of one city are one point, and nodes without a place are none', () => {
  const place = { city: 'Istanbul', ...ISTANBUL };
  assert.deepEqual(clusters([{ place }, { place: null }, { place }, { place: { country: 'France', lat: null, lon: null } }, { place: { city: 'São Paulo', ...SAO_PAULO } }]), [{ ...place, count: 2 }, { city: 'São Paulo', ...SAO_PAULO, count: 1 }]);
});

test('the sun is over the right side of the earth', () => {
  const june = sunPlace(new Date('2026-06-21T12:00:00Z'));
  near(june.lat, 23.4, 0.2); near(june.lon, 0, 0.1);
  const december = sunPlace(new Date('2026-12-21T06:00:00Z'));
  near(december.lat, -23.4, 0.2); near(december.lon, 90, 0.1);
});

test('the globe turns the short way', () => {
  assert.equal(turnTo(170, -170), 20);
  assert.equal(turnTo(-170, 170), -20);
  assert.equal(turnTo(10, 40), 30);
});

test('the coastlines stay on the map', () => {
  for (const line of LAND) { let x = 0; let y = 0; for (let i = 0; i < line.length; i += 2) { x += line[i]; y += line[i + 1]; assert.ok(Math.abs(x) <= 1800 && Math.abs(y) <= 900); } }
});
