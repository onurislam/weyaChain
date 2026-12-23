// Builds elements. Text always goes in as text, so nothing from the network becomes HTML.
export const $ = (selector, root = document) => root.querySelector(selector);

export function el(tag, props = {}, ...children) {
  const node = document.createElement(tag);
  for (const [name, value] of Object.entries(props)) {
    if (value === undefined || value === null || value === false) continue;
    if (name.startsWith('on')) node.addEventListener(name.slice(2), value);
    else if (name === 'style') for (const [key, item] of Object.entries(value)) node.style.setProperty(key, item);
    else node.setAttribute(name, value === true ? '' : value);
  }
  node.append(...children.flat().filter((child) => child !== null && child !== undefined && child !== false));
  return node;
}

/** Changes the text only if it differs, so that screen readers do not repeat it. */
export function setText(node, text) { if (node.textContent !== String(text)) node.textContent = text; }

/** A button that copies `text`, with its result as text for everyone. */
export function copyButton(text, what) {
  const tip = el('span', { class: 'tip', role: 'status' });
  let timer;
  const button = el('button', { type: 'button', class: 'copy', 'aria-label': `Copy ${what}`, onclick: async () => {
    let done = true;
    try { await navigator.clipboard.writeText(text); } catch { done = false; }
    clearTimeout(timer);
    tip.textContent = done ? 'Copied' : 'Copy failed';
    timer = setTimeout(() => { tip.textContent = ''; }, 2000);
  } });
  return el('span', { class: 'copy-place' }, button, tip);
}

/** A time that keeps counting: `42 s ago`. */
export function ageOf(timestamp, format) {
  const node = el('time', { datetime: new Date(timestamp * 1000).toISOString(), title: new Date(timestamp * 1000).toLocaleString('en-GB') }, format(timestamp));
  const timer = setInterval(() => { if (!node.isConnected) clearInterval(timer); else setText(node, format(timestamp)); }, 1000);
  return node;
}
