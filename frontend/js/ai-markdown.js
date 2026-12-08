// Shows the Markdown that the AI assistant answers with. Only what its answers use: headings,
// lists, bold, code and links. Everything else stays as it is.

// The lines of a text, each { type, text }: 'code' (a whole block), 'heading', 'item' (with its
// indent and marker) or 'text'.
function markdownLines(text) {
  const lines = [];
  let code = null;
  for (const line of String(text).split(/\r?\n/)) {
    const fence = /^\s*```/.test(line);
    if (code) {
      if (fence) {
        lines.push({ type: 'code', text: code.join('\n') });
        code = null;
      } else {
        code.push(line);
      }
      continue;
    }
    if (fence) {
      code = [];
      continue;
    }
    const heading = line.match(/^#{1,6}\s+(.*)$/);
    const item = line.match(/^(\s*)([-*+]|\d+[.)])\s+(.*)$/);
    if (heading) {
      lines.push({ type: 'heading', text: heading[1] });
    } else if (item) {
      lines.push({ type: 'item', indent: item[1].length, marker: /\d/.test(item[2]) ? item[2] : '•', text: item[3] });
    } else {
      lines.push({ type: 'text', text: line });
    }
  }
  if (code) lines.push({ type: 'code', text: code.join('\n') });
  return lines;
}

// The parts of a line, each { type, text }: 'code', 'bold', 'link' (with its href) or 'text'.
function markdownParts(text) {
  const parts = [];
  let end = 0;
  for (const match of text.matchAll(/`([^`]+)`|\*\*(\S|\S.*?\S)\*\*|\[([^\]]+)\]\((https?:\/\/[^\s()]+)\)/g)) {
    if (match.index > end) parts.push({ type: 'text', text: text.slice(end, match.index) });
    if (match[1] !== undefined) parts.push({ type: 'code', text: match[1] });
    else if (match[2] !== undefined) parts.push({ type: 'bold', text: match[2] });
    else parts.push({ type: 'link', text: match[3], href: match[4] });
    end = match.index + match[0].length;
  }
  if (end < text.length) parts.push({ type: 'text', text: text.slice(end) });
  return parts;
}

function appendMarkdownParts(element, text) {
  for (const part of markdownParts(text)) {
    if (part.type === 'text') {
      element.append(part.text);
      continue;
    }
    const child = document.createElement({ code: 'code', bold: 'strong', link: 'a' }[part.type]);
    if (part.type === 'bold') {
      appendMarkdownParts(child, part.text);
    } else {
      child.textContent = part.text;
    }
    if (part.type === 'link') {
      child.href = part.href;
      child.target = '_blank';
      child.rel = 'noopener noreferrer';
    }
    element.append(child);
  }
}

function renderMarkdown(text) {
  const fragment = document.createDocumentFragment();
  for (const line of markdownLines(text)) {
    const element = document.createElement(line.type === 'code' ? 'pre' : 'div');
    element.className = `markdown-${line.type}`;
    if (line.type === 'code') {
      element.textContent = line.text;
    } else if (line.type === 'item') {
      element.style.marginLeft = `${line.indent}ch`;
      const content = document.createElement('div');
      appendMarkdownParts(content, line.text);
      element.append(line.marker, content);
    } else {
      appendMarkdownParts(element, line.text);
    }
    fragment.append(element);
  }
  return fragment;
}

if (typeof module !== 'undefined') module.exports = { markdownLines, markdownParts };
