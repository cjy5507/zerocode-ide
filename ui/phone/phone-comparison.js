/* The model supplies data only. All rendering, arithmetic and controls are
 * local. No generated markup, action names, expressions or URLs are run. */
self.phoneComparison = (() => {
  "use strict";
  const pictures = new Map([...document.querySelectorAll('meta[name="comparison-art"]')].map(meta =>
    [meta.dataset.id, { image: meta.content, state: meta.dataset.state }]));
  const selections = new WeakMap();
  // Keep a choice legible as a button and as a single removable context chip.
  const plain = (v, limit) => typeof v === "string" && v.trim() && v.length <= limit &&
    !/[\u0000-\u001f\u007f-\u009f\u2028-\u202e\u2066-\u2069]/.test(v);
  const amount = n => typeof n === "number" && Number.isFinite(n) && Math.abs(n) <= Number.MAX_SAFE_INTEGER;

  function parse(source) {
    let data;
    try { data = JSON.parse(source); } catch { return null; }
    if (!plain(data?.title, 80) || !Array.isArray(data.choices)) return null;
    const { choices, note, unit, limit } = data;
    // At most two short rows on a phone. Larger datasets belong in a chart.
    if (choices.length < 2 || choices.length > 6 || note != null && !plain(note, 240)) return null;
    if (unit != null && !plain(unit, 24)) return null;
    if (limit != null && (!plain(limit.label, 48) || !amount(limit.value))) return null;
    const measured = limit != null || choices.some(item => item?.value != null);
    const labels = new Set();
    for (const choice of choices) {
      if (!plain(choice?.label, 48) || labels.has(choice.label.trim())) return null;
      labels.add(choice.label.trim());
      if (measured && !amount(choice.value)) return null;
      if (choice.result != null && !plain(choice.result, 500)) return null;
      if (!measured && !choice.result) return null;
    }
    return { ...data, measured };
  }

  function comparison(source, { node, button, t }) {
    const data = parse(source);
    if (!data) return null;
    const { title, choices, limit, note, measured } = data;
    const unit = data.unit ?? "";
    const format = new Intl.NumberFormat(document.documentElement.lang || undefined, { maximumSignificantDigits: 15 });
    const number = value => format.format(value) + unit;
    const result = node("div", "work-comparison-answer");
    result.setAttribute("aria-live", "polite");
    result.setAttribute("aria-atomic", "true");
    const art = node("div", "work-comparison-art");
    const controls = node("div", "work-comparison-controls");
    controls.setAttribute("role", "group");
    controls.setAttribute("aria-label", title);
    const label = node("figcaption", "", title);
    const card = node("figure", "work-comparison", label, art, controls, result);
    if (note) card.append(node("small", "work-sub", note));
    const values = measured ? choices.map(item => item.value) : [];
    if (limit) values.push(limit.value);
    const low = Math.min(0, ...values), span = Math.max(0, ...values) - low;
    const position = value => span ? (value - low) / span * 100 : 0;

    function meter(name, value, selected) {
      const bar = node("i");
      bar.style.marginInlineStart = position(Math.min(value, 0)) + "%";
      bar.style.width = Math.abs(position(value) - position(0)) + "%";
      const row = node("div", "work-comparison-bar",
        node("span", "", name), node("span", "", bar), node("b", "", number(value)));
      row.classList.toggle("work-selected", selected);
      return row;
    }

    let index = 0;
    function choose(i, user) {
      index = i;
      const option = choices[i];
      const difference = limit ? option.value - limit.value : null;
      const state = !limit ? "" : difference > 0 ? "over" : difference < 0 ? "under" : "equal";
      const picture = pictures.get(option.art);
      const illustrated = !!picture && picture.state === state && option.value > 0 && limit.value > 0;
      art.classList.toggle("work-illustrated", illustrated);
      art.hidden = !measured;
      if (illustrated) {
        const img = node("img");
        img.src = picture.image;
        img.alt = option.label;
        art.replaceChildren(img);
      } else if (measured) {
        const rows = limit ? [option, limit] : choices;
        art.replaceChildren(...rows.map(item => meter(item.label, item.value, item === option)));
      }
      [...controls.children].forEach((b, j) => b.setAttribute("aria-pressed", String(i === j)));
      const fields = [];
      if (limit) {
        const text = t("compare." + state, { target: limit.label, amount: number(Math.abs(difference)) });
        fields.push(node("strong", "work-comparison-delta", text),
          node("span", "work-sub", option.label + " " + number(option.value) + " · " + limit.label + " " + number(limit.value)));
      }
      if (option.result) fields.push(node("p", "", option.result));
      result.dataset.state = state;
      result.replaceChildren(...fields);
      if (user) {
        // Only this visible, quoted choice can go into a follow-up. The
        // model's description, result and other fields never become a draft.
        const summary = title + " · " + option.label + (measured ? " (" + number(option.value) + ")" : "");
        card.picked?.(i, summary);
      }
    }
    choices.forEach((option, i) => controls.append(button("", option.label, e => choose(i, e.isTrusted))));
    card.showChoice = i => choose(i, false);
    card.currentChoice = () => index;
    choose(0, false);
    return card;
  }

  // Chat and the house may display the same answer. Share the selected
  // index by turn identity, never by text or provider.
  comparison.attach = (container, turn, root, onChange) => {
    const cards = container.querySelectorAll(".work-comparison");
    if (!cards.length) return;
    if (!selections.has(turn)) selections.set(turn, []);
    const saved = selections.get(turn);
    cards.forEach((card, i) => {
      if (!saved[i]) saved[i] = {index: card.currentChoice()};
      const value = saved[i];
      card.choice = value;
      if (card.currentChoice() !== value.index) card.showChoice(value.index);
      card.picked = (index, summary) => {
        if (!root.contains(card)) return;
        value.index = index;
        for (const other of root.querySelectorAll(".work-comparison")) {
          if (other !== card && other.choice === value) other.showChoice(index);
        }
        onChange(summary);
      };
    });
  };
  return comparison;
})();
