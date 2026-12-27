type Listener = (event: any) => void;

export class FakeElement {
  children: any[] = [];
  parent: FakeElement | null = null;
  dataset: Record<string, string> = {};
  attributes = new Map<string, string>();
  listeners = new Map<string, Listener[]>();
  className = '';
  hidden = false;
  value = '';
  clientWidth = 1280;
  clientHeight = 700;
  offsetHeight = 56;
  offsetWidth = 100;
  animations = 0;
  style: Record<string, any> = { setProperty: (name: string, value: string) => { this.style[name] = value; } };

  constructor(readonly tag: string) {}

  get classes() {
    return this.className.split(' ').filter(Boolean);
  }

  get classList() {
    const toggle = (name: string, isOn: boolean) => {
      this.className = [...this.classes.filter((other) => other !== name), ...(isOn ? [name] : [])].join(' ');
    };
    return { toggle, add: (name: string) => toggle(name, true), remove: (name: string) => toggle(name, false) };
  }

  get textContent(): string {
    return this.children.map((child) => child.textContent ?? String(child)).join('');
  }

  set textContent(text: unknown) {
    this.children = [String(text)];
  }

  setAttribute(name: string, value: unknown) {
    this.attributes.set(name, String(value));
  }

  getAttribute(name: string) {
    return this.attributes.get(name) ?? null;
  }

  removeAttribute(name: string) {
    this.attributes.delete(name);
  }

  insertBefore(child: any, next: any) {
    child.remove?.();
    const at = next ? this.children.indexOf(next) : this.children.length;
    this.children.splice(at, 0, child);
    if (child instanceof FakeElement) child.parent = this;
  }

  append(...children: any[]) {
    children.forEach((child) => this.insertBefore(child, null));
  }

  replaceChildren(...children: any[]) {
    this.children = [];
    this.append(...children);
  }

  remove() {
    if (this.contains(fakeDocument.activeElement)) fakeDocument.activeElement = fakeDocument.body;
    if (this.parent) this.parent.children = this.parent.children.filter((child) => child !== this);
    this.parent = null;
  }

  contains(other: any): boolean {
    return other === this || this.children.some((child) => child instanceof FakeElement && child.contains(other));
  }

  closest(selector: string): FakeElement | null {
    const isMatch = selector.split(', ').some((one) => (one.startsWith('.') ? this.classes.includes(one.slice(1)) : one === this.tag));
    return isMatch ? this : this.parent?.closest(selector) ?? null;
  }

  matches(selector: string) {
    return selector === ':focus-visible' && fakeDocument.activeElement === this;
  }

  animate() {
    this.animations += 1;
  }

  getBoundingClientRect() {
    return { left: 0, top: 0, width: this.clientWidth, height: this.clientHeight };
  }

  addEventListener(type: string, listener: Listener) {
    this.listeners.set(type, [...(this.listeners.get(type) ?? []), listener]);
  }

  fire(type: string, event: object = {}) {
    this.listeners.get(type)?.forEach((listener) => listener({ target: this, preventDefault() {}, ...event }));
  }

  focus() {
    fakeDocument.activeElement = this;
    this.parent?.fire('focusin', { target: this });
  }

  blur() {
    fakeDocument.activeElement = fakeDocument.body;
  }
}

const media = { phone: false, reduced: false };
const frames = new Map<number, (time: number) => void>();
let frameCount = 0;

class FakeDocument extends FakeElement {
  body = new FakeElement('body');
  activeElement: FakeElement = this.body;
  hasDialog = false;
  createElement = (tag: string) => new FakeElement(tag);
  createElementNS = (_: string, tag: string) => new FakeElement(tag);
  querySelector = () => (this.hasDialog ? new FakeElement('dialog') : null);
}

const fakeDocument = new FakeDocument('document');
const fakeWindow = Object.assign(new FakeElement('window'), {
  matchMedia: (query: string) => ({ matches: query.includes('reduced') ? media.reduced : media.phone }),
});

export const setUp = (settings: { phone?: boolean; reduced?: boolean } = {}) => {
  Object.assign(media, { phone: false, reduced: false }, settings);
  frames.clear();
  fakeDocument.listeners.clear();
  fakeDocument.activeElement = fakeDocument.body;
  fakeDocument.hasDialog = false;
  const parts = new Map<string, FakeElement>();
  const part = (name: string) => {
    if (!parts.has(name)) parts.set(name, new FakeElement(name === 'find' ? 'input' : 'div'));
    return parts.get(name)!;
  };
  if (settings.phone) part('stage').clientWidth = 390;
  part('stage').append(part('world'));
  part('world').append(part('wires'), part('cards'));
  const root = Object.assign(new FakeElement('div'), { querySelector: (selector: string) => part(selector.replace('#graph-', '')) });
  return { root, part, document: fakeDocument, window: fakeWindow };
};

export const pendingFrames = () => frames.size;

export const finishFrames = () => {
  for (let round = 0; frames.size && round < 10; round += 1) {
    const due = [...frames.values()];
    frames.clear();
    due.forEach((run) => run(performance.now() + 10_000 * (round + 1)));
  }
};

export const fakeGlobals = {
  document: fakeDocument,
  window: fakeWindow,
  setInterval: () => 0,
  requestAnimationFrame: (run: (time: number) => void) => {
    frameCount += 1;
    frames.set(frameCount, run);
    return frameCount;
  },
  cancelAnimationFrame: (id: number) => frames.delete(id),
};
