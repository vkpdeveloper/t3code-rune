// Changes elements of the page by hand, in the page only. Runs like pick.js: one question at a time,
// answered as text. What it changed stays known here until `forget`, a reload or another page.
(ask) => {
  const TEXT = 2000;
  const NAMES = {
    height: "height", space: "margin-top", background: "background-color", color: "color",
    size: "font-size",
  };
  const parts = (window.__t3Adjust ??= new Map());
  const round = (number) => Math.round(number * 100) / 100;
  const place = (box) => [box.left, box.top, box.width, box.height].map(round);

  const shows = (element) => {
    const box = element.getBoundingClientRect();
    if (box.width < 2 || box.height < 2) return false;
    if (getComputedStyle(element).visibility !== "visible") return false;
    for (let node = element; node; node = node.parentElement ?? node.getRootNode().host) {
      if (Number(getComputedStyle(node).opacity) < 0.05) return false;
    }
    return true;
  };

  const at = (root, x, y) => {
    for (const hit of root.elementsFromPoint(x, y)) {
      // A shadow tree also names what is around it.
      if (hit.getRootNode() !== root) continue;
      const inner = hit.shadowRoot && at(hit.shadowRoot, x, y);
      if (inner) return inner;
      let whole = hit;
      while (whole.ownerSVGElement) whole = whole.ownerSVGElement;
      const page = whole === document.documentElement || whole === document.body;
      if (!page && shows(whole)) return whole;
    }
    return null;
  };

  // The one run of text the element holds itself, next to an icon at most.
  const run = (element) => {
    if (/^(input|textarea|select|option|script|style|svg)$/i.test(element.tagName)) return [];
    const nodes = [];
    let ended = false;
    for (const node of element.childNodes) {
      if (node.nodeType === Node.ELEMENT_NODE) ended = nodes.length > 0;
      if (node.nodeType !== Node.TEXT_NODE) continue;
      const blank = !node.data.trim();
      if (ended && !blank) return [];
      if (!ended && (!blank || nodes.length)) nodes.push(node);
    }
    return nodes;
  };
  const joined = (nodes) => nodes.map((node) => node.data).join("");
  const plain = (text) => text.replace(/\s+/g, " ").trim();
  const words = (element) => {
    const nodes = run(element);
    if (!nodes.length) return null;
    const text = joined(nodes);
    const kept = /^(pre|break-spaces)/.test(getComputedStyle(element).whiteSpace);
    if (text.length > TEXT || (kept && text.trim().includes("\n"))) return null;
    return plain(text);
  };

  // Newer notations, such as oklch, are only turned into a color to show by drawing with them.
  const hex = (css) => {
    let [red, green, blue, alpha = 1] =
      (/^rgba?\(([\d., ]+)\)$/.exec(css)?.[1] ?? "").split(",").map(Number);
    if (blue === undefined) {
      const brush = document.createElement("canvas").getContext("2d", { willReadFrequently: true });
      if (!brush || !CSS.supports("color", css)) return null;
      brush.canvas.width = brush.canvas.height = 1;
      brush.fillStyle = css;
      brush.fillRect(0, 0, 1, 1);
      [red, green, blue, alpha] = brush.getImageData(0, 0, 1, 1).data;
      alpha /= 255;
    }
    if (alpha < 0.05) return null;
    return `#${[red, green, blue].map((it) => Math.round(it).toString(16).padStart(2, "0")).join("")}`;
  };
  const color = (css) => ({ css, hex: hex(css) });

  const values = (element) => {
    const style = getComputedStyle(element);
    const replaced = /^(img|video|canvas|svg|iframe|input|textarea|select)$/i.test(element.tagName);
    const inline = style.display === "inline" && !replaced;
    const has = run(element).length > 0;
    const px = (value) => (Number.isFinite(parseFloat(value)) ? round(parseFloat(value)) : null);
    return {
      height: inline ? null : px(style.height),
      space: inline || style.display.startsWith("table-") ? null : px(style.marginTop),
      background: color(style.backgroundColor),
      color: has ? color(style.color) : null,
      size: has ? px(style.fontSize) : null,
    };
  };

  // The colors and text sizes the page uses most, with the element's own among them.
  const palette = (element) => {
    const colors = new Map();
    const sizes = new Map();
    const count = (map, key, by) => map.set(key, (map.get(key) ?? 0) + by);
    const own = values(element);
    const all = Array.from(document.querySelectorAll("body, body *")).slice(0, 3000);
    for (const node of all) {
      if (!node.getClientRects().length) continue;
      const style = getComputedStyle(node);
      if (style.visibility !== "visible") continue;
      count(colors, style.backgroundColor, 1);
      if (!run(node).length) continue;
      count(colors, style.color, 1);
      count(sizes, round(parseFloat(style.fontSize)), 1);
    }
    for (const it of [own.background, own.color]) if (it) count(colors, it.css, 1e6);
    if (own.size) count(sizes, own.size, 1e6);
    const most = (map) => [...map].sort((a, b) => b[1] - a[1]).map(([key]) => key);
    const found = new Map();
    for (const css of most(colors)) {
      const it = color(css);
      if (it.hex && !found.has(it.hex)) found.set(it.hex, it);
      if (found.size === 8) break;
    }
    const light = ({ hex }) =>
      [1, 3, 5].reduce((sum, from) => sum + parseInt(hex.slice(from, from + 2), 16), 0);
    return {
      colors: [...found.values()].sort((a, b) => light(b) - light(a)),
      sizes: most(sizes).slice(0, 6).sort((a, b) => a - b),
    };
  };

  const step = (node) => {
    // Generated ids are other ones after a reload.
    if (node.id && node.id.length <= 60 && !/[:«»]/.test(node.id)) return `#${CSS.escape(node.id)}`;
    const name = CSS.escape(node.tagName.toLowerCase());
    const alike = node.parentElement
      ? Array.from(node.parentElement.children).filter((it) => it.tagName === node.tagName)
      : [node];
    return alike.length > 1 ? `${name}:nth-of-type(${alike.indexOf(node) + 1})` : name;
  };
  const selector = (element) => {
    const root = element.getRootNode();
    let path = "";
    for (let node = element; node; node = node.parentElement) {
      path = path ? `${step(node)} > ${path}` : step(node);
      if (root.querySelectorAll(path).length === 1) break;
    }
    return path;
  };

  // Development builds write it on the element, or keep it where only a page's own scripts look.
  const source = (element) => {
    const read = (name) => element.getAttribute(name);
    const line = read("data-astro-source-loc") ?? read("data-inspector-line");
    const file = read("data-source-file") ?? read("data-astro-source-file") ??
      read("data-inspector-relative-path") ?? read("data-source") ?? read("data-loc");
    if (file) return line ? `${file}:${line}` : file;
    const fiber = element[Object.keys(element).find((key) => key.startsWith("__reactFiber$"))];
    const told = fiber?._debugSource ?? element.__svelte_meta?.loc;
    if (told) return [told.fileName ?? told.file, told.lineNumber ?? told.line].join(":");
    const vue = element.__vueParentComponent?.type?.__file;
    if (vue) return vue;
    const called = String(fiber?._debugStack?.stack ?? "").split("\n").map((call) =>
      /(?:https?:\/\/[^/]+|\(app-pages-browser\)\/\.)\/([^?:)]+\.(?:[jt]sx|vue|svelte))/.exec(call)?.[1]);
    return called.find((path) => path && !path.includes("node_modules")) ?? null;
  };

  const look = (id) => {
    const element = parts.get(id)?.element;
    if (!element?.isConnected) return null;
    return { id, rect: place(element.getBoundingClientRect()), text: words(element), ...values(element) };
  };

  const known = (element) => [...parts].find(([, part]) => part.element === element)?.[0];
  const meet = (id, element) => {
    parts.set(id, { element, was: new Map(), bare: !element.hasAttribute("style"), nodes: null });
  };

  // The computed value is only the new one at once without a transition on the way to it.
  const calmly = (element, change) => {
    const { style } = element;
    const [value, priority] =
      [style.getPropertyValue("transition"), style.getPropertyPriority("transition")];
    style.setProperty("transition", "none", "important");
    change(style);
    getComputedStyle(element).height;
    style.removeProperty("transition");
    if (value) style.setProperty("transition", value, priority);
  };

  const write = (part, text, typing) => {
    const nodes = part.nodes?.every(([node]) => node.parentNode === part.element)
      ? part.nodes.map(([node]) => node)
      : run(part.element);
    if (!nodes.length) return;
    if (!part.nodes || part.nodes[0][0] !== nodes[0]) {
      part.nodes = nodes.map((node) => [node, node.data]);
    }
    const whole = part.nodes.map(([, data]) => data).join("");
    // A space at the end takes no room on a page, and the caret would seem stuck.
    const shown = typing ? text.replace(/^ | $| (?= )/g, "\u00a0") : text;
    const data = /^\s*/.exec(whole)[0] + shown + (/\S(\s*)$/.exec(whole)?.[1] ?? "");
    if (nodes[0].data !== data) nodes[0].data = data;
    for (const node of nodes.slice(1)) if (node.data) node.data = "";
  };

  const set = (id, name, value, typing) => {
    const part = parts.get(id);
    if (!part?.element.isConnected) return;
    if (name === "text") return write(part, value, typing);
    const property = NAMES[name];
    calmly(part.element, (style) => {
      if (!part.was.has(property)) {
        const was = [style.getPropertyValue(property), style.getPropertyPriority(property)];
        part.was.set(property, was);
      }
      const css = typeof value === "number" ? `${value}px` : value;
      style.setProperty(property, css, "important");
    });
  };

  const undo = (id, name) => {
    const part = parts.get(id);
    if (!part) return;
    if (name === "text") {
      for (const [node, data] of part.nodes ?? []) node.data = data;
      part.nodes = null;
      return;
    }
    const was = part.was.get(NAMES[name]);
    if (!was) return;
    calmly(part.element, (style) => {
      style.removeProperty(NAMES[name]);
      if (was[0]) style.setProperty(NAMES[name], ...was);
    });
    part.was.delete(NAMES[name]);
    if (part.bare && !part.element.style.length) {
      // Chromium only takes away an attribute that it has written out.
      part.element.setAttribute("style", "");
      part.element.removeAttribute("style");
    }
  };

  // Where the caret and the selection are drawn. `from` and `to` count from the first letter.
  const caret = (id, from, to) => {
    const { element, nodes } = parts.get(id);
    const node = nodes[0][0];
    const lead = /^\s*/.exec(nodes.map(([, data]) => data).join(""))[0].length;
    const range = document.createRange();
    const boxes = (start, end) => {
      range.setStart(node, Math.max(0, Math.min(start, node.length)));
      range.setEnd(node, Math.max(0, Math.min(end, node.length)));
      return Array.from(range.getClientRects()).filter((box) => box.height > 0);
    };
    const edge = lead + to;
    const before = to > 0 && boxes(edge - 1, edge).pop();
    const after = !before && boxes(edge, edge + 1)[0];
    const style = getComputedStyle(element);
    const box = element.getBoundingClientRect();
    const high = parseFloat(style.fontSize) * 1.2;
    const middle = /center/.test(style.textAlign) ? box.left + box.width / 2
      : box.left + parseFloat(style.paddingLeft);
    return {
      caret: before ? place({ left: before.right, top: before.top, width: 0, height: before.height })
        : after ? place({ left: after.left, top: after.top, width: 0, height: after.height })
        : place({ left: middle, top: box.top + (box.height - high) / 2, width: 0, height: high }),
      marked: from === to ? []
        : boxes(lead + Math.min(from, to), lead + Math.max(from, to)).slice(0, 40).map(place),
    };
  };

  const letter = (id, x, y) => {
    const { nodes } = parts.get(id);
    const hit = document.caretPositionFromPoint?.(x, y);
    const old = hit ? null : document.caretRangeFromPoint?.(x, y);
    const [node, offset] = hit ? [hit.offsetNode, hit.offset] : [old?.startContainer, old?.startOffset];
    const length = words(parts.get(id).element)?.length ?? 0;
    if (node !== nodes[0][0]) return length;
    const lead = /^\s*/.exec(nodes.map(([, data]) => data).join(""))[0].length;
    return Math.max(0, Math.min(offset - lead, length));
  };

  const same = (part, element) => {
    if (!element || element.tagName.toLowerCase() !== part.tag) return false;
    if (part.words === null) return true;
    const now = words(element);
    return now === part.words || part.changes.some(([name, after]) => name === "text" && now === after);
  };
  const find = (part) => {
    const kept = parts.get(part.id)?.element;
    if (kept?.isConnected) return kept;
    try {
      const element = document.querySelector(part.selector);
      return same(part, element) ? element : null;
    } catch {
      return null;
    }
  };

  const scroll = (x, y, dx, dy) => {
    for (let node = at(document, x, y); node; node = node.parentElement ?? node.getRootNode().host) {
      if (node === document.body || node === document.documentElement) break;
      const style = getComputedStyle(node);
      const [left, top] = [node.scrollLeft, node.scrollTop];
      if (/auto|scroll/.test(style.overflowX + style.overflowY)) {
        node.scrollBy({ left: dx, top: dy, behavior: "instant" });
      }
      if (node.scrollLeft !== left || node.scrollTop !== top) return;
    }
    window.scrollBy({ left: dx, top: dy, behavior: "instant" });
  };

  const answers = {
    over: () => {
      const element = at(document, ask.x, ask.y);
      return element && { rect: place(element.getBoundingClientRect()) };
    },
    pick: () => {
      const element = at(document, ask.x, ask.y);
      if (!element) return null;
      const id = known(element) ?? ask.id;
      if (!parts.has(id)) meet(id, element);
      return {
        ...look(id),
        tag: element.tagName.toLowerCase(),
        role: element.getAttribute("role"),
        name: element.getAttribute("aria-label") ?? element.getAttribute("alt"),
        words: (element.innerText ?? "").slice(0, 200),
        selector: selector(element),
        source: source(element),
        palette: palette(element),
      };
    },
    // Starts typing at a point, with everything marked, or at the end.
    edit: () => {
      const now = look(ask.id);
      if (!now || now.text === null) return null;
      write(parts.get(ask.id), now.text, true);
      const to = ask.all || ask.x === undefined ? now.text.length : letter(ask.id, ask.x, ask.y);
      const from = ask.all ? 0 : to;
      return { ...now, from, to, ...caret(ask.id, from, to) };
    },
    caret: () => look(ask.id) && parts.get(ask.id).nodes && caret(ask.id, ask.from, ask.to),
    set: () => {
      set(ask.id, ask.name, ask.value, ask.to !== undefined);
      const now = look(ask.id);
      const typing = now && ask.to !== undefined && parts.get(ask.id).nodes;
      return now && { ...now, ...(typing ? caret(ask.id, ask.from, ask.to) : {}) };
    },
    undo: () => {
      for (const [id, name] of ask.changes) undo(id, name);
      return look(ask.id) ?? {};
    },
    look: () => look(ask.id),
    scroll: () => {
      scroll(ask.x, ask.y, ask.dx, ask.dy);
      return look(ask.id) ?? {};
    },
    where: () => ({ rects: ask.ids.map((id) => look(id)?.rect).filter(Boolean) }),
    // After a reload, or when the page was drawn anew.
    restore: () => {
      const missing = [];
      for (const part of ask.parts) {
        const element = find(part);
        if (!element) {
          missing.push(part.id);
          continue;
        }
        if (parts.get(part.id)?.element !== element) meet(part.id, element);
        for (const [name, after, before] of part.changes) {
          if (name !== "text" || words(element) === before) set(part.id, name, after);
        }
      }
      return { missing };
    },
    forget: () => {
      parts.clear();
      return {};
    },
  };
  const answer = answers[ask.do]?.();
  return answer ? JSON.stringify(answer) : null;
};
