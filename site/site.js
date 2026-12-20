(() => {
  const root = document.documentElement;
  const media = matchMedia('(prefers-color-scheme: dark)');
  let choice = 'system';
  try { choice = localStorage.getItem('blob-theme') || 'system'; } catch {}
  if (!['light', 'dark', 'system'].includes(choice)) choice = 'system';
  function applyTheme() {
    root.dataset.theme = choice === 'dark' || (choice === 'system' && media.matches) ? 'dark' : 'light';
    document.querySelectorAll('[data-theme-set]').forEach(button => {
      button.setAttribute('aria-pressed', String(button.dataset.themeSet === choice));
    });
  }
  document.querySelectorAll('[data-theme-set]').forEach(button => {
    button.addEventListener('click', () => {
      choice = button.dataset.themeSet;
      try { localStorage.setItem('blob-theme', choice); } catch {}
      applyTheme();
    });
  });
  media.addEventListener('change', applyTheme);
  applyTheme();

  const tabs = Array.from(document.querySelectorAll('[role="tab"]'));
  function selectTab(selected, focus = false) {
    tabs.forEach(tab => {
      const active = tab === selected;
      tab.setAttribute('aria-selected', String(active));
      tab.tabIndex = active ? 0 : -1;
      document.getElementById(tab.getAttribute('aria-controls')).hidden = !active;
    });
    if (focus) selected.focus();
  }
  tabs.forEach((tab, index) => {
    tab.addEventListener('click', () => selectTab(tab));
    tab.addEventListener('keydown', event => {
      let next;
      if (event.key === 'ArrowDown' || event.key === 'ArrowRight') next = (index + 1) % tabs.length;
      if (event.key === 'ArrowUp' || event.key === 'ArrowLeft') next = (index + tabs.length - 1) % tabs.length;
      if (event.key === 'Home') next = 0;
      if (event.key === 'End') next = tabs.length - 1;
      if (next !== undefined) { event.preventDefault(); selectTab(tabs[next], true); }
    });
  });

  document.querySelectorAll('[data-copy-target]').forEach(button => {
    let reset;
    button.addEventListener('click', async () => {
      const code = document.getElementById(button.dataset.copyTarget);
      const status = document.getElementById('copy-status');
      clearTimeout(reset);
      try {
        await navigator.clipboard.writeText(code.textContent.trim());
        button.textContent = 'Copied!';
        status.textContent = 'Copied to clipboard.';
      } catch {
        const selection = window.getSelection();
        const range = document.createRange();
        range.selectNodeContents(code);
        selection.removeAllRanges();
        selection.addRange(range);
        button.textContent = 'Selected';
        status.textContent = 'Clipboard access is unavailable. Text selected; use your device’s copy command.';
      }
      reset = setTimeout(() => { button.textContent = 'Copy'; }, 2200);
    });
  });

  function revealLinkedAnswer() {
    const target = document.getElementById(location.hash.slice(1));
    if (target?.tagName === 'DETAILS') target.open = true;
  }
  window.addEventListener('hashchange', revealLinkedAnswer);
  revealLinkedAnswer();
})();
