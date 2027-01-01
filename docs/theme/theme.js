// One dark theme and one light in mdBook's menu, in place of its five. The
// two keep mdBook's names, `light` and `navy`, so that it goes on storing and
// applying them itself, and "Auto" goes on following the system.
(() => {
    const button = (theme) => document.querySelector(`.theme-popup [id$="${theme}"]`);
    try {
        // Chosen before the others went: the one it looks like now.
        const old = { rust: 'light', coal: 'navy', ayu: 'navy' }[localStorage.getItem('mdbook-theme')];
        if (old) localStorage.setItem('mdbook-theme', old);
    } catch (e) { /* no storage: nothing chosen */ }
    for (const theme of ['rust', 'coal', 'ayu']) button(theme)?.closest('li').remove();
    const dark = button('navy');
    if (dark) dark.textContent = 'Dark';
})();
