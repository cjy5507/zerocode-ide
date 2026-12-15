/* Lightweight cute SVG character factory using shared root <defs> gradients */
window.BOT_CHARACTERS = (function () {
  const SHAPES = [
    { id: "bloub", label: "Bloub" },
    { id: "cloud", label: "Cloud" },
    { id: "sprout", label: "Sprout" },
    { id: "pebble", label: "Pebble" },
    { id: "star", label: "Star" },
    { id: "catbot", label: "CatBot" },
  ];

  const PALETTES = [
    { id: "emerald", label: "Emerald" },
    { id: "sky", label: "Sky" },
    { id: "amber", label: "Amber" },
    { id: "rose", label: "Rose" },
    { id: "violet", label: "Violet" },
    { id: "slate", label: "Slate" },
  ];

  function bodyPath(shape) {
    switch (shape) {
      case "cloud":
        return '<path d="M9 26c-3.5 0-6-2.4-6-5.6 0-2.9 2.1-5.2 4.8-5.6C8.8 10 12.6 7 17 7c4.9 0 8.8 3.6 9.3 8.3 2.7.5 4.7 2.8 4.7 5.5 0 3.1-2.5 5.2-5.8 5.2H9Z"/>';
      case "sprout":
        return '<path d="M18 5c2.2 0 4.5 1.3 4.8 3.2-2.2.8-4 .3-4.8-1-.8 1.3-2.6 1.8-4.8 1C13.5 6.3 15.8 5 18 5Z"/><rect x="6" y="10" width="24" height="20" rx="11"/>';
      case "pebble":
        return '<path d="M8 14c1-4.5 5-7 10-7s9 2.5 10 7l2 8c.6 4.2-2.2 8-7 8H13c-4.8 0-7.6-3.8-7-8l2-8Z"/>';
      case "star":
        return '<path d="M18 4.5 22 11.5l7.8 1.5-5.4 5.7 1 7.8-7.4-3.6-7.4 3.6 1-7.8L6.2 13 14 11.5 18 4.5Z"/>';
      case "catbot":
        return '<path d="M7 9.5 11.5 13h13L29 9.5V22c0 4.4-3.6 8-8 8h-6c-4.4 0-8-3.6-8-8V9.5Z"/>';
      case "bloub":
      default:
        return '<rect x="5" y="7" width="26" height="23" rx="12"/>';
    }
  }

  function faceMarkup(mood) {
    if (mood === "asleep") {
      return '<path d="M11 19q2.5 2 5 0M20 19q2.5 2 5 0" stroke="currentColor" stroke-width="2" fill="none" stroke-linecap="round"/>';
    }
    if (mood === "failed") {
      return '<path d="m11 16 4 4m0-4-4 4M21 16l4 4m0-4-4 4" stroke="currentColor" stroke-width="2" stroke-linecap="round"/><path d="M14 24q4-2.5 8 0" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>';
    }
    if (mood === "responded") {
      return '<circle class="bot-eye" cx="13.5" cy="18" r="2" fill="currentColor"/><circle class="bot-eye" cx="22.5" cy="18" r="2" fill="currentColor"/><path d="M14 22.5q4 3.5 8 0" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>';
    }
    if (mood === "waiting") {
      return '<circle class="bot-eye" cx="13.5" cy="18" r="2.2" fill="currentColor"/><circle class="bot-eye" cx="22.5" cy="18" r="2.2" fill="currentColor"/><circle cx="18" cy="23.5" r="1.6" fill="currentColor"/>';
    }
    return '<circle class="bot-eye" cx="13.5" cy="18" r="2" fill="currentColor"/><circle class="bot-eye" cx="22.5" cy="18" r="2" fill="currentColor"/><path d="M15 23h6" stroke="currentColor" stroke-width="1.8" fill="none" stroke-linecap="round"/>';
  }

  const svgCache = new Map();
  // Use the character's own gradient for names, mentions and room membership.
  const accents = new Map(PALETTES.map(({ id }) => [
    id, document.getElementById(`bot-grad-${id}`)?.lastElementChild?.getAttribute("stop-color"),
  ]));
  const paletteOf = (appearance) => accents.has(appearance?.palette) ? appearance.palette : PALETTES[0].id;

  function tintByAvatar(el, appearance) {
    const accent = accents.get(paletteOf(appearance));
    el.classList.add("bots-identity");
    if (accent) el.style.setProperty("--bot-accent", accent);
    else el.style.removeProperty("--bot-accent");
  }

  function renderAvatar(el, appearance, large = false) {
    const shape = appearance?.shape || "bloub";
    const palette = paletteOf(appearance);
    const mood = appearance?.mood || "idle";
    const cls = large ? "bot-avatar is-lg" : "bot-avatar";
    const cacheKey = `${shape}:${palette}:${mood}`;

    if (el.dataset.avatarKey === cacheKey && el.className === cls) {
      return;
    }
    el.className = cls;
    el.dataset.avatarKey = cacheKey;
    el.setAttribute("data-mood", mood);
    el.setAttribute("aria-hidden", "true");

    let markup = svgCache.get(cacheKey);
    if (!markup) {
      const gradRef = `url(#bot-grad-${palette})`;
      markup =
        '<span class="bot-avatar-ring"></span>' +
        `<svg viewBox="0 0 36 36"><g fill="${gradRef}">${bodyPath(shape)}</g>${faceMarkup(mood)}</svg>`;
      svgCache.set(cacheKey, markup);
    }
    el.innerHTML = markup;
  }

  return { SHAPES, PALETTES, renderAvatar, tintByAvatar };
})();
