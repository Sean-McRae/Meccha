// A small, safe Markdown renderer for chat replies: escapes first, then adds
// headings, lists, tables, code blocks with a copy button, quotes and inline
// styling. No network, no eval.
(function () {
  'use strict';

  const esc = (s) =>
    String(s)
      .replace(/&/g, '&amp;')
      .replace(/</g, '&lt;')
      .replace(/>/g, '&gt;')
      .replace(/"/g, '&quot;');

  function inline(s) {
    return s
      .replace(/`([^`\n]+)`/g, (_, code) => `<code>${code}</code>`)
      .replace(/\*\*([^*]+)\*\*/g, '<strong>$1</strong>')
      .replace(/(^|[^*])\*([^*\n]+)\*/g, '$1<em>$2</em>')
      .replace(/~~([^~]+)~~/g, '<del>$1</del>')
      .replace(/\[([^\]]+)\]\((https?:[^)\s]+)\)/g, '<a href="#" data-link="$2">$1</a>');
  }

  const isFence = (line) => /^\s*```/.test(line);
  const isTableSep = (line) => /^\s*\|?\s*:?-{2,}:?\s*(\|\s*:?-{2,}:?\s*)+\|?\s*$/.test(line);

  function splitRow(line) {
    let s = line.trim();
    if (s.startsWith('|')) s = s.slice(1);
    if (s.endsWith('|')) s = s.slice(0, -1);
    return s.split('|').map((cell) => cell.trim());
  }

  function codeBlock(lines) {
    const code = lines.join('\n');
    return (
      `<div class="code-wrap"><button class="code-copy" type="button" data-code="${encodeURIComponent(code)}" title="Copy this code">Copy</button>` +
      `<pre><code>${esc(code)}</code></pre></div>`
    );
  }

  function tableBlock(headers, rows) {
    const head = headers.map((h) => `<th>${inline(esc(h))}</th>`).join('');
    const body = rows
      .map((row) => `<tr>${headers.map((_, i) => `<td>${inline(esc(row[i] || ''))}</td>`).join('')}</tr>`)
      .join('');
    return `<div class="table-wrap"><table><thead><tr>${head}</tr></thead><tbody>${body}</tbody></table></div>`;
  }

  function render(text) {
    if (!text) return '';
    const lines = String(text).replace(/\r\n/g, '\n').split('\n');
    let html = '';
    let para = [];
    let list = null;
    let code = null;
    const flushPara = () => {
      if (para.length) {
        html += `<p>${para.map(inline).join('<br>')}</p>`;
        para = [];
      }
    };
    const flushList = () => {
      if (list) {
        html += `<${list.tag}>${list.items.map((item) => `<li>${inline(item)}</li>`).join('')}</${list.tag}>`;
        list = null;
      }
    };
    for (let i = 0; i < lines.length; i += 1) {
      const line = lines[i];
      if (code !== null) {
        if (isFence(line)) {
          html += codeBlock(code);
          code = null;
        } else {
          code.push(line);
        }
        continue;
      }
      if (isFence(line)) {
        flushPara();
        flushList();
        code = [];
        continue;
      }
      if (!line.trim()) {
        flushPara();
        flushList();
        continue;
      }
      // Table: a row with "|" followed by a separator row like |---|:---:|
      if (line.includes('|') && i + 1 < lines.length && isTableSep(lines[i + 1])) {
        flushPara();
        flushList();
        const headers = splitRow(line);
        const rows = [];
        i += 1;
        while (i + 1 < lines.length && lines[i + 1].trim() && lines[i + 1].includes('|')) {
          i += 1;
          rows.push(splitRow(lines[i]));
        }
        html += tableBlock(headers, rows);
        continue;
      }
      const heading = line.match(/^(#{1,4})\s+(.*)$/);
      if (heading) {
        flushPara();
        flushList();
        const level = Math.min(heading[1].length + 2, 6);
        html += `<h${level}>${inline(esc(heading[2]))}</h${level}>`;
        continue;
      }
      const bullet = line.match(/^\s*[-*+]\s+(.*)$/);
      const numbered = line.match(/^\s*\d+[.)]\s+(.*)$/);
      if (bullet || numbered) {
        flushPara();
        const tag = bullet ? 'ul' : 'ol';
        if (!list || list.tag !== tag) {
          flushList();
          list = { tag, items: [] };
        }
        list.items.push(esc((bullet || numbered)[1]));
        continue;
      }
      if (/^\s*>\s?/.test(line)) {
        flushPara();
        flushList();
        html += `<blockquote>${inline(esc(line.replace(/^\s*>\s?/, '')))}</blockquote>`;
        continue;
      }
      if (/^\s*(-{3,}|\*{3,})\s*$/.test(line)) {
        flushPara();
        flushList();
        html += '<hr />';
        continue;
      }
      flushList();
      para.push(esc(line));
    }
    if (code !== null) html += codeBlock(code);
    flushPara();
    flushList();
    return html;
  }

  window.Markdown = { render };
})();
