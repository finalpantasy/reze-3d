function renderSummary(report) {
  const summaryRoot = document.getElementById("summary");
  const coverageRoot = document.getElementById("coverage");
  if (!summaryRoot || !coverageRoot) return;

  const data = report && typeof report === "object" ? report : {};
  const asList = (value) => {
    if (Array.isArray(value)) return value;
    return typeof value === "string" && value.trim() ? [value] : [];
  };
  const asText = (value) => {
    if (typeof value === "string") return value.trim();
    if (typeof value === "number" && Number.isFinite(value)) return String(value);
    return "";
  };
  const countValue = (value) => {
    if (typeof value !== "number" || !Number.isFinite(value) || value < 0) return null;
    return Math.floor(value);
  };
  const make = (tag, className, text) => {
    const element = document.createElement(tag);
    if (className) element.className = className;
    if (text !== undefined) element.textContent = text;
    return element;
  };
  const appendText = (parent, tag, className, text) => {
    const element = make(tag, className, text);
    parent.appendChild(element);
    return element;
  };
  const addLazyList = (parent, label, items) => {
    const details = make("details", "reze-summary__details reze-summary__coverage-details");
    appendText(details, "summary", "reze-summary__details-summary", label);
    let rendered = false;
    details.addEventListener("toggle", () => {
      if (!details.open || rendered) return;
      rendered = true;
      const list = make("ul", "reze-summary__coverage-list");
      for (const item of items) appendText(list, "li", "", item);
      details.appendChild(list);
    });
    parent.appendChild(details);
  };
  const addLazyBrief = (parent, brief) => {
    const details = make("details", "reze-summary__details reze-summary__brief-details");
    appendText(details, "summary", "reze-summary__details-summary", "Brief result");
    let rendered = false;
    details.addEventListener("toggle", () => {
      if (!details.open || rendered) return;
      rendered = true;
      const text = appendText(details, "p", "reze-summary__brief-text", brief);
      text.tabIndex = 0;
    });
    parent.appendChild(details);
  };
  const skipped = asList(data.not_checked).map(asText).filter(Boolean);
  let allowedOverlaps = asList(data.allowed_overlaps);
  if (allowedOverlaps.length === 0) {
    allowedOverlaps = asList(data.allowed_depths).map((overlap) => {
      if (!overlap || typeof overlap !== "object") return asText(overlap);
      const pair = [asText(overlap.a), asText(overlap.b)].filter(Boolean).join(" and ");
      const depthText = typeof overlap.depth_mm === "number" && Number.isFinite(overlap.depth_mm)
        ? `${overlap.depth_mm.toFixed(2)} mm deep`
        : "";
      const clip = asText(overlap.clip);
      return [pair || "Allowed overlap", depthText, clip ? `in ${clip}` : ""].filter(Boolean).join(" · ");
    });
  }
  allowedOverlaps = allowedOverlaps.map((overlap) => {
    if (typeof overlap === "string") return overlap.trim();
    if (!overlap || typeof overlap !== "object") return asText(overlap);
    const pair = [asText(overlap.a), asText(overlap.b)].filter(Boolean).join(" and ");
    const depth = typeof overlap.depth_mm === "number" && Number.isFinite(overlap.depth_mm)
      ? `${overlap.depth_mm.toFixed(2)} mm deep`
      : "";
    const clip = asText(overlap.clip);
    return [pair || "Allowed overlap", depth, clip ? `in ${clip}` : ""].filter(Boolean).join(" · ");
  }).filter(Boolean);
  const allowedContacts = asList(data.allowed).map(asText).filter(Boolean);
  const errors = countValue(data.errors) ?? 0;
  const warnings = countValue(data.warnings) ?? 0;
  const briefFailed = countValue(data.expect?.failed) > 0;

  summaryRoot.replaceChildren();
  coverageRoot.replaceChildren();

  const heading = make("div", "reze-summary__heading");
  const status = make("div", `reze-summary__status reze-summary__status--${errors > 0 || briefFailed ? "error" : skipped.length > 0 ? "incomplete" : warnings > 0 ? "warning" : "pass"}`);
  status.setAttribute("role", "status");
  status.setAttribute("aria-live", "polite");
  let statusTitle = data.expect ? "Check passed" : "Geometry passed";
  let statusNote = "No errors or warnings were reported.";
  if (errors > 0) {
    statusTitle = "Errors found";
    statusNote = `${errors.toLocaleString()} ${errors === 1 ? "error was" : "errors were"} reported.`;
    if (skipped.length > 0) statusNote += ` ${skipped.length.toLocaleString()} ${skipped.length === 1 ? "check was" : "checks were"} skipped.`;
  } else if (skipped.length > 0) {
    statusTitle = "Check incomplete";
    statusNote = `No errors were reported, but ${skipped.length.toLocaleString()} ${skipped.length === 1 ? "check was" : "checks were"} skipped.`;
  } else if (warnings > 0) {
    statusTitle = "Warnings reported";
    statusNote = `No errors were reported. Review the ${warnings.toLocaleString()} ${warnings === 1 ? "warning" : "warnings"}.`;
  }
  if (briefFailed) {
    statusTitle = errors > 0 ? "Errors and failed brief" : "Brief failed";
    statusNote = asText(data.brief);
  }
  appendText(status, "span", "reze-summary__status-label", statusTitle);
  status.title = statusNote;
  heading.appendChild(status);
  summaryRoot.appendChild(heading);

  const counts = make("div", "reze-summary__counts");
  counts.setAttribute("role", "group");
  counts.setAttribute("aria-label", "Whole-model findings");
  const errorCard = make("div", "reze-summary__count reze-summary__count--error");
  appendText(errorCard, "span", "reze-summary__count-label", "Errors");
  appendText(errorCard, "strong", "reze-summary__count-value", errors.toLocaleString());
  counts.appendChild(errorCard);
  const warningCard = make("div", "reze-summary__count reze-summary__count--warning");
  appendText(warningCard, "span", "reze-summary__count-label", "Warnings");
  appendText(warningCard, "strong", "reze-summary__count-value", warnings.toLocaleString());
  counts.appendChild(warningCard);
  summaryRoot.appendChild(counts);

  const stats = [
    ["Triangles", countValue(data.triangles)],
    ["Moving parts", countValue(data.moving_parts)],
    ["Bones", countValue(data.bones)],
    ["Clips", countValue(data.clips)],
    ["Pairs checked", countValue(data.pairs)],
  ].filter(([, value]) => value !== null);
  const elapsed = typeof data.ms === "number" && Number.isFinite(data.ms) && data.ms >= 0 ? data.ms : null;
  if (elapsed !== null) {
    stats.push(["Check time", elapsed < 1000 ? `${Math.round(elapsed).toLocaleString()} ms` : `${(elapsed / 1000).toFixed(2)} s`]);
  }
  if (stats.length > 0) {
    const geometry = make("dl", "reze-summary__stats");
    geometry.setAttribute("aria-label", "Geometry and check statistics");
    for (const [label, value] of stats) {
      const item = make("div", "reze-summary__stat");
      appendText(item, "dt", "reze-summary__stat-label", label);
      appendText(item, "dd", "reze-summary__stat-value", typeof value === "number" ? value.toLocaleString() : value);
      geometry.appendChild(item);
    }
    summaryRoot.appendChild(geometry);
  }

  const brief = asText(data.brief);
  if (brief) addLazyBrief(summaryRoot, briefFailed ? asText(data.expect.text) : brief);
  else appendText(summaryRoot, "p", "reze-summary__brief-empty", "No brief was returned.");

  const coverageHeading = appendText(coverageRoot, "h2", "reze-summary__title", "Coverage and allowances");
  coverageHeading.id = "reze-coverage-title";
  appendText(
    coverageRoot,
    "p",
    `reze-summary__coverage-overview${skipped.length > 0 ? " reze-summary__coverage-overview--incomplete" : ""}`,
    `Skipped checks: ${skipped.length.toLocaleString()} · Allowed contacts (not checked): ${allowedContacts.length.toLocaleString()} · Allowed overlaps: ${allowedOverlaps.length.toLocaleString()}`,
  );
  if (skipped.length > 0) addLazyList(coverageRoot, `Skipped checks · ${skipped.length.toLocaleString()}`, skipped);
  if (allowedContacts.length > 0) addLazyList(coverageRoot, `Allowed contacts (not checked) · ${allowedContacts.length.toLocaleString()}`, allowedContacts);
  if (allowedOverlaps.length > 0) addLazyList(coverageRoot, `Allowed overlaps · ${allowedOverlaps.length.toLocaleString()}`, allowedOverlaps);
}
