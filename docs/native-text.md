# Native text geometry

Native text: `{"op":"text","text":"AOR","height":"40 mm","depth":"3 mm","spacing":"1 mm","align":"center","font":"ibm_plex_sans_bold"}`. XY baseline y=0, depth centered on z=0. Height is nominal cap height (not font em or uniform ink bounds); descenders extend below baseline and rounded letters may overshoot slightly. Alignment left/center/right uses shaped advance, default left; nonnegative spacing inserted between shaped glyphs, default zero. Embedded IBM Plex Sans Bold only, ASCII/Latin single-line LTR, 1–256 characters, no custom font paths, complex scripts, or overlapping contours. 1mm–10m cap height; 1um–100m depth; spacing at most 4× height. Can be used within native boolean union/difference and transforms. This describes the native recipe, not new script syntax.

See the independent glyph crate and typed geometry tests for hole, kerning, tracking and CSG behavior.
