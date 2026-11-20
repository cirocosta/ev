// WebKit runs this source in the named client world. Only the fixed
// operation, document lease, element number and fill text are arguments.
const maxNodes = 2048;
const maxControls = 32;
const maxText = 1024;
const maxLabel = 80;
const hiddenText = 'script,style,template,noscript,textarea,option,[hidden],[aria-hidden=true]';

function bounded(value, limit) {
  return value.slice(0, limit).replace(/\s+/g, ' ').trim();
}

function visible(element) {
  if (!element || element.closest('[hidden],[aria-hidden=true]')) return false;
  const style = getComputedStyle(element);
  if (style.visibility !== 'visible') return false;
  if (element.checkVisibility && !element.checkVisibility({ opacityProperty: true })) return false;
  const rect = element.getBoundingClientRect();
  return rect.width > 0 && rect.height > 0 && rect.right > 0 && rect.bottom > 0 &&
    rect.left < window.innerWidth && rect.top < window.innerHeight;
}

function control(element) {
  if (element.disabled || !visible(element)) return null;
  if (element.tagName === 'BUTTON') return 'click';
  if (element.tagName === 'A' && ['ev-browser://review', 'ev-browser://review/details'].includes(element.getAttribute('href'))) return 'click';
  if (element.tagName === 'SELECT' && !element.multiple && element.options.length <= 16) return 'select';
  if (element.readOnly) return null;
  if (element.tagName === 'TEXTAREA') return 'fill';
  if (element.tagName === 'INPUT' && ['text', 'search', 'email', 'url', 'tel'].includes(element.type)) {
    return 'fill';
  }
  return null;
}

function label(element, kind) {
  const text = element.getAttribute('aria-label') ||
    element.labels?.[0]?.textContent ||
    (kind === 'click' ? element.textContent : element.getAttribute('placeholder')) ||
    (kind === 'click' ? 'Button' : kind === 'select' ? 'Options' : 'Text field');
  return bounded(text, maxLabel) ||
    (kind === 'click' ? 'Button' : kind === 'select' ? 'Options' : 'Text field');
}

function options(element) {
  return Array.from(element.options).filter(option => !option.disabled && !option.hidden &&
    !option.closest('optgroup[disabled],[hidden],[aria-hidden=true]'));
}

function optionLabel(option) {
  return bounded(option.label, maxLabel);
}

let state = globalThis.evObservedNodes;
if (!state || state.lease !== lease || state.document !== document) {
  state = { lease, document, ids: new WeakMap(), observed: new Map(), next: 1 };
  globalThis.evObservedNodes = state;
}

if (operation === 'snapshot') {
  const controls = [];
  const observed = new Map();
  let text = '';
  if (document.body) {
    const walker = document.createTreeWalker(document.body, NodeFilter.SHOW_ELEMENT | NodeFilter.SHOW_TEXT);
    for (let scanned = 0; scanned < maxNodes; ++scanned) {
      const node = walker.nextNode();
      if (!node) break;
      if (node.nodeType === Node.TEXT_NODE && text.length < maxText) {
        const parent = node.parentElement;
        if (parent && !parent.closest(hiddenText) && visible(parent)) {
          const remaining = maxText - text.length;
          const segment = bounded(node.substringData(0, remaining), remaining);
          if (segment) text = (text ? text + '\n' + segment : segment).slice(0, maxText);
        }
      }
      if (node.nodeType !== Node.ELEMENT_NODE || controls.length === maxControls) continue;
      const kind = control(node);
      if (!kind) continue;
      let id = state.ids.get(node);
      if (!id) {
        // Never recycle IDs within the document, including after removal.
        if (state.next > 0xffffffff) continue;
        id = state.next++;
        state.ids.set(node, id);
      }
      const choices = kind === 'select' ? options(node).map(optionLabel).filter(Boolean) : [];
      if (kind === 'select' && !choices.length) continue;
      controls.push([id, kind, label(node, kind), choices]);
      observed.set(id, node);
    }
  }
  state.observed = observed;
  return [bounded(document.title, 128), text, controls];
}

if (operation === 'scroll') {
  const horizontal = direction === 'left' || direction === 'right';
  const signed = direction === 'left' || direction === 'up' ? -amount : amount;
  const before = horizontal ? window.scrollX : window.scrollY;
  window.scrollBy({ left: horizontal ? signed : 0, top: horizontal ? 0 : signed, behavior: 'instant' });
  return (horizontal ? window.scrollX : window.scrollY) === before ? 'edge' : 'scrolled';
}

const node = state.observed.get(element);
if (!node || !node.isConnected || node.ownerDocument !== document) return 'stale';
if (operation === 'wait') {
  const kind = control(node);
  if (!kind) return 'pending';
  const current = label(node, kind);
  return !text || current === text ? ['read', current] : 'pending';
}

const kind = control(node);
if (!kind) return 'stale';
if (operation === 'read') return ['read', label(node, kind)];

if (operation === 'fill' && kind === 'fill') {
  if (node.maxLength >= 0 && text.length > node.maxLength) return 'invalid';
  node.value = text;
  node.dispatchEvent(new Event('input', { bubbles: true }));
  return 'changed';
}
if (operation === 'select' && kind === 'select') {
  const matches = options(node).filter(option => optionLabel(option) === text);
  if (matches.length !== 1) return 'invalid';
  node.selectedIndex = matches[0].index;
  node.dispatchEvent(new Event('input', { bubbles: true }));
  node.dispatchEvent(new Event('change', { bubbles: true }));
  return 'changed';
}
if (operation === 'click' && kind === 'click') {
  // The host dispatches authored links through the same native navigation fence as history.
  if (node.tagName === 'A') return ['open', node.getAttribute('href')];
  node.click();
  return 'changed';
}
return 'stale';
