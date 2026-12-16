/* File tabs, Markdown and Bots use the same native image and diagram replies.
 * Geometry comes from Rust. Labels enter only as text. */
function imageFileSource(image) {
  return `data:${image.mime};base64,${image.data}`;
}

const SVG_NS = "http://www.w3.org/2000/svg";

/* Marks are drawn in the order Rust listed them, and each is one element.
 *
 * The `default` is a return rather than a throw: a mark kind added to the Rust
 * side before this one learns it should cost that one shape, not the diagram. */
function markNode(mark) {
  if (mark.mark === "rect") {
    const node = document.createElementNS(SVG_NS, "rect");
    node.setAttribute("x", mark.x);
    node.setAttribute("y", mark.y);
    node.setAttribute("width", mark.width);
    node.setAttribute("height", mark.height);
    if (mark.radius > 0) node.setAttribute("rx", mark.radius);
    node.setAttribute("class", mark.class);
    return node;
  }
  if (mark.mark === "polygon" || mark.mark === "polyline") {
    const node = document.createElementNS(SVG_NS, mark.mark);
    node.setAttribute("points", mark.points.map((point) => point.join(",")).join(" "));
    node.setAttribute("class", mark.class);
    return node;
  }
  if (mark.mark === "text") {
    const node = document.createElementNS(SVG_NS, "text");
    node.setAttribute("x", mark.x);
    node.setAttribute("y", mark.y);
    node.setAttribute("text-anchor", mark.anchor === "start" ? "start" : "middle");
    node.setAttribute("class", mark.class);
    // The one way a label enters the document.
    node.textContent = mark.text;
    return node;
  }
  return null;
}

/* Let the stylesheet size labels against the original drawing width. */
function diagramNode(drawing) {
  const svg = document.createElementNS(SVG_NS, "svg");
  svg.setAttribute("viewBox", `0 0 ${drawing.width} ${drawing.height}`);
  svg.setAttribute("width", drawing.width);
  svg.setAttribute("height", drawing.height);
  svg.setAttribute("role", "img");
  svg.setAttribute("class", "mmd");
  svg.style.setProperty("--mmd-width", drawing.width);
  for (const mark of drawing.marks) {
    const node = markNode(mark);
    if (node) svg.appendChild(node);
  }
  return svg;
}
