function renderList(rows, selected, choose, emptyMessage) {
  const host = document.getElementById("list");
  if (!host) return;

  const findings = Array.isArray(rows) ? rows : [];
  const previousScrollTop = host.scrollTop;
  const hadListFocus = host.contains(document.activeElement);
  // This element survives filter changes. Never keep a previous list's closures.
  host.onkeydown = host.onscroll = null;
  host.replaceChildren();

  if (findings.length === 0) {
    host.setAttribute("role", "region");
    host.setAttribute("aria-label", "Inspection findings");
    host.tabIndex = -1;
    const empty = document.createElement("div");
    empty.className = "finding-empty";
    empty.setAttribute("role", "status");
    empty.setAttribute("aria-live", "polite");
    empty.textContent = emptyMessage;
    host.appendChild(empty);
    return;
  }

  const selectedIndex = Number.isInteger(selected) && selected >= 0 && selected < findings.length ? selected : -1;
  const rowHeight = 116;
  const maxRows = 64;
  const overscan = 4;
  let activeIndex = selectedIndex;
  let focusIndex = selectedIndex >= 0 ? selectedIndex : 0;
  let renderedStart = -1;
  let renderedEnd = -1;

  const viewport = host;
  viewport.setAttribute("role", "listbox");
  viewport.setAttribute("aria-label", `Findings, ${findings.length} total`);
  viewport.tabIndex = -1;
  const windowLayer = document.createElement("div");
  windowLayer.className = "finding-window";
  host.appendChild(windowLayer);

  function clampScrollTop(value) {
    const height = viewport.clientHeight || rowHeight * 8;
    const maxTop = Math.max(0, findings.length * rowHeight - height);
    return Math.max(0, Math.min(maxTop, value));
  }

  function bringIntoView(index) {
    const height = viewport.clientHeight || rowHeight * 8;
    let top = clampScrollTop(viewport.scrollTop);
    const rowTop = index * rowHeight;
    if (rowTop < top) top = rowTop;
    else if (rowTop + rowHeight > top + height) top = rowTop + rowHeight - height;
    viewport.scrollTop = clampScrollTop(top);
  }

  function text(value, fallback) {
    return typeof value === "string" && value.trim() ? value.trim() : fallback;
  }

  function contextFor(row) {
    const bits = [];
    const clip = typeof row.clip === "string" && row.clip ? row.clip : "rest pose";
    const time = Number.isFinite(row.time_s) ? `${row.time_s.toFixed(2)} s` : "";
    const worst = Number.isFinite(row.worst_time_s) ? `${row.worst_time_s.toFixed(2)} s` : "";
    if (clip !== "rest pose" && time) {
      bits.push(row.time_is_witness ? `${clip} · witness at ${time}` : `${clip} · at ${time}`);
      if (worst && worst !== time) bits.push(`worst at ${worst}`);
    } else {
      bits.push(clip);
    }

    if (Array.isArray(row.at) && row.at.length >= 3 && row.at.slice(0, 3).every(Number.isFinite)) {
      bits.push(`(${row.at.slice(0, 3).map((value) => value.toFixed(3)).join(", ")}) m`);
    }
    if (Number.isFinite(row.depth_mm) && row.depth_mm > 0) bits.push(`${row.depth_mm.toFixed(2)} mm`);
    if (Number.isFinite(row.over_deg) && row.over_deg > 0) bits.push(`${row.over_deg.toFixed(2)}° over`);
    return bits.join(" · ");
  }

  function updateVisibleSelection() {
    for (const option of viewport.querySelectorAll("[data-finding-index]")) {
      const index = Number(option.dataset.findingIndex);
      const isSelected = index === activeIndex;
      option.setAttribute("aria-selected", String(isSelected));
      option.tabIndex = index === focusIndex ? 0 : -1;
    }
  }

  function drawWindow(force) {
    const height = viewport.clientHeight || rowHeight * 8;
    const visibleRows = Math.ceil(height / rowHeight);
    const count = Math.min(maxRows, Math.max(visibleRows + overscan * 2, 12));
    const maxStart = Math.max(0, findings.length - count);
    const start = Math.max(0, Math.min(maxStart, Math.floor(viewport.scrollTop / rowHeight) - overscan));
    const end = Math.min(findings.length, start + count);
    if (!force && start === renderedStart && end === renderedEnd) return;

    const focused = viewport.contains(document.activeElement)
      ? document.activeElement.closest("[data-finding-index]")
      : null;
    const focusedIndex = focused ? Number(focused.dataset.findingIndex) : -1;
    const restoreFocus = focusedIndex >= 0;
    if (restoreFocus && (focusedIndex < start || focusedIndex >= end)) {
      focusIndex = Math.max(start, Math.min(end - 1, focusedIndex));
    } else if (restoreFocus) {
      focusIndex = focusedIndex;
    } else if (focusIndex < start || focusIndex >= end) {
      focusIndex = activeIndex >= start && activeIndex < end ? activeIndex : start;
    }

    const fragment = document.createDocumentFragment();
    const top = document.createElement("div");
    top.className = "finding-spacer";
    top.setAttribute("aria-hidden", "true");
    top.style.height = `${start * rowHeight}px`;
    fragment.appendChild(top);

    for (let index = start; index < end; index += 1) {
      const row = findings[index] && typeof findings[index] === "object" ? findings[index] : {};
      const severity = row.severity === "warning" ? "warning" : "error";
      const kind = text(row.kind, "finding");
      const firstPart = text(row.a, "Unspecified part");
      const secondPart = text(row.b, "");
      const subject = secondPart ? `${firstPart} ↔ ${secondPart}` : firstPart;
      const message = text(row.message, "No description available.");
      const fix = text(row.fix, "");
      const context = contextFor(row);

      const option = document.createElement("button");
      option.type = "button";
      option.className = `finding-row finding-row--${severity}`;
      option.setAttribute("role", "option");
      option.setAttribute("aria-posinset", String(index + 1));
      option.setAttribute("aria-setsize", String(findings.length));
      option.setAttribute("aria-selected", String(index === activeIndex));
      option.setAttribute(
        "aria-label",
        `${severity}, ${kind}. ${subject}. ${message}${fix ? `. Fix: ${fix}` : ""}${context ? `. ${context}` : ""}`,
      );
      option.dataset.findingIndex = String(index);
      option.tabIndex = index === focusIndex ? 0 : -1;

      const heading = document.createElement("span");
      heading.className = "finding-row__heading";
      const severityLabel = document.createElement("span");
      severityLabel.className = "finding-row__severity";
      severityLabel.textContent = severity === "warning" ? "Warning" : "Error";
      const kindLabel = document.createElement("span");
      kindLabel.className = "finding-row__kind";
      kindLabel.textContent = kind;
      heading.append(severityLabel, kindLabel);

      const subjectLabel = document.createElement("span");
      subjectLabel.className = "finding-row__subject";
      subjectLabel.textContent = subject;
      const messageLabel = document.createElement("span");
      messageLabel.className = "finding-row__message";
      messageLabel.textContent = message;
      const contextLabel = document.createElement("span");
      contextLabel.className = "finding-row__context";
      contextLabel.textContent = context;
      option.title = fix ? `${message} Fix: ${fix}` : message;
      option.append(heading, subjectLabel, messageLabel, contextLabel);
      option.addEventListener("focus", () => {
        focusIndex = index;
      });
      option.addEventListener("click", () => select(index, true));
      fragment.appendChild(option);
    }

    const bottom = document.createElement("div");
    bottom.className = "finding-spacer";
    bottom.setAttribute("aria-hidden", "true");
    bottom.style.height = `${(findings.length - end) * rowHeight}px`;
    fragment.appendChild(bottom);
    windowLayer.replaceChildren(fragment);
    renderedStart = start;
    renderedEnd = end;

    if (restoreFocus) {
      const nextFocus = viewport.querySelector(`[data-finding-index="${focusIndex}"]`);
      if (nextFocus) nextFocus.focus({ preventScroll: true });
    }
  }

  function select(index, focusOption) {
    if (!Number.isInteger(index) || index < 0 || index >= findings.length) return;
    activeIndex = index;
    bringIntoView(index);
    drawWindow(false);
    focusIndex = index;
    updateVisibleSelection();
    if (focusOption) {
      const option = viewport.querySelector(`[data-finding-index="${index}"]`);
      if (option) option.focus({ preventScroll: true });
    }
    if (typeof choose === "function") choose(index);
  }

  viewport.onkeydown = (event) => {
    if (event.altKey || event.ctrlKey || event.metaKey || findings.length === 0) return;
    const focused = event.target.closest("[data-finding-index]");
    const focusedIndex = focused ? Number(focused.dataset.findingIndex) : -1;
    const base = activeIndex >= 0 ? activeIndex : focusedIndex;
    const page = Math.max(1, Math.floor((viewport.clientHeight || rowHeight * 8) / rowHeight) - 1);
    let next = -1;
    switch (event.key) {
      case "ArrowDown": next = Math.min(findings.length - 1, base < 0 ? 0 : base + 1); break;
      case "ArrowUp": next = Math.max(0, base < 0 ? 0 : base - 1); break;
      case "PageDown": next = Math.min(findings.length - 1, Math.max(0, base) + page); break;
      case "PageUp": next = Math.max(0, Math.max(0, base) - page); break;
      case "Home": next = 0; break;
      case "End": next = findings.length - 1; break;
      case "j": case "J": next = Math.min(findings.length - 1, base < 0 ? 0 : base + 1); break;
      case "k": case "K": next = Math.max(0, base < 0 ? 0 : base - 1); break;
      default: return;
    }
    event.preventDefault();
    select(next, true);
  };

  viewport.onscroll = () => drawWindow(false);

  drawWindow(true);
  viewport.scrollTop = clampScrollTop(previousScrollTop);
  if (selectedIndex >= 0) bringIntoView(selectedIndex);
  drawWindow(false);
  if (hadListFocus && selectedIndex >= 0) {
    const selectedOption = viewport.querySelector(`[data-finding-index="${selectedIndex}"]`);
    if (selectedOption) selectedOption.focus({ preventScroll: true });
  }
  return select;
}
