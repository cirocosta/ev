// WebKit runs this source in the named client world. Only the fixed
// operation, document lease, element number and fill text are arguments.
const maxNodes = 2048;
const maxControls = 32;
const maxText = 1024;
const maxLabel = 80;
const maxLabelNodes = 128;
const hiddenContent = 'script,style,template,noscript,textarea,[hidden],[aria-hidden=true]';
const hiddenText = hiddenContent + ',option';

function bounded(value, limit) {
  return value.slice(0, limit).replace(/\s+/g, ' ').trim();
}

const maxRootDepth = 8;

function embeddingElement(root) {
  if (root.host) return root.mode === 'open' ? root.host : null;
  const frame = root.defaultView?.frameElement;
  return frame && !frame.hasAttribute('sandbox') && frame.contentDocument === root ? frame : null;
}

function attachedToPage(node) {
  for (let depth = 0; node?.isConnected && depth <= maxRootDepth; ++depth) {
    const root = node.getRootNode();
    if (root === document) return true;
    node = embeddingElement(root);
  }
  return false;
}

// Clip a child frame's viewport before translating into its parent.
function visible(element) {
  if (!element || !element.isConnected) return false;
  let rect = element.getBoundingClientRect();
  let parent = element;
  for (let depth = 0; depth <= maxRootDepth; ++depth) {
    // A slotted node can be hidden by an ancestor outside its light DOM.
    for (let ancestor = parent, steps = 0; ancestor; ++steps) {
      if (steps >= 128 || ancestor.hidden || ancestor.getAttribute('aria-hidden') === 'true') return false;
      ancestor = ancestor.assignedSlot || ancestor.parentElement || ancestor.getRootNode().host;
    }
    const doc = parent.ownerDocument;
    const view = doc.defaultView;
    if (!view || view.getComputedStyle(parent).visibility !== 'visible' ||
        (parent.checkVisibility && !parent.checkVisibility({ opacityProperty: true }))) return false;
    const left = Math.max(0, rect.left);
    const top = Math.max(0, rect.top);
    const right = Math.min(view.innerWidth, rect.right);
    const bottom = Math.min(view.innerHeight, rect.bottom);
    if (right <= left || bottom <= top) return false;
    const root = parent.getRootNode();
    if (root === document) return true;
    parent = embeddingElement(root);
    if (!parent?.isConnected) return false;
    if (root.host) continue;
    const frame = parent;
    if (!frame.offsetWidth || !frame.offsetHeight) return false;
    const bounds = frame.getBoundingClientRect();
    const x = bounds.width / frame.offsetWidth;
    const y = bounds.height / frame.offsetHeight;
    rect = {
      left: bounds.left + (frame.clientLeft + left) * x,
      right: bounds.left + (frame.clientLeft + right) * x,
      top: bounds.top + (frame.clientTop + top) * y,
      bottom: bounds.top + (frame.clientTop + bottom) * y,
    };
  }
  return false;
}
function control(element) {
  if (element.disabled) return null;
  let kind;
  switch (element.tagName) {
    case 'BUTTON':
      kind = 'click';
      break;
    case 'A':
      if (!['ev-browser://review', 'ev-browser://review/details'].includes(element.getAttribute('href'))) return null;
      kind = 'click';
      break;
    case 'SELECT':
      if (element.multiple || element.options.length > 16) return null;
      kind = 'select';
      break;
    case 'INPUT':
      if (!['text', 'search', 'email', 'url', 'tel'].includes(element.type)) return null;
      // Text inputs and text areas have the same editable-state check.
    case 'TEXTAREA':
      if (element.readOnly) return null;
      kind = 'fill';
      break;
    default:
      return null;
  }
  return visible(element) ? kind : null;
}

// A closed select exposes visible choices without laying out their menu rows.
function visibleChoiceText(element) {
  const view = element.ownerDocument.defaultView;
  if (!view || element.closest(hiddenContent)) return false;
  for (let parent = element, depth = 0; parent && depth < maxLabelNodes; ++depth) {
    const style = view.getComputedStyle(parent);
    if (style.display === 'none' || style.opacity === '0' || style.contentVisibility === 'hidden' ||
        (parent === element && style.visibility !== 'visible')) return false;
    if (parent.tagName === 'SELECT') return true;
    parent = parent.parentElement;
  }
  return false;
}

function visibleLabelText(root) {
  if (!root) return '';
  const choice = root.tagName === 'OPTION';
  const walker = root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_ALL);
  let text = '';
  for (let scanned = 0; scanned < maxLabelNodes && text.length < maxLabel; ++scanned) {
    const node = walker.nextNode();
    if (!node) break;
    if (node.nodeType !== Node.TEXT_NODE) continue;
    const parent = node.parentElement;
    if (parent && (choice ? visibleChoiceText(parent) : !parent.closest(hiddenText) && visible(parent))) {
      text += node.substringData(0, maxLabel - text.length);
    }
  }
  return bounded(text, maxLabel);
}

function label(element, kind) {
  const fallback = kind === 'click' ? 'Button' : kind === 'select' ? 'Options' : 'Text field';
  const explicit = element.getAttribute('aria-label');
  if (explicit) return bounded(explicit, maxLabel) || fallback;
  return visibleLabelText(element.labels?.[0]) ||
    (kind === 'click' ? visibleLabelText(element) : bounded(element.getAttribute('placeholder') ?? '', maxLabel)) ||
    fallback;
}

function options(element) {
  return Array.from(element.options).filter(option => !option.disabled &&
    !option.closest('optgroup[disabled]') && visibleChoiceText(option));
}

function optionLabel(option) {
  const explicit = option.getAttribute('label');
  return explicit === null ? visibleLabelText(option) : bounded(explicit, maxLabel);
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
    const walk = root => root.ownerDocument.createTreeWalker(root, NodeFilter.SHOW_ALL);
    const walkers = [walk(document.body)];
    for (let scanned = 0; scanned < maxNodes && walkers.length; ++scanned) {
      const node = walkers[walkers.length - 1].nextNode();
      if (!node) {
        walkers.pop();
        continue;
      }
      if (node.nodeType === Node.ELEMENT_NODE && walkers.length <= maxRootDepth) {
        const nested = node.shadowRoot || (node.tagName === 'IFRAME' && !node.hasAttribute('sandbox') && node.contentDocument?.body);
        if (nested && visible(node)) walkers.push(walk(nested));
      }
      if (node.nodeType === Node.TEXT_NODE && text.length < maxText) {
        const parent = node.parentElement || node.parentNode?.host;
        if (parent && !parent.closest(hiddenText) && visible(parent)) {
          const remaining = maxText - text.length;
          const segment = bounded(node.substringData(0, remaining), remaining);
          if (segment) text = (text ? text + '\n' + segment : segment).slice(0, maxText);
        }
      }
      if (node.nodeType !== Node.ELEMENT_NODE || controls.length === maxControls) continue;
      const kind = control(node);
      if (!kind) continue;
      const root = node.getRootNode();
      let ref = state.ids.get(node);
      if (!ref || ref.root !== root) {
        // A control adopted into a different document or shadow root gets a fresh handle.
        if (state.next > 0xffffffff) continue;
        ref = { id: state.next++, root };
        state.ids.set(node, ref);
      }
      const choices = kind === 'select' ? options(node).map(optionLabel).filter(Boolean) : [];
      if (kind === 'select' && !choices.length) continue;
      controls.push([ref.id, kind, label(node, kind), choices]);
      observed.set(ref.id, { node, root });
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

const ref = state.observed.get(element);
const node = ref?.node;
if (!node || !node.isConnected || node.getRootNode() !== ref.root) return 'stale';
if (operation === 'wait') {
  const kind = control(node);
  if (!kind) return attachedToPage(node) ? 'pending' : 'stale';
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
