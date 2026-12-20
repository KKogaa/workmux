
const SAFE_URL = /^https?:\/\//i;
const FENCE = /^\s*```\s*([\w+-]*)\s*$/;
const HEADING = /^(#{1,6})\s+(.*)$/;
const BULLET = /^\s*[-*+]\s+(.*)$/;
const NUMBERED = /^\s*\d+[.)]\s+(.*)$/;
const INLINE = /`([^`\n]+)`|\*\*([^*\n]+)\*\*|__([^_\n]+)__|\*([^*\s][^*\n]*)\*|\b_([^_\s][^_\n]*)_\b|\[([^\]\n]+)\]\(([^)\s]+)\)/;

export const parseInline = (text) => {
  const nodes = [];
  let rest = text;
  while (rest) {
    const match = INLINE.exec(rest);
    if (!match) break;
    if (match.index) nodes.push({ t: "text", text: rest.slice(0, match.index) });
    const [, code, strong, strong2, em, em2, label, href] = match;
    if (code !== undefined) nodes.push({ t: "code", text: code });
    else if (strong !== undefined || strong2 !== undefined) nodes.push({ t: "strong", children: parseInline(strong ?? strong2) });
    else if (em !== undefined || em2 !== undefined) nodes.push({ t: "em", children: parseInline(em ?? em2) });
    else if (SAFE_URL.test(href)) nodes.push({ t: "link", href, children: parseInline(label) });
    else nodes.push({ t: "text", text: match[0] });
    rest = rest.slice(match.index + match[0].length);
  }
  if (rest) nodes.push({ t: "text", text: rest });
  return nodes;
};

const listKind = (line) => (BULLET.test(line) ? "ul" : NUMBERED.test(line) ? "ol" : null);
const listText = (line) => (BULLET.exec(line) ?? NUMBERED.exec(line))[1];

const takeFence = (lines, start) => {
  const body = [];
  let end = start + 1;
  while (end < lines.length && !FENCE.test(lines[end])) body.push(lines[end++]);
  return { block: { t: "code", lang: FENCE.exec(lines[start])[1], text: body.join("\n") }, next: end + 1 };
};

const takeList = (lines, start) => {
  const kind = listKind(lines[start]);
  const items = [];
  let end = start;
  while (end < lines.length && listKind(lines[end]) === kind) items.push(parseInline(listText(lines[end++])));
  return { block: { t: kind, items }, next: end };
};

const startsBlock = (line) => FENCE.test(line) || HEADING.test(line) || listKind(line) || !line.trim();

const takeParagraph = (lines, start) => {
  let end = start;
  while (end < lines.length && (end === start || !startsBlock(lines[end]))) end++;
  const text = lines.slice(start, end).map((line) => line.trim()).join("\n");
  return { block: { t: "p", children: parseInline(text) }, next: end };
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
  let at = 0;
  while (at < lines.length) {
    if (!lines[at].trim()) {
      at++;
      continue;
    }
    const { block, next } = takeBlock(lines, at);
    blocks.push(block);
    at = next;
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
