// A small, safe Markdown renderer for chat replies: escapes first, then adds
// headings, lists, code, quotes and inline styling. No network, no eval.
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
      .replace(/\[([^\]]+)\]\((https?:[^)\s]+)\)/g, '<a href="#" data-link="$2">$1</a>');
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
    for (const line of lines) {
      if (code !== null) {
        if (/^\s*```/.test(line)) {
          html += `<pre><code>${esc(code.join('\n'))}</code></pre>`;
          code = null;
        } else {
          code.push(line);
        }
        continue;
      }
      if (/^\s*```/.test(line)) {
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
    if (code !== null) html += `<pre><code>${esc(code.join('\n'))}</code></pre>`;
    flushPara();
    flushList();
    return html;
  }

  window.Markdown = { render };
})();
