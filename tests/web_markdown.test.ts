import { describe, expect, test } from 'bun:test';
import { parseInline, parseMarkdown } from '../src/web/assets/markdown.js';

describe('markdown subset', () => {
  test('headings, lists, emphasis, code and links', () => {
    const blocks = parseMarkdown('# Title\n\nSome **bold**, *soft* and `code`.\n\n- one\n- two\n\n1. a\n2. b\n\n```rust\nfn main() {}\n```\n\nsee [docs](https://example.com/x)');
    expect(blocks.map((b: { t: string }) => b.t)).toEqual(['h', 'p', 'ul', 'ol', 'code', 'p']);
    expect(blocks[0].level).toBe(1);
    expect(blocks[2].items).toHaveLength(2);
    expect(blocks[4]).toEqual({ t: 'code', lang: 'rust', text: 'fn main() {}' });
    expect(blocks[1].children.map((n: { t: string }) => n.t)).toEqual(['text', 'strong', 'text', 'em', 'text', 'code', 'text']);
    expect(blocks[5].children.at(-1).href).toBe('https://example.com/x');
  });

  test('html stays text and unsafe link targets are not links', () => {
    const [html] = parseMarkdown('<img src=x onerror=alert(1)> <script>x</script>');
    expect(html.children).toEqual([{ t: 'text', text: '<img src=x onerror=alert(1)> <script>x</script>' }]);
    const nodes = parseInline('[x](javascript:alert(1)) [y](data:text/html,hi)');
    expect(nodes.some((n: { t: string }) => n.t === 'link')).toBe(false);
  });

  test('an unclosed fence keeps the rest as code and odd input never throws', () => {
    expect(parseMarkdown('```\nno end')[0]).toEqual({ t: 'code', lang: '', text: 'no end' });
    expect(() => parseMarkdown('**a *b`c [d](e')).not.toThrow();
    expect(parseMarkdown('')).toEqual([]);
  });
});
