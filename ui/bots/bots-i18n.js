/* The Bots window's words come from the main window's catalogs (`../shell-i18n.js`, loaded before this file):
 * `t(key, korean)` with the Korean written where each is used, as in the main window (review 1.1.200, item 7).
 * This file lays them on the markup. The markup's own words are the Korean, kept on the first pass so a later
 * language can always come back to them. */
window.BOTS_I18N = (function () {
  const MARKS = [
    ["data-i18n", null],
    ["data-i18n-placeholder", "placeholder"],
    ["data-i18n-aria", "aria-label"],
    ["data-i18n-title", "title"],
  ];
  const korean = new WeakMap();

  function applyDom(root = document) {
    for (const [mark, attribute] of MARKS) {
      for (const el of root.querySelectorAll(`[${mark}]`)) {
        const kept = korean.get(el) ?? {};
        if (!(mark in kept)) {
          kept[mark] = attribute ? (el.getAttribute(attribute) ?? "") : el.textContent.trim();
          korean.set(el, kept);
        }
        const words = t(el.getAttribute(mark), kept[mark]);
        if (attribute) el.setAttribute(attribute, words);
        else el.textContent = words;
      }
    }
  }

  return { applyDom };
})();
