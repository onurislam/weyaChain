import assert from 'node:assert/strict';
import test from 'node:test';
import { countries, minersText, placeName, rows, summary } from '../../apps/nodes/view.js';

const place = (city, country, code) => ({ city, country, code, lat: 1, lon: 2 });
const view = {
  self: { place: place('Frankfurt am Main', 'Germany', 'DE'), height: 10, version: '0.1.0' },
  nodes: [
    { place: place('Istanbul', 'Türkiye', 'TR'), height: 12, version: '0.1.0', inbound: true, connected_secs: 7500 },
    { place: null, height: 11, version: null, inbound: false, connected_secs: 5 },
  ],
};

test('rows say where a node is and how far behind the best one', () => {
  const list = rows(view);
  assert.deepEqual(list.map((row) => row.name), ['Frankfurt am Main, Germany', 'Istanbul, Türkiye', 'Unknown place']);
  assert.deepEqual(list.map((row) => row.progress.text), ['2 blocks behind', 'up to date', '1 block behind']);
  assert.deepEqual(list.map((row) => row.link), ['You are looking through this one', 'Connected to us 2 h ago', 'We connected 5 s ago']);
  assert.equal(list[2].version, 'Unknown version');
});

test('totals and countries count this node too', () => {
  const list = rows(view);
  assert.equal(summary(list), '3 nodes in 2 countries, 2 behind');
  assert.equal(summary(rows({ self: view.self, nodes: [] })), '1 node in 1 country, up to date');
  assert.deepEqual(countries(list).map((item) => [item.code, item.count]), [['DE', 1], ['TR', 1], ['', 1]]);
});

test('missing names do not leave gaps', () => {
  assert.equal(placeName({ city: null, country: 'Brazil', code: 'BR' }), 'Brazil');
  assert.equal(placeName({ city: null, country: null, code: 'BR' }), 'BR');
  assert.equal(minersText([]), 'Nobody mines in a browser right now.');
  assert.equal(minersText([{ code: 'TR', country: 'Türkiye', count: 3 }, { code: null, country: null, count: 1 }]), '4 mining in a browser: Türkiye 3, unknown 1.');
});

test('a false height of any size does not stop the page', () => {
  const list = rows({ self: view.self, nodes: [{ ...view.nodes[0], height: 18446744073709551615n }] });
  assert.equal(list.length, 2);
  assert.equal(list[1].progress.text, 'up to date');
});
