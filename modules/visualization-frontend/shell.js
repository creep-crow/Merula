// Modified by the Merula project, 2026-12-27. See MODIFICATIONS.md.
// Run before CSS so the two pages and a restored WebView use the same surface.
(() => {
  const root = document.documentElement;
  const key = 'merula.theme';
  const readTheme = () => {
    try { return localStorage.getItem(key) === 'light' ? 'light' : 'dark'; }
    catch { return 'dark'; }
  };
  root.dataset.theme = readTheme();

  document.addEventListener('DOMContentLoaded', () => {
    const themeButton = document.getElementById('themeToggle');
    if (!themeButton) return;
    let timer;
    function themeLabel(theme) {
      const isZh = /^zh(?:-|$)/i.test(root.lang || '');
      if (theme === 'light') return isZh ? '\u6df1\u8272\u4e3b\u9898' : 'Dark theme';
      return isZh ? '\u6d45\u8272\u4e3b\u9898' : 'Light theme';
    }
    function showTheme(theme, animate = false) {
      clearTimeout(timer);
      const motion = animate && !document.getElementById('motion')?.checked &&
        !matchMedia('(prefers-reduced-motion: reduce)').matches;
      root.classList.toggle('theme-changing', motion);
      root.dataset.theme = theme;
      themeButton.setAttribute('aria-pressed', String(theme === 'light'));
      const label = themeLabel(theme);
      themeButton.setAttribute('aria-label', label);
      themeButton.setAttribute('title', label);
      const menuLabel = themeButton.querySelector?.('.menu-label');
      if (menuLabel) menuLabel.textContent = label;
      if (motion) timer = setTimeout(() => root.classList.remove('theme-changing'), 340);
    }
    showTheme(root.dataset.theme);
    themeButton.addEventListener('click', () => {
      const theme = root.dataset.theme === 'light' ? 'dark' : 'light';
      showTheme(theme, true);
      try { localStorage.setItem(key, theme); } catch { /* Session-only in private mode. */ }
    });
    window.addEventListener('storage', e => {
      if (e.key === key || e.key === null) showTheme(readTheme());
    });
    window.addEventListener('pageshow', e => {
      if (e.persisted) showTheme(readTheme());
    });

    const toggle = document.getElementById('shellMenu');
    const tools = document.getElementById('shellActions');
    if (!toggle || !tools) return;
    const compact = matchMedia('(max-width: 767px)');
    function setMenu(open, restore = false) {
      toggle.setAttribute('aria-expanded', String(open));
      tools.inert = compact.matches && !open;
      if (restore) toggle.focus();
    }
    // One set of live session readings, also reachable from the phone menu.
    const status = document.getElementById('sessionDetails') ||
      document.querySelector('.merula-topbar > .top-status');
    function syncTools() {
      if (status) {
        if ('open' in status) status.open = false;
        if (compact.matches) tools.prepend(status);
        else toggle.before(status);
      }
      setMenu(false);
    }
    syncTools();
    toggle.addEventListener('click', () => setMenu(tools.inert));
    compact.addEventListener('change', syncTools);
    document.addEventListener('keydown', e => {
      if (e.key === 'Escape' && !status?.open && compact.matches && !tools.inert) {
        e.preventDefault();
        setMenu(false, true);
      }
    });
    document.addEventListener('focusin', e => {
      if (!tools.contains(e.target) && !toggle.contains(e.target)) setMenu(false);
    });
    document.addEventListener('pointerdown', e => {
      if (!tools.contains(e.target) && !toggle.contains(e.target)) setMenu(false);
    });
  });
})();
