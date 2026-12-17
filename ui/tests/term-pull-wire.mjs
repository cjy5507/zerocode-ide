/* The pull's compact wire (`zerocode_pty::wire`, t-193402) from the window's side.
 *
 * One answer holding every shape a frame can take lives in a fixture both halves read
 * (crates/zerocode-pty/tests/fixtures/term-pull-wire.json): the crate's test pins the bytes
 * the engine writes for it, and this check decodes those bytes with the window's own
 * `decodePulledFrames` and asks for the very JSON the answer is. A pull answered in them
 * paints; the JSON every stub answers still reads; anything else is refused, so a pull
 * that cannot be read fails into its resync rather than painting half a frame.
 *
 * `encodePulledFrames` is the same spelling written from a JSON answer — the harness's
 * hand for answers the fixture does not hold (the throughput check's dense screen). It is
 * held to the engine's bytes here, on the fixture, before anything trusts it. */
import { readFileSync } from "node:fs";

export const termPullWireGolden = () => JSON.parse(readFileSync(
  new URL("../../crates/zerocode-pty/tests/fixtures/term-pull-wire.json", import.meta.url), "utf8"));

export function encodePulledFrames(answer) {
  let out = new Uint8Array(1024);
  let at = 0;
  const u8 = (value) => {
    if (at === out.length) {
      const grown = new Uint8Array(out.length * 2);
      grown.set(out);
      out = grown;
    }
    out[at] = value & 255;
    at += 1;
  };
  const u16 = (value) => {
    u8(value);
    u8(value >> 8);
  };
  const u32 = (value) => {
    u16(value % 65536);
    u16(Math.floor(value / 65536));
  };
  const str = (text) => {
    const bytes = new TextEncoder().encode(text);
    u32(bytes.length);
    for (const byte of bytes) u8(byte);
  };
  const list = (items, write) => {
    u32(items.length);
    for (const item of items) write(item);
  };
  const kind = (color) => (color === undefined ? 0 : color.indexed !== undefined ? 1 : 2);
  const color = (value) => {
    if (value === undefined) return;
    if (value.indexed !== undefined) u8(value.indexed);
    else for (const part of value.rgb) u8(part);
  };
  const style = (dress) => {
    let flags = (kind(dress.fg) << 8) | (kind(dress.bg) << 10) | (dress.link === undefined ? 0 : 0x80);
    ["bold", "dim", "italic", "underline", "reverse", "strike", "blink"].forEach((name, bit) => {
      if (dress[name]) flags |= 1 << bit;
    });
    u16(flags);
    color(dress.fg);
    color(dress.bg);
    if (dress.link !== undefined) u32(dress.link);
  };
  const row = (one) => {
    u16(one.index);
    u8((one.wrap === undefined ? 0 : 1) | (one.fold === undefined ? 0 : 2));
    if (one.wrap !== undefined) u16(one.wrap);
    if (one.fold !== undefined) {
      u32(one.fold.id);
      u8(["header", "teaser", "body"].indexOf(one.fold.role));
    }
    str(one.text);
    list(one.runs ?? [], ([from, len, dress]) => {
      u16(from);
      u16(len);
      style(dress);
    });
    list(one.zw ?? [], ([col, riders]) => {
      u16(col);
      str(riders);
    });
  };
  const frame = (delta) => {
    let flags = delta.title === null ? 0 : 0x40;
    ["full", "alt_screen", "cursor_visible", "mouse_sgr", "focus_reporting", "bell"].forEach((name, bit) => {
      if (delta[name]) flags |= 1 << bit;
    });
    u16(flags);
    u8(["off", "click", "drag", "motion"].indexOf(delta.mouse_tracking));
    u32(delta.scrolled_lines);
    const shift = delta.view_shift ?? 0;
    u32(shift < 0 ? shift + 2 ** 32 : shift);
    for (const value of [...delta.cursor, ...delta.size, delta.view_offset, delta.scrollback_len, delta.scrollback_trimmed ?? 0]) {
      u32(value);
    }
    if (delta.title !== null) str(delta.title);
    list(delta.row_lines ?? [], u32);
    list(delta.links ?? [], ([id, uri]) => {
      u32(id);
      str(uri);
    });
    list(delta.folds ?? [], (fold) => {
      u32(fold.id);
      u8(fold.collapsed ? 1 : 0);
      str(fold.summary);
    });
    list(delta.rows, row);
  };
  for (const byte of [0x5a, 0x43, 0x42, 0x54, 1]) u8(byte);
  list(answer.screens, (screen) => {
    u32(screen.term);
    list(screen.frames, frame);
  });
  list(answer.missing, u32);
  return out.slice(0, at);
}

export const encodePulledFramesSource = encodePulledFrames.toString();

export async function testTermPullWire(page, ok) {
  const golden = termPullWireGolden();
  const seen = await page.evaluate(async ({ hex, answer, encoderSource }) => {
    const encode = new Function(`return (${encoderSource})`)();
    const bytes = new Uint8Array(hex.match(/../g).map((pair) => Number.parseInt(pair, 16)));
    // Equal as `JSON.parse` would make them, whatever order the keys were written in.
    const canon = (value) => JSON.stringify(value, (key, held) => (held && typeof held === "object" && !Array.isArray(held)
      ? Object.fromEntries(Object.entries(held).sort(([one], [two]) => (one < two ? -1 : 1)))
      : held));
    const reads = (input) => {
      try {
        return canon(decodePulledFrames(input)) === canon(answer);
      } catch (error) {
        return String(error);
      }
    };
    const refuses = (input) => {
      try {
        decodePulledFrames(input);
        return false;
      } catch {
        return true;
      }
    };
    const shifted = new Uint8Array(bytes.length + 3);
    shifted.set(bytes, 3);
    const changed = (at, value) => {
      const copy = bytes.slice();
      copy[at] = value;
      return copy;
    };
    const longer = new Uint8Array(bytes.length + 1);
    longer.set(bytes);
    const seen = {
      bytes: bytes.length,
      encoderIsTheEngines: Array.from(encode(answer), (byte) => byte.toString(16).padStart(2, "0")).join("") === hex,
      arrayBuffer: reads(bytes.slice().buffer),
      offsetView: reads(shifted.subarray(3)),
      json: reads(new TextEncoder().encode(JSON.stringify(answer)).buffer),
      refused: {
        empty: refuses(new Uint8Array(0)),
        cut: refuses(bytes.slice(0, bytes.length - 1)),
        cutString: refuses(bytes.slice(0, 40)),
        magic: refuses(changed(0, 0x5b)),
        version: refuses(changed(4, 2)),
        trailing: refuses(longer),
      },
    };

    // And a pull answered in them paints: the first screen of the answer, addressed to a
    // terminal this window reads. Its two frames are a full screen and then a view moved
    // two rows back into history, which leaves the teaser on top and the first row at the
    // bottom; the answer's other shell is read by nobody here and is skipped.
    const term = await openTermTab({ placement: "tab" });
    await syncWatchedTerms();
    const view = termViews.get(term);
    const addressed = bytes.slice();
    new DataView(addressed.buffer).setUint32(9, term, true);
    const prior = window.__ANSWER__.term_pull;
    window.__ANSWER__.term_pull = () => {
      window.__ANSWER__.term_pull = prior;
      return addressed.buffer;
    };
    const pulled = await awaitTermPull();
    await new Promise((done) => requestAnimationFrame(done));
    const rows = [...view.pre.querySelectorAll(".term-row")].map((node) => node.textContent);
    seen.painted = {
      decoded: pulled?.screens?.[0]?.term === term && pulled.screens[0].frames.length === 2,
      rows,
      resync: termPull.resync,
    };
    return seen;
  }, { hex: golden.binary, answer: golden.answer, encoderSource: encodePulledFramesSource });

  ok(
    "term-pull-wire: the engine's bytes decode into the very JSON they stand for — from an ArrayBuffer, from a view with an offset — and JSON still reads",
    seen.arrayBuffer === true && seen.offsetView === true && seen.json === true,
    JSON.stringify(seen),
  );
  ok(
    "term-pull-wire: an empty, cut, foreign, newer or overlong answer is refused, so the pull resyncs instead of painting half a frame",
    Object.values(seen.refused).every(Boolean),
    JSON.stringify(seen.refused),
  );
  ok(
    "term-pull-wire: the harness's encoder writes the engine's bytes for the same answer",
    seen.encoderIsTheEngines,
    `${seen.bytes} B`,
  );
  const [top, , bottom] = seen.painted.rows;
  ok(
    "term-pull-wire: a pull answered in the compact wire paints its frames in order",
    seen.painted.decoded && seen.painted.resync === false
      && top?.includes("+3 lines") && bottom?.startsWith("가 e"),
    JSON.stringify(seen.painted),
  );
}
