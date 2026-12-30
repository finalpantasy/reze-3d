//! Pick the charts and their positions before reading any pixels. A budget
//! preview must make the same choices as the final paint pass.
use super::*;
use std::collections::HashSet;

pub(super) struct Layout {
    pub sources: Vec<Source>,
    pub items: Vec<Item>,
    pub shared: Vec<Item>,
    pub repeat: HashMap<String, f64>,
    pub spots: Vec<Spot>,
    pub size: u32,
    pub density: f64,
    pub px: Vec<[u32; 2]>,
    pub sheets: usize,
    pub kept: Vec<String>,
    pub scans_tiling: usize,
    pub painted_scans: bool,
}

pub(super) fn layout(model: &Model, high_meshes: &BTreeMap<String, Mesh>, plan: &Plan, o: &AtlasOptions, lap: impl Fn(&str)) -> Result<Layout, String> {
    if !o.size.is_power_of_two() || !(128..=reze_tex::MAX_TEXTURE_SIZE).contains(&o.size) {
        return Err(format!("atlas: size {} must be a power of two from 128 to {}", o.size, reze_tex::MAX_TEXTURE_SIZE));
    }
    if !(1..=16).contains(&o.count) {
        return Err("atlas: count must be 1 to 16".into());
    }
    if !(o.density >= 1.0 && o.density <= 20000.0) || o.pad > 64 {
        return Err("atlas: density must be 1 to 20000 pixels per meter and pad at most 64".into());
    }
    // Remaining overrides disagree across placements or require their original maps.
    let own: HashSet<&str> = model.nodes.iter().filter(|n| n.material_override.is_some()).filter_map(|n| n.mesh_id.as_deref()).collect();
    let baked: HashMap<&str, usize> = plan.bakes.iter().enumerate().flat_map(|(k, b)| b.low.iter().map(move |m| (m.as_str(), k))).collect();
    let used: HashSet<&str> = model.nodes.iter().filter_map(|n| n.mesh_id.as_deref()).collect();
    let imported = |m: &Mesh| model.material(m.material.as_deref()).and_then(|x| x.imported.as_ref());
    if let Some(m) = model.meshes.iter().find(|m| baked.contains_key(m.id.as_str()) && imported(m).is_some()) {
        return Err(format!("bake_from: {} has an imported material, which is kept as it is", m.id));
    }
    if let Some(m) = high_meshes.values().find(|m| imported(m).is_some_and(|i| !i.textures.is_empty())) {
        return Err(format!("bake_from: can't read the imported textures of {}; paint the detailed shape instead", m.id));
    }
    let chosen: Vec<usize> = (0..model.meshes.len())
        .filter(|&i| {
            let m = &model.meshes[i];
            used.contains(m.id.as_str())
                && !own.contains(m.id.as_str())
                && !plan.moving.contains(&m.id)
                && imported(m).is_none()
                && (baked.contains_key(m.id.as_str()) || (plan.atlas.is_some() && {
                    let look = model.material(m.material.as_deref());
                    eligible(look, look.and_then(|l| model.textures.get(l.texture_id.as_ref()?)))
                }))
        })
        .collect();
    let mut sources: Vec<Source> = chosen
        .par_iter()
        .map(|&i| {
            let m = &model.meshes[i];
            let d = &m.data;
            let cs = charts(&d.positions, &d.indices, &ChartOptions::default());
            let corners = cs.iter().map(|c| c.tris.iter().map(|&t| d.indices[t as usize]).collect()).collect();
            let look = model.material(m.material.as_deref()).cloned();
            let bake = baked.get(m.id.as_str()).copied();
            Source { mesh: i, old: Vec::new(), bake, charts: cs, corners, want: 1.0, scan: false, look }
        })
        .collect();

    lap("charts");
    // how much detail each look really has
    let mut area: BTreeMap<String, (f64, f64)> = BTreeMap::new();
    for s in &sources {
        let d = &model.meshes[s.mesh].data;
        let Some(id) = s.look.as_ref().and_then(|m| m.texture_id.clone()) else { continue };
        for t in &d.indices {
            let p = t.map(|i| d3(d.positions[i as usize]));
            let q = t.map(|i| uv_at(d, i as usize));
            let e = area.entry(id.clone()).or_default();
            let a3 = (p[1] - p[0]).cross(p[2] - p[0]).length() * 0.5;
            let a2 = (q[1] - q[0]).perp_dot(q[2] - q[0]).abs() * 0.5;
            if a3.is_finite() {
                e.0 += a3;
            }
            if a2.is_finite() {
                e.1 += a2;
            }
        }
    }
    let repeat: HashMap<String, f64> = area.iter().map(|(k, a)| (k.clone(), (a.0 / a.1.max(1e-12)).sqrt())).collect();
    for s in &mut sources {
        let id = s.look.as_ref().and_then(|m| m.texture_id.clone());
        s.scan = s.bake.is_none() && s.look.as_ref().is_some_and(|m| plan.scans.contains(&m.id));
        let most = if s.scan { f64::INFINITY } else { 1.0 };
        s.want = match id.as_ref().and_then(|id| Some((model.textures.get(id)?.size, repeat.get(id)?))) {
            Some((size, rep)) => (size as f64 / rep.max(1e-6) / o.density).min(most),
            None if s.bake.is_some() || o.even => 1.0,
            None => 0.0625,
        };
    }

    let (kept, scans_tiling) = if let Some(budget) = &plan.budget {
        // Smaller retained maps must not switch which looks are tiled.
        (budget.kept.clone(), budget.scans_tiling)
    } else {
        tiling(&sources, &area, &repeat, model, o)
    };
    sources.retain(|s| s.bake.is_some() || !s.look.as_ref().and_then(|m| m.texture_id.as_ref()).is_some_and(|id| kept.contains(id)));
    let sheets_left = o.count.saturating_sub(kept.len() as u32).max(1);
    let painted_scans = sources.iter().any(|s| s.scan);

    let mut items: Vec<Item> = Vec::new();
    let mut seen: HashMap<Vec<i64>, usize> = HashMap::new();
    let mut shared: Vec<Item> = Vec::new();
    let mut swatch: HashMap<String, usize> = HashMap::new();
    for (si, s) in sources.iter().enumerate() {
        for (ci, c) in s.charts.iter().enumerate() {
            let mut item = Item { source: si, chart: ci, same: None };
            // a few pixels of one color need no space of their own
            let plain = !o.even && s.bake.is_none() && s.look.as_ref().is_none_or(|m| m.texture_id.is_none());
            if plain && c.size[0].max(c.size[1]) * o.density * s.want < 8.0 {
                let look = s.look.as_ref().map_or(String::new(), |m| m.id.clone());
                match swatch.get(&look) {
                    Some(&k) => {
                        item.same = Some((k, false));
                        shared.push(item);
                    }
                    None => {
                        swatch.insert(look, items.len());
                        items.push(item);
                    }
                }
                continue;
            }
            // Equal outlines do not imply equal painted pixels. Opposite
            // sides can read different regions of a single wear map.
            if o.share && s.bake.is_none() && s.look.as_ref().is_none_or(|m| m.texture_id.is_none()) {
                let found = seen.get(&shape_key(s, c, false)).map(|&k| (k, false)).or_else(|| seen.get(&shape_key(s, c, true)).map(|&k| (k, true)));
                if let Some(f) = found {
                    item.same = Some(f);
                    shared.push(item);
                    continue;
                }
                seen.insert(shape_key(s, c, false), items.len());
            }
            items.push(item);
        }
    }

    // the most pixels per meter that still fit
    let allowance = |side: u32| plan.budget.as_ref().map_or(sheets_left, |b| {
        (b.bytes / (16 * u64::from(side).pow(2))).min(sheets_left as u64) as u32
    });
    let fit = |d: f64, size: u32| -> Option<Vec<Spot>> {
        if too_long(&sources, &items, d, size, o.pad) {
            return None;
        }
        pack(&boxes(&sources, &items, d, size, o.pad), size, allowance(size), o.pad)
    };
    let mut size = o.size;
    let mut density = o.density;
    // the fewest pixels that hold everything at full detail; each extra sheet costs draw calls too
    let sheet_count = |s: &[Spot]| s.iter().map(|x| x.sheet + 1).max().unwrap_or(0);
    let mut spots = None;
    let mut cost = f64::INFINITY;
    for half in 0..if plan.budget.is_some() { 6 } else { 5 } {
        let side = o.size >> half;
        if side < 128 {
            break;
        }
        if let Some(s) = fit(density, side) {
            let n = sheet_count(&s) as f64;
            let c = n * (side as f64).powi(2) * (1.0 + 0.15 * (n - 1.0));
            if c < cost {
                (cost, size, spots) = (c, side, Some(s));
            }
        }
    }
    if spots.is_none() {
        // A smaller side can allow more sheets within the same byte limit.
        // For an unlimited build preserve the original single-side fallback.
        let mut best = 0.0;
        let mut side = o.size;
        while side >= 128 {
            let count = allowance(side);
            if count > 0 {
                let (mut lo, mut hi) = (0.0, density);
                for _ in 0..12 {
                    let mid = (lo + hi) * 0.5;
                    if let Some(s) = pack(&boxes(&sources, &items, mid, side, o.pad), side, count, o.pad) {
                        lo = mid;
                        if mid > best { (best, size, spots) = (mid, side, Some(s)); }
                    } else {
                        hi = mid;
                    }
                }
            }
            if plan.budget.is_none() { break; }
            side /= 2;
        }
        density = best;
    }
    // a little less detail is worth a quarter of the memory
    if spots.is_some() && size > 128 && !painted_scans {
        if let Some(s) = fit(o.density * 0.85, size / 2) {
            if density == o.density && sheet_count(&s) <= sheet_count(spots.as_deref().unwrap_or(&[])) {
                (density, size, spots) = (o.density * 0.85, size / 2, Some(s));
            }
        }
    }
    let Some(spots) = spots else {
        return Err(format!("atlas: {} charts do not fit {} sheets of {}; use a larger size or count", items.len(), sheets_left, o.size));
    };
    let px = boxes(&sources, &items, density, size, o.pad);
    // Search once after the density and dimensions are fixed. Do not
    // trade sharpness for a tighter fit, or shuffle charts on a tie.
    let used = sheet_count(&spots);
    let spots = if used > 1 && items.len() <= 4096 {
        let shapes: Vec<_> = items.iter().map(|item| {
            let source = &sources[item.source];
            (&source.charts[item.chart], density * source.want)
        }).collect();
        reze_uv::pack_shapes(&shapes, &px, size, used - 1, o.pad).unwrap_or(spots)
    } else {
        spots
    };
    let sheets = sheet_count(&spots) as usize;
    Ok(Layout { sources, items, shared, repeat, spots, size, density, px, sheets, kept, scans_tiling, painted_scans })
}

fn tiling(sources: &[Source], area: &BTreeMap<String, (f64, f64)>, repeat: &HashMap<String, f64>, model: &Model, o: &AtlasOptions) -> (Vec<String>, usize) {
    // a repeating texture that is smaller than its share of an atlas stays as it is
    let mut tiling: Vec<(f64, String)> = Vec::new();
    // a scan is judged by its own texels, and one that is bigger than its share is never shrunk
    let mut scans: Vec<String> = Vec::new();
    for (id, a) in area {
        let Some(size) = model.textures.get(id).map(|d| d.size as f64) else { continue };
        let users = || sources.iter().filter(|s| s.look.as_ref().and_then(|m| m.texture_id.as_ref()) == Some(id));
        if users().any(|s| s.bake.is_some()) {
            continue;
        }
        let native = size / repeat[id].max(1e-6);
        if users().any(|s| s.scan) {
            let room = (o.size - 2 * o.pad) as f64;
            let long = users().any(|s| s.charts.iter().any(|c| c.size[0].max(c.size[1]) * native > room));
            if long || a.0 * native * native > (size * size).min((o.size as f64 / 2.0).powi(2)) {
                scans.push(id.clone());
            }
        } else {
            let want = native.min(o.density);
            let cost = a.0 * want * want;
            if cost > size * size {
                tiling.push((cost, id.clone()));
            }
        }
    }
    tiling.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
    tiling.truncate((o.count as usize).saturating_sub(1 + scans.len()));
    let scans_tiling = scans.len();
    let kept: Vec<String> = tiling.into_iter().map(|t| t.1).chain(scans).collect();
    (kept, scans_tiling)
}

/// Budget the real sheets and any textures referenced by an unpainted
/// placement. Meshes may share a look with a moving or imported part.
pub(crate) fn fit(model: &Model, high: &BTreeMap<String, Mesh>, plan: &mut Plan, o: &AtlasOptions,
    commands: &mut [Value], limit: u64) -> Result<Value, String>
{
    let view = layout(model, high, plan, o, |_| {})?;
    let packed: HashSet<_> = view.sources.iter().filter(|s| !s.charts.is_empty()).map(|s| s.mesh).collect();
    let retained: HashMap<_, _> = model.meshes.iter().enumerate().filter(|(i, _)| !packed.contains(i))
        .map(|(_, m)| (m.id.as_str(), m.material.as_deref())).collect();
    let ids: HashSet<_> = model.nodes.iter().filter_map(|n| {
        let own = *retained.get(n.mesh_id.as_deref()?)?;
        let look = model.material(n.material_override.as_deref().or(own))?;
        let id = look.texture_id.as_ref()?;
        model.textures.contains_key(id).then(|| id.clone())
    }).collect();
    let maps: u64 = ids.iter().filter_map(|id| model.textures.get(id))
        .filter(|m| !says(m, "lamp")).map(|m| 16 * u64::from(m.size).pow(2)).sum();
    let pages = 16 * u64::from(view.size).pow(2) * view.sheets as u64;
    if maps + pages <= limit {
        // No budget-induced change, including to the cache identity.
        return Ok(Value::Null);
    }
    let mut minimum_bytes = pages;
    let count = o.count.saturating_sub(view.kept.len() as u32).max(1);
    let mut side = 128u32;
    while 16 * u64::from(side).pow(2) < minimum_bytes && side <= o.size {
        // The last density tried by the twelve-step packer still needs
        // enough space for a complete gutter around every chart.
        let tiny = boxes(&view.sources, &view.items, o.density / 4096.0, side, o.pad);
        if let Some(spots) = pack(&tiny, side, count, o.pad) {
            let n = spots.iter().map(|s| s.sheet + 1).max().unwrap_or(0);
            minimum_bytes = minimum_bytes.min(16 * u64::from(side).pow(2) * u64::from(n));
        }
        side *= 2;
    }
    let demand = reze_tex::SheetFootprint { side: view.size, count: view.sheets, minimum_bytes };
    let bytes = reze_tex::fit_resident_budget(commands, limit, &ids, demand)?;
    let key = json!([bytes, view.kept, view.scans_tiling]);
    plan.budget = Some(crate::SheetBudget { bytes, kept: view.kept, scans_tiling: view.scans_tiling });
    Ok(key)
}
