/* Nebula 词库文法 · 可视化规范：Mermaid 初始化、目录高亮、复制按钮 */
(function () {
  'use strict';

  var css = getComputedStyle(document.documentElement);
  function v(name) { return css.getPropertyValue(name).trim(); }

  /* ---------- Mermaid ---------- */
  if (window.mermaid) {
    mermaid.initialize({
      startOnLoad: false,
      securityLevel: 'loose',
      theme: 'base',
      fontFamily: "'InstrumentSans', 'Microsoft YaHei', 'PingFang SC', sans-serif",
      themeVariables: {
        background: v('--bg'),
        mainBkg: v('--bg2'),
        primaryColor: v('--bg2'),
        primaryTextColor: v('--ink'),
        primaryBorderColor: v('--rule'),
        secondaryColor: v('--accent2-soft'),
        secondaryTextColor: v('--ink'),
        secondaryBorderColor: v('--accent2'),
        tertiaryColor: v('--accent-soft'),
        tertiaryTextColor: v('--ink'),
        tertiaryBorderColor: v('--accent'),
        lineColor: v('--muted'),
        textColor: v('--ink'),
        edgeLabelBackground: v('--bg'),
        clusterBkg: v('--bg2'),
        clusterBorder: v('--rule'),
        fontSize: '14px'
      },
      flowchart: {
        curve: 'basis',
        padding: 14,
        nodeSpacing: 40,
        rankSpacing: 48,
        htmlLabels: true
      }
    });
    mermaid.run({ nodes: document.querySelectorAll('.mermaid') });
  }

  /* ---------- 目录滚动高亮 ---------- */
  var links = Array.prototype.slice.call(document.querySelectorAll('.toc a[href^="#"]'));
  var byId = {};
  links.forEach(function (a) {
    var id = a.getAttribute('href').slice(1);
    var el = document.getElementById(id);
    if (el) byId[id] = a;
  });
  var ids = Object.keys(byId);
  if (ids.length && 'IntersectionObserver' in window) {
    var obs = new IntersectionObserver(function (entries) {
      entries.forEach(function (entry) {
        if (!entry.isIntersecting) return;
        links.forEach(function (l) { l.classList.remove('active'); });
        var active = byId[entry.target.id];
        if (active) active.classList.add('active');
      });
    }, { rootMargin: '-16% 0px -72% 0px', threshold: 0 });
    ids.forEach(function (id) { obs.observe(document.getElementById(id)); });
  }

  /* ---------- 复制按钮 ---------- */
  document.querySelectorAll('.copy-btn').forEach(function (btn) {
    btn.addEventListener('click', function () {
      var target = document.getElementById(btn.getAttribute('data-copy-target'));
      if (!target) return;
      var text = target.innerText;
      function done() {
        btn.textContent = '已复制';
        btn.classList.add('done');
        setTimeout(function () {
          btn.textContent = '复制';
          btn.classList.remove('done');
        }, 1600);
      }
      if (navigator.clipboard && window.isSecureContext) {
        navigator.clipboard.writeText(text).then(done, fallback);
      } else {
        fallback();
      }
      function fallback() {
        var ta = document.createElement('textarea');
        ta.value = text;
        ta.setAttribute('readonly', '');
        ta.style.position = 'fixed';
        ta.style.top = '-1000px';
        document.body.appendChild(ta);
        ta.select();
        try { document.execCommand('copy'); done(); } catch (e) { /* 忽略 */ }
        document.body.removeChild(ta);
      }
    });
  });
})();
