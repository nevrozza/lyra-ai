import MarkdownIt from 'markdown-it';
import { createElement, memo, type ReactNode } from 'react';

// Keep the existing renderer's safety and parsing limits. React escapes all
// text; raw model HTML and remote image loading are never enabled.
// markdown-it supports maxNesting at runtime, but its Options declaration omits it.
const parserOptions = { html: false, breaks: true, linkify: false, typographer: false, maxNesting: 20 };
const parser = new MarkdownIt(parserOptions);
type Token = ReturnType<typeof parser.parse>[number];
type Node = { tag: string; props: Record<string, unknown>; children: ReactNode[] };
const tags = new Set(['p', 'h1', 'h2', 'h3', 'h4', 'h5', 'h6', 'blockquote', 'ul', 'ol', 'li', 'strong', 'em', 's', 'a', 'table', 'thead', 'tbody', 'tr', 'th', 'td']);

function bounded(source: string) {
  if (source.length > 64 * 1024) return false;
  const lines = source.split('\n');
  if (lines.length > 2000) return false;
  let pipes = 0;
  for (const line of lines) pipes = Math.max(pipes, line.split('|').length - 1);
  return pipes * lines.length <= 20_000;
}
function safeLink(value: string | null) {
  if (!/^https?:\/\//i.test(value ?? '')) return undefined;
  try {
    const url = new URL(value!);
    if (url.protocol === 'https:' || url.protocol === 'http:') return url.href;
  } catch { /* malformed URL */ }
  return undefined;
}
function renderTokens(tokens: Token[]): ReactNode[] {
  const root: Node = { tag: 'root', props: {}, children: [] };
  const stack = [root];
  let key = 0;
  for (const token of tokens) {
    const node = stack[stack.length - 1];
    if (token.hidden) continue;
    if (token.type === 'inline') {
      node.children.push(createElement('span', { key: key++, style: { display: 'contents' } }, ...renderTokens(token.children ?? [])));
    } else if (['text', 'html_inline', 'html_block'].includes(token.type)) node.children.push(token.content);
    else if (token.type === 'softbreak' || token.type === 'hardbreak') node.children.push(createElement('br', { key: key++ }));
    else if (token.type === 'hr') node.children.push(createElement('hr', { key: key++ }));
    else if (token.type === 'code_inline') node.children.push(createElement('code', { key: key++ }, token.content));
    else if (token.type === 'fence' || token.type === 'code_block') {
      const lang = token.info.trim().split(/\s+/, 1)[0];
      node.children.push(createElement('pre', { key: key++, 'data-language': /^[\w+#.-]{1,32}$/.test(lang) ? lang : undefined }, createElement('code', null, token.content)));
    } else if (token.type === 'image') node.children.push(token.content ? '[Изображение: ' + token.content + ']' : '[Изображение]');
    else if (token.nesting === 1 && tags.has(token.tag)) {
      const href = token.tag === 'a' ? safeLink(token.attrGet('href')) : undefined;
      const props: Record<string, unknown> = { key: key++ };
      if (href) Object.assign(props, { href, target: '_blank', rel: 'noopener noreferrer' });
      if (token.tag === 'ol' && /^\d{1,9}$/.test(token.attrGet('start') ?? '')) props.start = Number(token.attrGet('start'));
      if (token.tag === 'td' || token.tag === 'th') {
        const align = /^text-align:(left|right|center)$/.exec(token.attrGet('style') ?? '')?.[1];
        if (align) props.style = { textAlign: align };
      }
      stack.push({ tag: token.tag === 'a' && !href ? 'span' : token.tag, props, children: [] });
    } else if (token.nesting === -1 && tags.has(token.tag) && stack.length > 1) {
      const child = stack.pop()!;
      const rendered = createElement(child.tag, child.props, ...child.children);
      stack[stack.length - 1].children.push(child.tag === 'table'
        ? createElement('div', { className: 'markdown-table-scroll', key: child.props.key as number }, rendered)
        : rendered);
    }
  }
  return root.children;
}
export const Markdown = memo(function Markdown({ source }: { source: string }) {
  try {
    if (!bounded(source)) throw new Error('Markdown render limit');
    return <div className="project-markdown">{renderTokens(parser.parse(source, {}))}</div>;
  } catch {
    return <div className="project-markdown project-markdown-plain react-message-text">{source}</div>;
  }
});
