(() => {
  const byId = (id) => document.getElementById(id);
  const dataNode = byId("data");
  const fileNode = byId("file");
  const search = byId("search");
  const severity = byId("severity");
  const kind = byId("kind");
  const previous = byId("prev");
  const next = byId("next");
  const reset = byId("reset");
  const copy = byId("copy");
  const count = byId("count");
  const feedback = byId("feedback");

  const say = (message) => {
    if (feedback) feedback.textContent = message;
  };

  if (!dataNode) {
    say("Report data is missing.");
    return;
  }

  let payload;
  try {
    payload = JSON.parse(dataNode.textContent || "{}");
  } catch (_) {
    say("Report data could not be read.");
    return;
  }

  const report = payload && payload.report && typeof payload.report === "object"
    ? payload.report
    : {};
  const findings = Array.isArray(report.findings)
    ? report.findings.filter((finding) => finding && typeof finding === "object")
    : [];

  if (fileNode) {
    const file = payload && typeof payload.file === "string" ? payload.file : "";
    if (fileNode.matches("input, textarea")) fileNode.value = file;
    else fileNode.textContent = file;
  }

  if (typeof renderSummary !== "function" ||
      typeof renderList !== "function" ||
      typeof renderDetail !== "function" ||
      typeof copyText !== "function") {
    say("Report helpers are unavailable.");
    return;
  }

  renderSummary(report);

  const ensureAllOption = (select) => {
    if (!select) return;
    const hasAll = Array.from(select.options).some((option) => option.value === "");
    if (hasAll) return;
    const option = document.createElement("option");
    option.value = "";
    option.textContent = "All";
    select.insertBefore(option, select.firstChild);
  };

  const fillOptions = (select, field) => {
    if (!select) return;
    ensureAllOption(select);
    const existing = new Set(Array.from(select.options, (option) => option.value));
    const values = Array.from(new Set(findings
      .map((finding) => finding[field])
      .filter((value) => typeof value === "string" && value.length > 0)))
      .sort((a, b) => a.localeCompare(b));

    for (const value of values) {
      if (existing.has(value)) continue;
      const option = document.createElement("option");
      option.value = value;
      option.textContent = value;
      select.appendChild(option);
    }
  };

  fillOptions(severity, "severity");
  fillOptions(kind, "kind");

  const textValue = (value) => value == null ? "" : String(value);
  const searchableText = (finding) => [
    finding.kind,
    finding.severity,
    finding.a,
    finding.b,
    finding.clip,
    finding.message,
    finding.fix,
    finding.time_s,
    finding.worst_time_s,
    finding.depth_mm,
    finding.over_deg,
    Array.isArray(finding.at) ? finding.at.join(" ") : finding.at,
  ].map(textValue).join(" ").toLowerCase();

  let rows = [];
  let selected = -1;

  const filteredFindings = () => {
    const query = search ? search.value.trim().toLowerCase() : "";
    const wantedSeverity = severity ? severity.value : "";
    const wantedKind = kind ? kind.value : "";
    return findings.filter((finding) => {
      if (wantedSeverity && finding.severity !== wantedSeverity) return false;
      if (wantedKind && finding.kind !== wantedKind) return false;
      return !query || searchableText(finding).includes(query);
    });
  };

  let selectRow;
  const emptyMessage = findings.length ? "No findings match the current filters." : "This report has no findings.";
  const renderSelection = () => {
    renderDetail(selected >= 0 ? rows[selected] : null);

    if (count) {
      count.textContent = `Showing ${rows.length} of ${findings.length} ${findings.length === 1 ? "finding" : "findings"}.`;
    }
    if (previous) previous.disabled = selected <= 0;
    if (next) next.disabled = selected < 0 || selected >= rows.length - 1;
    if (copy) copy.disabled = selected < 0;

    if (rows.length === 0) say(emptyMessage);
    else say(`Finding ${selected + 1} of ${rows.length} selected.`);
  };

  function choose(index) {
    const rowIndex = Number(index);
    if (!Number.isInteger(rowIndex) || rowIndex < 0 || rowIndex >= rows.length) return;
    selected = rowIndex;
    renderSelection();
  }

  const refresh = () => {
    const oldFinding = selected >= 0 ? rows[selected] : null;
    rows = filteredFindings();
    if (rows.length === 0) selected = -1;
    else {
      const kept = oldFinding ? rows.indexOf(oldFinding) : -1;
      selected = kept >= 0 ? kept : 0;
    }
    selectRow = renderList(rows, selected, choose, emptyMessage);
    renderSelection();
  };

  const move = (step) => {
    const destination = selected + step;
    if (destination < 0 || destination >= rows.length) return;
    selectRow(destination, false);
  };

  const clearOneFilter = (filter) => {
    if (!filter || !filter.value) return false;
    filter.value = "";
    refresh();
    return true;
  };

  const clearFilters = (focusSearch) => {
    if (search) search.value = "";
    if (severity) severity.value = "";
    if (kind) kind.value = "";
    refresh();
    if (focusSearch && search) search.focus();
    say("Filters cleared.");
  };

  const copySelected = async () => {
    const finding = selected >= 0 ? rows[selected] : null;
    if (!finding) {
      say("Select a finding to copy.");
      return;
    }

    let value;
    try {
      value = String(copyText(finding));
    } catch (_) {
      say("Finding text could not be prepared.");
      return;
    }

    try {
      if (navigator.clipboard && typeof navigator.clipboard.writeText === "function") {
        await navigator.clipboard.writeText(value);
        say("Finding copied.");
        return;
      }
    } catch (_) {
      // The local selection fallback below also works for offline file views.
    }

    const priorFocus = document.activeElement;
    const field = document.createElement("textarea");
    field.value = value;
    field.setAttribute("readonly", "");
    field.style.position = "fixed";
    field.style.opacity = "0";
    document.body.appendChild(field);
    let copied = false;
    try {
      field.focus();
      field.select();
      copied = document.execCommand("copy");
    } catch (_) {
      copied = false;
    } finally {
      field.remove();
      if (priorFocus && typeof priorFocus.focus === "function") priorFocus.focus();
    }
    say(copied ? "Finding copied." : "Copy is unavailable in this browser.");
  };

  if (search) search.addEventListener("input", refresh);
  if (severity) severity.addEventListener("change", refresh);
  if (kind) kind.addEventListener("change", refresh);
  if (previous) previous.addEventListener("click", () => move(-1));
  if (next) next.addEventListener("click", () => move(1));
  if (reset) reset.addEventListener("click", () => clearFilters(true));
  if (copy) copy.addEventListener("click", () => { void copySelected(); });

  document.addEventListener("keydown", (event) => {
    if (event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
    const target = event.target;
    const control = target instanceof Element &&
      (target.matches("input, textarea, select, button:not(.finding-row)") || target.isContentEditable ||
        target.closest("[contenteditable='true']") !== null);

    if (event.key === "Escape") {
      if (target === search && clearOneFilter(search)) event.preventDefault();
      else if (target === severity && clearOneFilter(severity)) event.preventDefault();
      else if (target === kind && clearOneFilter(kind)) event.preventDefault();
      return;
    }

    if (control) return;
    if (event.key === "/" && search) {
      event.preventDefault();
      search.focus();
      search.select();
    } else if (event.key.toLowerCase() === "j") {
      event.preventDefault();
      move(1);
    } else if (event.key.toLowerCase() === "k") {
      event.preventDefault();
      move(-1);
    }
  });

  refresh();
})();
