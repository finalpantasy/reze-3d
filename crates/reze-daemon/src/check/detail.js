(function () {
  "use strict";

  function detailElement(tag, className, text) {
    const node = document.createElement(tag);
    if (className) node.className = className;
    if (text !== undefined) node.textContent = text;
    return node;
  }

  function detailString(value) {
    return typeof value === "string" ? value.trim() : "";
  }

  function detailNumber(value) {
    return typeof value === "number" && Number.isFinite(value) ? value : null;
  }

  function detailFormat(value, places) {
    const rounded = Number(value.toFixed(places));
    return (Object.is(rounded, -0) ? 0 : rounded).toFixed(places);
  }

  function detailWhen(finding) {
    const clip = detailString(finding.clip);
    if (!clip) return "Rest pose";

    const time = detailNumber(finding.time_s);
    const worst = detailNumber(finding.worst_time_s);
    const isWitness = finding.time_is_witness === true;
    const kind = detailString(finding.kind).toLowerCase();
    const timeLabel = isWitness ? "Witness at" : kind === "unproven" ? "Unresolved at" : "At";
    const parts = ["Clip: " + clip];
    if (time !== null) {
      parts.push(timeLabel + " " + detailFormat(time, 2) + " s");
    }
    if (worst !== null && (time === null || Math.abs(worst - time) > 0.005)) {
      parts.push("Worst observed at " + detailFormat(worst, 2) + " s");
    }
    return parts.join(" · ");
  }

  function detailLocation(finding) {
    const at = finding.at;
    if (!Array.isArray(at) || at.length < 3) return "";
    const x = detailNumber(at[0]);
    const y = detailNumber(at[1]);
    const z = detailNumber(at[2]);
    if (x === null || y === null || z === null) return "";
    return "(" + detailFormat(x, 3) + ", " + detailFormat(y, 3) + ", " + detailFormat(z, 3) + ") m";
  }

  function detailMeasures(finding) {
    const values = [];
    const depth = detailNumber(finding.depth_mm);
    const over = detailNumber(finding.over_deg);
    const kind = detailString(finding.kind).toLowerCase();
    if (depth !== null && depth > 0) {
      const label = kind === "floating" || kind === "gap" || kind === "loose"
        ? "Separation"
        : kind === "crossing" || kind === "overlap"
          ? "Penetration"
          : kind === "loop" || kind === "joint"
            ? "Displacement"
            : kind === "limit"
              ? "Excess"
              : "Distance";
      values.push(label + " " + detailFormat(depth, 2) + " mm");
    }
    if (over !== null && over > 0) values.push("Excess " + detailFormat(over, 2) + "°");
    return values;
  }

  function detailField(label, value) {
    const field = detailElement("div", "detail-field");
    field.append(
      detailElement("span", "detail-label", label),
      detailElement("span", "detail-value", value)
    );
    return field;
  }

  function renderDetail(finding) {
    const root = document.getElementById("detail");
    if (!root) return;

    if (finding === null || typeof finding !== "object" || Array.isArray(finding)) {
      const empty = detailElement("section", "finding-detail is-empty");
      empty.append(
        detailElement("h2", "detail-empty-title", "No finding selected"),
        detailElement("p", "detail-empty-copy", "Select a check finding to see its fix, affected parts, location, and measured evidence.")
      );
      root.replaceChildren(empty);
      return;
    }

    const kind = detailString(finding.kind) || "Finding";
    const severityRaw = detailString(finding.severity).toLowerCase();
    const severity = severityRaw === "warning" ? "warning" : severityRaw === "error" ? "error" : "info";
    const message = detailString(finding.message);
    const fix = detailString(finding.fix);
    const a = detailString(finding.a);
    const b = detailString(finding.b);

    const card = detailElement("article", "finding-detail");
    const header = detailElement("header", "detail-header");
    const titleGroup = detailElement("div", "detail-title-group");
    titleGroup.append(
      detailElement("p", "detail-eyebrow", "Check finding"),
      detailElement("h2", "detail-title", kind)
    );
    header.append(titleGroup, detailElement("span", "detail-severity detail-severity--" + severity, severity));
    card.append(header);

    if (message) card.append(detailElement("p", "detail-summary", message));

    const parts = [];
    if (a) parts.push(a);
    if (b) parts.push(b);
    if (parts.length) {
      const section = detailElement("section", "detail-parts");
      section.append(detailElement("h3", "detail-section-title", "Affected parts"));
      const list = detailElement("div", "detail-part-list");
      parts.forEach(function (part) {
        list.append(detailElement("span", "detail-part", part));
      });
      section.append(list);
      card.append(section);
    }

    const fixSection = detailElement("section", "detail-fix");
    fixSection.append(
      detailElement("h3", "detail-section-title", "Suggested fix"),
      detailElement("p", "detail-fix-copy", fix || "No repair guidance was supplied for this finding.")
    );
    card.append(fixSection);

    const evidence = detailElement("section", "detail-evidence");
    evidence.append(detailElement("h3", "detail-section-title", "Evidence"));
    const fields = detailElement("div", "detail-fields");
    const location = detailLocation(finding);
    if (location) fields.append(detailField("Location", location));
    fields.append(detailField("Motion", detailWhen(finding)));
    const measures = detailMeasures(finding);
    if (measures.length) fields.append(detailField("Measured", measures.join(" · ")));
    evidence.append(fields);
    card.append(evidence);

    root.replaceChildren(card);
  }

  function copyText(finding) {
    if (finding === null || typeof finding !== "object" || Array.isArray(finding)) {
      return "No finding selected.";
    }

    const kind = detailString(finding.kind) || "finding";
    const severityRaw = detailString(finding.severity).toLowerCase();
    const severity = severityRaw || "finding";
    const lines = [severity.toUpperCase() + " · " + kind];
    const a = detailString(finding.a);
    const b = detailString(finding.b);
    if (a && b) lines.push("Parts: " + a + " and " + b);
    else if (a) lines.push("Part: " + a);
    const message = detailString(finding.message);
    if (message) lines.push("Finding: " + message);
    const fix = detailString(finding.fix);
    lines.push("Fix: " + (fix || "No repair guidance was supplied."));
    lines.push("Motion: " + detailWhen(finding));
    const location = detailLocation(finding);
    if (location) lines.push("Location: " + location);
    const measures = detailMeasures(finding);
    if (measures.length) lines.push("Measured: " + measures.join("; "));
    return lines.join("\n");
  }

  window.renderDetail = renderDetail;
  window.copyText = copyText;
})();
