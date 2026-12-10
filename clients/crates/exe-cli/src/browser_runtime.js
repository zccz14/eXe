(() => {
  const VERSION = 1;
  if (globalThis.__exeBrowser && globalThis.__exeBrowser.version === VERSION) {
    return;
  }

  const INTERACTIVE_ROLES = new Set([
    "button",
    "link",
    "textbox",
    "searchbox",
    "combobox",
    "listbox",
    "option",
    "checkbox",
    "radio",
    "switch",
    "tab",
    "menuitem",
    "menuitemcheckbox",
    "menuitemradio",
    "slider",
    "spinbutton",
    "treeitem",
  ]);

  const state = {
    refs: new Map(),
  };

  function normText(value, maxLen = 100) {
    const clean = String(value ?? "").replace(/\s+/g, " ").trim();
    if (clean.length <= maxLen) return clean;
    return clean.slice(0, Math.max(0, maxLen - 1)) + "…";
  }

  function quote(value) {
    return JSON.stringify(value);
  }

  function isVisible(el) {
    if (!el || !el.isConnected) return false;
    const tag = el.tagName ? el.tagName.toLowerCase() : "";
    if (tag === "option") return true;
    const win = el.ownerDocument && el.ownerDocument.defaultView;
    if (!win) return false;
    const style = win.getComputedStyle(el);
    if (!style) return false;
    if (style.display === "none" || style.visibility === "hidden" || style.opacity === "0") {
      return false;
    }
    const rect = el.getBoundingClientRect();
    return rect.width > 0 && rect.height > 0;
  }

  function implicitRole(el) {
    const explicit = (el.getAttribute("role") || "").trim().toLowerCase();
    if (explicit) return explicit;
    const tag = el.tagName.toLowerCase();
    if (tag === "a" && el.hasAttribute("href")) return "link";
    if (tag === "button" || tag === "summary") return "button";
    if (tag === "textarea") return "textbox";
    if (tag === "select") return el.multiple || el.size > 1 ? "listbox" : "combobox";
    if (tag === "option") return "option";
    if (tag === "input") {
      const type = (el.getAttribute("type") || "text").toLowerCase();
      if (type === "checkbox") return "checkbox";
      if (type === "radio") return "radio";
      if (type === "button" || type === "submit" || type === "reset") return "button";
      if (type === "search") return "searchbox";
      if (type === "range") return "slider";
      if (type === "number") return "spinbutton";
      return "textbox";
    }
    if (el.isContentEditable) return "textbox";
    return tag;
  }

  function isInteractive(el) {
    const tag = el.tagName.toLowerCase();
    if (tag === "input") {
      return (el.getAttribute("type") || "text").toLowerCase() !== "hidden";
    }
    if (tag === "button" || tag === "select" || tag === "textarea" || tag === "summary") {
      return true;
    }
    if (tag === "a" && el.hasAttribute("href")) return true;
    if (el.isContentEditable) return true;
    const explicit = (el.getAttribute("role") || "").trim().toLowerCase();
    if (INTERACTIVE_ROLES.has(explicit)) return true;
    if (el.hasAttribute("onclick")) return true;
    const tabIndex = el.getAttribute("tabindex");
    if (tabIndex !== null && tabIndex !== "" && Number(tabIndex) >= 0) return true;
    return false;
  }

  function labelTextFor(el) {
    const doc = el.ownerDocument;
    if (!doc) return "";
    const labelledBy = (el.getAttribute("aria-labelledby") || "").trim();
    if (labelledBy) {
      const parts = labelledBy
        .split(/\s+/)
        .map((id) => doc.getElementById(id))
        .filter(Boolean)
        .map((node) => node.textContent || "");
      const joined = normText(parts.join(" "));
      if (joined) return joined;
    }
    const ariaLabel = normText(el.getAttribute("aria-label") || "");
    if (ariaLabel) return ariaLabel;

    if (el.labels && el.labels.length > 0) {
      const text = normText(
        Array.from(el.labels)
          .map((label) => label.textContent || "")
          .join(" ")
      );
      if (text) return text;
    }
    const id = el.getAttribute("id");
    if (id) {
      const label = doc.querySelector(`label[for=${CSS.escape(id)}]`);
      if (label) {
        const text = normText(label.textContent || "");
        if (text) return text;
      }
    }
    const wrapping = el.closest("label");
    if (wrapping) {
      const text = normText(wrapping.textContent || "");
      if (text) return text;
    }
    return "";
  }

  function accessibleName(el) {
    const fromLabel = labelTextFor(el);
    if (fromLabel) return fromLabel;
    const alt = normText(el.getAttribute("alt") || "");
    if (alt) return alt;
    const title = normText(el.getAttribute("title") || "");
    if (title) return title;
    const tag = el.tagName.toLowerCase();
    if (tag === "input") {
      const type = (el.getAttribute("type") || "text").toLowerCase();
      if (type === "button" || type === "submit" || type === "reset") {
        const val = normText(el.value || "");
        if (val) return val;
      }
      const placeholder = normText(el.getAttribute("placeholder") || "");
      if (placeholder) return placeholder;
    }
    if (tag === "textarea") {
      const placeholder = normText(el.getAttribute("placeholder") || "");
      if (placeholder) return placeholder;
    }
    return normText(el.innerText || el.textContent || "");
  }

  function isDisabled(el) {
    return Boolean(el.disabled) || el.getAttribute("aria-disabled") === "true";
  }

  function elementValue(el) {
    const tag = el.tagName.toLowerCase();
    if (tag === "input") {
      const type = (el.getAttribute("type") || "text").toLowerCase();
      if (type === "checkbox" || type === "radio" || type === "button" || type === "submit" || type === "reset") {
        return null;
      }
      if (type === "password") {
        return el.value ? "[redacted]" : "";
      }
      return normText(el.value || "", 80);
    }
    if (tag === "textarea") {
      return normText(el.value || "", 80);
    }
    if (tag === "select") {
      const selected = el.selectedOptions && el.selectedOptions[0];
      return normText(selected ? selected.textContent || selected.value : el.value || "", 80);
    }
    if (el.isContentEditable) {
      return normText(el.innerText || el.textContent || "", 80);
    }
    return null;
  }

  function collectElements(root, out) {
    if (!root) return;
    const stack = [root];
    while (stack.length > 0) {
      const node = stack.pop();
      if (node.nodeType === 1) {
        out.push(node);
        if (node.shadowRoot) {
          stack.push(node.shadowRoot);
        }
        if (node.tagName === "IFRAME") {
          try {
            if (node.contentDocument && node.contentDocument.documentElement) {
              stack.push(node.contentDocument.documentElement);
            }
          } catch {
            // Cross-origin iframe is inaccessible from the host document.
          }
        }
      }
      const children = node.children;
      if (children && children.length > 0) {
        for (let i = children.length - 1; i >= 0; i -= 1) {
          stack.push(children[i]);
        }
      }
    }
  }

  function queryDeepAll(selector, root = document) {
    const matches = [];
    const visited = new Set();
    const roots = [root];
    while (roots.length > 0) {
      const current = roots.pop();
      if (!current || visited.has(current)) continue;
      visited.add(current);
      if (typeof current.querySelectorAll === "function") {
        for (const el of current.querySelectorAll(selector)) {
          matches.push(el);
        }
      }
      const all = typeof current.querySelectorAll === "function" ? current.querySelectorAll("*") : [];
      for (const el of all) {
        if (el.shadowRoot) roots.push(el.shadowRoot);
        if (el.tagName === "IFRAME") {
          try {
            if (el.contentDocument) roots.push(el.contentDocument);
          } catch {
            // Cross-origin iframe.
          }
        }
      }
    }
    return matches;
  }

  function formatElementLine(ref, el) {
    const role = implicitRole(el);
    const name = accessibleName(el);
    const parts = [ref, role];
    if (name) parts.push(quote(name));

    const tag = el.tagName.toLowerCase();
    const type = tag === "input" ? (el.getAttribute("type") || "text").toLowerCase() : "";
    if (role === "checkbox" || role === "radio" || role === "switch" || type === "checkbox" || type === "radio") {
      const checked = el.checked === true || el.getAttribute("aria-checked") === "true";
      parts.push(checked ? "checked" : "unchecked");
    }
    if (isDisabled(el)) parts.push("disabled");
    if (el.readOnly || el.getAttribute("aria-readonly") === "true") parts.push("readonly");
    if (el.required || el.getAttribute("aria-required") === "true") parts.push("required");

    const expanded = el.getAttribute("aria-expanded");
    if (expanded === "true") parts.push("expanded");
    else if (expanded === "false") parts.push("collapsed");

    if (el.getAttribute("aria-selected") === "true" || (tag === "option" && el.selected)) {
      parts.push("selected");
    }

    const value = elementValue(el);
    if (value !== null && value !== "") {
      parts.push(`value=${quote(value)}`);
    } else if (tag === "input" || tag === "textarea") {
      const placeholder = normText(el.getAttribute("placeholder") || "", 60);
      if (placeholder && placeholder !== name) {
        parts.push(`placeholder=${quote(placeholder)}`);
      }
    }

    if (tag === "a" && el.hasAttribute("href")) {
      const href = normText(el.href || el.getAttribute("href") || "", 120);
      if (href) parts.push(`href=${quote(href)}`);
    }

    return parts.join(" ");
  }

  function inspect(opts = {}) {
    const limit = Math.max(1, Math.min(500, Number(opts.limit || 120)));
    const filterText = typeof opts.text === "string" ? opts.text.trim().toLowerCase() : "";
    const rootSelector = typeof opts.selector === "string" && opts.selector.trim() ? opts.selector.trim() : null;

    let root = document.documentElement || document;
    if (rootSelector) {
      const found = queryDeepAll(rootSelector)[0];
      if (!found) {
        throw new Error(`inspect root selector not found: ${rootSelector}`);
      }
      root = found;
    }

    const all = [];
    collectElements(root, all);

    const interactive = [];
    for (const el of all) {
      if (!isInteractive(el) || !isVisible(el)) continue;
      if (filterText) {
        const haystack = [
          implicitRole(el),
          accessibleName(el),
          elementValue(el) || "",
          el.getAttribute("placeholder") || "",
          el.getAttribute("href") || "",
        ]
          .join(" ")
          .toLowerCase();
        if (!haystack.includes(filterText)) continue;
      }
      interactive.push(el);
    }

    state.refs.clear();
    const total = interactive.length;
    const shownCount = Math.min(total, limit);
    const lines = [];
    for (let i = 0; i < shownCount; i += 1) {
      const ref = `e${i + 1}`;
      const el = interactive[i];
      state.refs.set(ref, el);
      lines.push(formatElementLine(ref, el));
    }
    const remaining = total - shownCount;
    const truncated = remaining > 0;
    if (truncated) {
      lines.push(`... (truncated: ${remaining} more elements; narrow with selector or text)`);
    }

    return {
      url: location.href,
      title: document.title || "",
      total,
      shown: shownCount,
      truncated,
      remaining,
      lines: lines.join("\n"),
    };
  }

  function matchString(actual, expected, exact) {
    const left = normText(actual, 400);
    const right = normText(expected, 400);
    if (exact) return left === right;
    return left.toLowerCase().includes(right.toLowerCase());
  }

  function findMatches(spec) {
    if (!spec || typeof spec !== "object") {
      throw new Error("target locator must be an object");
    }
    if (typeof spec.ref === "string" && spec.ref.trim()) {
      const ref = spec.ref.trim();
      const el = state.refs.get(ref);
      if (!el || !el.isConnected) {
        throw new Error(`element ref "${ref}" is not found or detached; call inspect again`);
      }
      return [el];
    }
    if (typeof spec.selector === "string" && spec.selector.trim()) {
      return queryDeepAll(spec.selector.trim());
    }

    const all = [];
    collectElements(document.documentElement || document, all);
    const exact = spec.exact === true;

    if (typeof spec.role === "string" && spec.role.trim()) {
      const wantedRole = spec.role.trim().toLowerCase();
      const wantedName = typeof spec.name === "string" && spec.name.length > 0 ? spec.name : null;
      return all.filter((el) => {
        if (!isVisible(el)) return false;
        if (implicitRole(el) !== wantedRole) return false;
        if (wantedName !== null && !matchString(accessibleName(el), wantedName, exact)) {
          return false;
        }
        return true;
      });
    }

    if (typeof spec.label === "string" && spec.label.trim()) {
      return all.filter((el) => {
        if (!isVisible(el)) return false;
        const label = labelTextFor(el) || el.getAttribute("placeholder") || "";
        return label.length > 0 && matchString(label, spec.label, exact);
      });
    }

    if (typeof spec.placeholder === "string" && spec.placeholder.trim()) {
      return all.filter((el) => {
        if (!isVisible(el)) return false;
        const ph = el.getAttribute("placeholder") || "";
        return ph.length > 0 && matchString(ph, spec.placeholder, exact);
      });
    }

    if (typeof spec.target_text === "string" && spec.target_text.trim()) {
      const candidates = all.filter((el) => {
        if (!isVisible(el)) return false;
        const text = el.innerText || el.textContent || "";
        return text.length > 0 && matchString(text, spec.target_text, exact);
      });
      // Prefer the deepest matching elements so clicking a label doesn't click <body>.
      return candidates.filter(
        (el) => !candidates.some((other) => other !== el && el.contains(other))
      );
    }

    throw new Error("target requires one of: ref, selector, role, label, placeholder, or target_text");
  }

  function resolveTarget(spec) {
    const matches = findMatches(spec);
    const nth = Number.isInteger(spec.nth) && spec.nth >= 0 ? spec.nth : 0;
    const el = matches[nth];
    if (!el) {
      throw new Error(`no element matched target ${JSON.stringify(spec)} (found ${matches.length})`);
    }
    return el;
  }

  function clickElement(el) {
    if (isDisabled(el)) {
      throw new Error(`element is disabled: ${implicitRole(el)} ${quote(accessibleName(el))}`);
    }
    el.scrollIntoView({ block: "center", inline: "center" });
    el.focus?.();
    const rect = el.getBoundingClientRect();
    const cx = rect.left + rect.width / 2;
    const cy = rect.top + rect.height / 2;
    for (const type of ["pointerdown", "mousedown", "pointerup", "mouseup"]) {
      el.dispatchEvent(new MouseEvent(type, { bubbles: true, cancelable: true, clientX: cx, clientY: cy }));
    }
    el.click();
    return {
      clicked: true,
      role: implicitRole(el),
      name: accessibleName(el),
      url: location.href,
    };
  }

  function setNativeValue(el, value) {
    const proto = Object.getPrototypeOf(el);
    const descriptor = proto && Object.getOwnPropertyDescriptor(proto, "value");
    if (descriptor && typeof descriptor.set === "function") {
      descriptor.set.call(el, value);
    } else {
      el.value = value;
    }
  }

  function fillElement(el, text, clear = true) {
    if (isDisabled(el)) {
      throw new Error(`element is disabled: ${implicitRole(el)} ${quote(accessibleName(el))}`);
    }
    el.scrollIntoView({ block: "center", inline: "center" });
    el.focus?.();
    if (el.isContentEditable) {
      el.textContent = clear ? text : (el.textContent || "") + text;
    } else {
      const next = clear ? text : String(el.value ?? "") + text;
      setNativeValue(el, next);
    }
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return {
      typed: true,
      role: implicitRole(el),
      name: accessibleName(el),
      length: text.length,
    };
  }

  function selectOptionElement(el, wanted) {
    if (el.tagName.toLowerCase() !== "select") {
      throw new Error(`select requires a <select> element, got <${el.tagName.toLowerCase()}>`);
    }
    if (isDisabled(el)) {
      throw new Error(`select element is disabled: ${quote(accessibleName(el))}`);
    }
    const target = String(wanted);
    const options = Array.from(el.options || []);
    const match =
      options.find((opt) => opt.value === target) ||
      options.find((opt) => normText(opt.textContent || "") === normText(target));
    if (!match) {
      throw new Error(`option ${quote(target)} not found in select ${quote(accessibleName(el))}`);
    }
    el.value = match.value;
    match.selected = true;
    el.dispatchEvent(new Event("input", { bubbles: true }));
    el.dispatchEvent(new Event("change", { bubbles: true }));
    return {
      selected: true,
      value: match.value,
      label: normText(match.textContent || ""),
    };
  }

  function focusElement(el) {
    el.scrollIntoView({ block: "center", inline: "center" });
    el.focus?.();
    return { focused: true, role: implicitRole(el), name: accessibleName(el) };
  }

  function sleep(ms) {
    return new Promise((resolve) => setTimeout(resolve, ms));
  }

  async function waitForMatch(spec, options = {}) {
    const timeout = Math.max(0, Number(options.timeout ?? 5000));
    const stateWanted = options.state || "visible";
    const deadline = Date.now() + timeout;
    const nth = Number.isInteger(spec.nth) && spec.nth >= 0 ? spec.nth : 0;

    while (true) {
      let el = null;
      try {
        el = findMatches(spec)[nth] || null;
      } catch (err) {
        if (spec.ref) throw err;
      }
      const visible = el ? isVisible(el) : false;
      if (stateWanted === "attached" && el) return el;
      if (stateWanted === "visible" && visible) return el;
      if (stateWanted === "hidden" && !visible) return null;
      if (stateWanted === "detached" && !el) return null;
      if (Date.now() >= deadline) {
        throw new Error(`timed out after ${timeout}ms waiting for ${JSON.stringify(spec)} to be ${stateWanted}`);
      }
      await sleep(50);
    }
  }

  function makeLocator(spec) {
    return {
      first() {
        return makeLocator({ ...spec, nth: 0 });
      },
      nth(index) {
        return makeLocator({ ...spec, nth: index });
      },
      async count() {
        return findMatches(spec).length;
      },
      async waitFor(options) {
        await waitForMatch(spec, options);
      },
      async click(options) {
        const el = await waitForMatch(spec, options);
        return clickElement(el);
      },
      async fill(text, options) {
        const el = await waitForMatch(spec, options);
        return fillElement(el, String(text), true);
      },
      async type(text, options) {
        const el = await waitForMatch(spec, options);
        return fillElement(el, String(text), false);
      },
      async selectOption(value, options) {
        const el = await waitForMatch(spec, options);
        return selectOptionElement(el, value);
      },
      async press(key, options) {
        const el = await waitForMatch(spec, options);
        focusElement(el);
        for (const type of ["keydown", "keyup"]) {
          el.dispatchEvent(new KeyboardEvent(type, { key, bubbles: true, cancelable: true }));
        }
        return { pressed: true, key };
      },
      async textContent(options) {
        const el = await waitForMatch(spec, { state: "attached", ...options });
        return el.textContent;
      },
      async innerText(options) {
        const el = await waitForMatch(spec, options);
        return el.innerText;
      },
      async inputValue(options) {
        const el = await waitForMatch(spec, { state: "attached", ...options });
        return el.value ?? "";
      },
      async getAttribute(name, options) {
        const el = await waitForMatch(spec, { state: "attached", ...options });
        return el.getAttribute(name);
      },
      async isVisible() {
        const matches = findMatches(spec);
        const nth = Number.isInteger(spec.nth) && spec.nth >= 0 ? spec.nth : 0;
        return Boolean(matches[nth] && isVisible(matches[nth]));
      },
      async isChecked() {
        const el = resolveTarget(spec);
        return el.checked === true || el.getAttribute("aria-checked") === "true";
      },
      async isDisabled() {
        const el = resolveTarget(spec);
        return isDisabled(el);
      },
      async allTextContents() {
        return findMatches(spec).map((el) => normText(el.textContent || "", 400));
      },
    };
  }

  function createPage() {
    return {
      url: () => location.href,
      title: () => document.title || "",
      byRef: (ref) => makeLocator({ ref }),
      locator: (selector) => makeLocator({ selector }),
      getByRole: (role, opts = {}) => makeLocator({ role, name: opts.name, exact: opts.exact }),
      getByLabel: (label, opts = {}) => makeLocator({ label, exact: opts.exact }),
      getByPlaceholder: (placeholder, opts = {}) => makeLocator({ placeholder, exact: opts.exact }),
      getByText: (target_text, opts = {}) => makeLocator({ target_text, exact: opts.exact }),
      waitForTimeout: (ms) => sleep(Math.max(0, Number(ms || 0))),
      waitForSelector: (selector, opts = {}) => waitForMatch({ selector }, opts),
      inspect: (opts = {}) => inspect(opts),
    };
  }

  globalThis.__exeBrowser = {
    version: VERSION,
    inspect,
    click(spec) {
      return clickElement(resolveTarget(spec));
    },
    fill(spec, text, clear = true) {
      return fillElement(resolveTarget(spec), text, clear);
    },
    selectOption(spec, value) {
      return selectOptionElement(resolveTarget(spec), value);
    },
    focus(spec) {
      return focusElement(resolveTarget(spec));
    },
    createPage,
  };
})();
