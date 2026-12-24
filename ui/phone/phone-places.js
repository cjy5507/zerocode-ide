/* The map under an answer that names places. The page knows which answer that
 * is and how many it names. The phone hands it the picture, the names and where
 * each one stands, and a press hands back only a number. */
self.phonePlaces = (() => {
  "use strict";

  class AnswerPlaces extends HTMLElement {
    connectedCallback() {
      this.theme = new MutationObserver(() => void this.paint());
      this.theme.observe(document.documentElement, { attributes: true, attributeFilter: ["data-theme"] });
      // A long conversation may hold many maps: only one in view asks for its own.
      this.sight = new IntersectionObserver((seen) => {
        this.seen = seen.at(-1).isIntersecting;
        void this.paint();
      });
      this.sight.observe(this);
    }

    disconnectedCallback() {
      this.theme.disconnect();
      this.sight.disconnect();
    }

    async paint() {
      const look = document.documentElement.dataset.theme;
      if (!this.seen || look === this.look) return;
      this.look = look;
      const width = Math.round(this.clientWidth), height = Math.round(width / 2);
      const map = await this.ask({ width, height, dark: look !== "light" });
      // The theme turned meanwhile, or the picture on show still serves.
      if (this.look !== look || !map && this.querySelector("img")) return;
      this.replaceChildren(...(map ? this.drawn(map, width, height) : this.missing()));
    }

    drawn({ image, places }, width, height) {
      const { node, button, once, t } = this.tools;
      const press = (how, place) => once((event) => {
        if (event.isTrusted) void this.open(how, place);
      });
      const number = (i) => node("span", "work-places-number", String(i + 1));
      const picture = node("img");
      picture.alt = t("places.map", { n: places.length });
      picture.src = "data:image/jpeg;base64," + image;
      const map = node("div", "work-places-map", picture,
        button("work-icon work-places-all", t("places.all"), press("maps"), "expand", true));
      const rows = places.map((one, i) => {
        // A finger may take the pin; a screen reader takes the row, which
        // does the same and says more.
        const pin = button("work-places-pin", "", press("card", one.place));
        pin.append(number(i));
        pin.tabIndex = -1;
        pin.setAttribute("aria-hidden", "true");
        pin.style.left = one.x / width * 100 + "%";
        pin.style.top = one.y / height * 100 + "%";
        pin.style.zIndex = places.length - i;
        map.append(pin);
        const open = button("work-places-open", "", press("card", one.place));
        open.append(number(i), node("span", "work-body", node("strong", "", one.name), node("small", "", one.address)));
        const row = node("div", "work-places-row", open);
        if (one.call) row.append(button("work-icon", t("places.call", { name: one.name }), press("call", one.place), "call", true));
        return row;
      });
      return [map, ...rows];
    }

    missing() {
      const { node, button, t } = this.tools;
      return [node("div", "work-places-row", node("span", "work-body work-sub", t("places.failed")),
        button("work-link", t("places.retry"), (event) => {
          event.currentTarget.disabled = true;
          this.look = null;
          void this.paint();
        }))];
    }
  }
  customElements.define("answer-places", AnswerPlaces);

  /* `ask` gets the picture for a size and a theme, null when there is none.
   * `open` takes how, and the number of the place unless it is all of them. */
  return (count, tools, { ask, open }) => {
    const { node } = tools;
    // The room it will fill, so nothing moves when it comes.
    const card = node("answer-places", "", node("div", "work-places-map"),
      ...Array.from({ length: count }, () => node("div", "work-places-row")));
    return Object.assign(card, { tools, ask, open });
  };
})();
