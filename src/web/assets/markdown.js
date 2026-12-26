
const SAFE_URL = /^https?:\/\//i;
const FENCE = /^\s*```\s*([\w+-]*)\s*$/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^\s*[-*+]\s+(.*)$/;
const NUMBERED = /^\s*\d+[.)]\s+(.*)$/;
const INLINE = new RegExp(/`([^`\n]+)`|\*\*([^*\n]+)\*\*|__([^_\n]+)__|\*([^*\s][^*\n]*)\*|\b_([^_\s][^_\n]*)_\b|\[([^\]\n]+)\]\(([^)\s]+)\)/.source, "g");

const matchNode = (match) => {
  const [whole, code, strong, strong2, em, em2, label, href] = match;
  if (code !== undefined) return { t: "code", text: code };
  if (strong !== undefined || strong2 !== undefined) return { t: "strong", children: parseInline(strong ?? strong2) };
  if (em !== undefined || em2 !== undefined) return { t: "em", children: parseInline(em ?? em2) };
  if (SAFE_URL.test(href)) return { t: "link", href, children: parseInline(label) };
  return { t: "text", text: whole };
};

const textBetween = (text, from, to) => (to > from ? [{ t: "text", text: text.slice(from, to) }] : []);

export const parseInline = (text) => {
  const matches = [...text.matchAll(INLINE)];
  const nodes = matches.flatMap((match, index) => {
    const from = index ? matches[index - 1].index + matches[index - 1][0].length : 0;
    return [...textBetween(text, from, match.index), matchNode(match)];
  });
  const last = matches.at(-1);
  return [...nodes, ...textBetween(text, last ? last.index + last[0].length : 0, text.length)];
};

const listKind = (line) => (BULLET.test(line) ? "ul" : NUMBERED.test(line) ? "ol" : null);
const listText = (line) => (BULLET.exec(line) ?? NUMBERED.exec(line))[1];

const lengthUntil = (lines, start, stops) => {
  const found = lines.slice(start).findIndex(stops);
  return found < 0 ? lines.length - start : found;
};

const takeFence = (lines, start) => {
  const body = lines.slice(start + 1, start + 1 + lengthUntil(lines, start + 1, (line) => FENCE.test(line)));
  return { block: { t: "code", lang: FENCE.exec(lines[start])[1], text: body.join("\n") }, next: start + body.length + 2 };
};

const takeList = (lines, start) => {
  const kind = listKind(lines[start]);
  const count = lengthUntil(lines, start, (line) => listKind(line) !== kind);
  const items = lines.slice(start, start + count).map((line) => parseInline(listText(line)));
  return { block: { t: kind, items }, next: start + count };
};

const startsBlock = (line) => FENCE.test(line) || HEADING.test(line) || listKind(line) || !line.trim();

const takeParagraph = (lines, start) => {
  const count = 1 + lengthUntil(lines, start + 1, startsBlock);
  const text = lines.slice(start, start + count).map((line) => line.trim()).join("\n");
  return { block: { t: "p", children: parseInline(text) }, next: start + count };
};

const takeBlock = (lines, start) => {
  const line = lines[start];
  if (FENCE.test(line)) return takeFence(lines, start);
  const heading = HEADING.exec(line);
  if (heading) return { block: { t: "h", level: heading[1].length, children: parseInline(heading[2]) }, next: start + 1 };
  if (listKind(line)) return takeList(lines, start);
  return takeParagraph(lines, start);
};

export const parseMarkdown = (text) => {
  const lines = String(text).replace(/\r\n?/g, "\n").split("\n");
  const blocks = [];
  for (let at = 0; at < lines.length; ) {
    const blank = !lines[at].trim();
    const taken = blank ? { next: at + 1 } : takeBlock(lines, at);
    if (taken.block) blocks.push(taken.block);
    at = taken.next;
  }
  return blocks;
};

const make = (doc, tag, className) => {
  const element = doc.createElement(tag);
  if (className) element.className = className;
  return element;
};

const inlineNode = (doc, node) => {
  if (node.t === "text") return doc.createTextNode(node.text);
  const tag = { code: "code", strong: "strong", em: "em", link: "a" }[node.t];
  const element = make(doc, tag);
  if (node.t === "code") element.textContent = node.text;
  else element.append(...node.children.map((child) => inlineNode(doc, child)));
  if (node.t === "link") {
    element.href = node.href;
    element.target = "_blank";
    element.rel = "noopener noreferrer";
  }
  return element;
};

const inlineNodes = (doc, nodes) => nodes.map((node) => inlineNode(doc, node));

const blockNode = (doc, block) => {
  if (block.t === "code") {
    const pre = make(doc, "pre", "code");
    pre.textContent = block.text;
    return pre;
  }
  if (block.t === "ul" || block.t === "ol") {
    const list = make(doc, block.t);
    for (const item of block.items) {
      const li = make(doc, "li");
      li.append(...inlineNodes(doc, item));
      list.append(li);
    }
    return list;
  }
  const element = make(doc, block.t === "h" ? `h${Math.min(block.level + 2, 6)}` : "p");
  element.append(...inlineNodes(doc, block.children));
  return element;
};

export const renderMarkdown = (text, doc = document) => parseMarkdown(text).map((block) => blockNode(doc, block));
