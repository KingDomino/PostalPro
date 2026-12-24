(() => {
  'use strict';

  const header = document.getElementById('site-header');
  const menuToggle = document.getElementById('menu-toggle');
  const mobileNav = document.getElementById('mobile-nav');
  const filterBtns = Array.from(document.querySelectorAll('.filter-btn'));
  const hotkeyRows = Array.from(document.querySelectorAll('#hotkey-body tr'));
  const copyEmailBtn = document.getElementById('copy-email');

  // Header scroll separation
  function onScroll() {
    if (!header) return;
    header.classList.toggle('is-scrolled', window.scrollY > 16);
  }

  window.addEventListener('scroll', onScroll, { passive: true });
  onScroll();

  // Mobile menu
  if (menuToggle && mobileNav) {
    menuToggle.addEventListener('click', () => {
      const open = menuToggle.getAttribute('aria-expanded') !== 'true';
      menuToggle.setAttribute('aria-expanded', String(open));
      mobileNav.hidden = !open;
    });

    mobileNav.querySelectorAll('a').forEach((link) => {
      link.addEventListener('click', () => {
        menuToggle.setAttribute('aria-expanded', 'false');
        mobileNav.hidden = true;
      });
    });
  }

  // Hotkey filter
  filterBtns.forEach((btn) => {
    btn.addEventListener('click', () => {
      const scope = btn.dataset.filter;
      filterBtns.forEach((item) => {
        item.setAttribute('aria-selected', String(item === btn));
      });
      hotkeyRows.forEach((row) => {
        const scopes = (row.dataset.scope || '').split(' ');
        row.hidden = scope !== 'all' && !scopes.includes(scope);
      });
    });
  });

  // Copy email helper
  if (copyEmailBtn) {
    copyEmailBtn.addEventListener('click', async () => {
      const email = copyEmailBtn.dataset.email || 'domino1600@proton.me';
      try {
        await navigator.clipboard.writeText(email);
        copyEmailBtn.textContent = 'Copied domino1600@proton.me';
      } catch {
        copyEmailBtn.textContent = email;
      }
      window.setTimeout(() => {
        copyEmailBtn.textContent = 'Copy email address';
      }, 2400);
    });
  }
})();
