//! A lower resolution node substitutes for its holder. Including all the
//! detached alternatives in the rest pose creates overlaps and loose parts.
use reze_qa::glb::GltfRoot;

const EXT: &str = "MSFT_lod";

/// Validate the complete graph, including replacement chains. Only ordinary
/// placements in the selected scene contribute to the full-detail check.
pub(super) fn order(root: &GltfRoot, parent: &[Option<usize>]) -> Result<Vec<usize>, String> {
    let nodes = &root.nodes;
    let n = nodes.len();
    let mut lower = vec![false; n];
    if nodes
        .iter()
        .any(|v| v.extensions.as_ref().is_some_and(|e| e.get(EXT).is_some()))
    {
        let mut edges = vec![Vec::new(); n];
        let mut incoming: Vec<usize> = parent.iter().map(|p| usize::from(p.is_some())).collect();
        let mut last = vec![None; n];
        for (i, node) in nodes.iter().enumerate() {
            let Some(lod) = node.extensions.as_ref().and_then(|v| v.get(EXT)) else {
                continue;
            };
            let ids = lod["ids"]
                .as_array()
                .filter(|v| !v.is_empty())
                .ok_or_else(|| format!("{EXT} on node {i} needs a nonempty list of ids"))?;
            for id in ids {
                let k = id
                    .as_u64()
                    .and_then(|v| usize::try_from(v).ok())
                    .filter(|&v| v < n)
                    .ok_or_else(|| format!("{EXT} on node {i} has an invalid node index"))?;
                if last[k] == Some(i) {
                    return Err(format!("{EXT} on node {i} repeats node {k}"));
                }
                last[k] = Some(i);
                edges[i].push(k);
                incoming[k] += 1;
                lower[k] = true;
            }
        }
        let mut queue: Vec<_> = (0..n).filter(|&i| incoming[i] == 0).collect();
        let mut at = 0;
        while at < queue.len() {
            let i = queue[at];
            for &k in nodes[i].children.iter().chain(&edges[i]) {
                incoming[k] -= 1;
                if incoming[k] == 0 {
                    queue.push(k);
                }
            }
            at += 1;
        }
        if queue.len() != n {
            return Err(format!(
                "the node tree or its {EXT} references contain a cycle"
            ));
        }
    }
    // Match the QA reader's default scene, then first scene, then unparented
    // nodes. An explicit placement wins even if another holder names it as a LOD.
    let mut active = vec![false; n];
    if root.scene.is_some() || !root.scenes.is_empty() {
        let scene = root
            .scenes
            .get(root.scene.unwrap_or(0))
            .ok_or("the default scene is missing")?;
        for &k in &scene.nodes {
            if k >= n || parent[k].is_some() || active[k] {
                return Err(format!("invalid or duplicate scene root {k}"));
            }
            active[k] = true;
        }
    } else {
        for i in 0..n {
            active[i] = parent[i].is_none() && !lower[i];
        }
    }
    // Keep the original node order for deterministic IDs and validate even
    // unreachable cycles before dropping the inactive subtrees.
    let mut order: Vec<_> = (0..n).filter(|&i| parent[i].is_none()).collect();
    let mut at = 0;
    while at < order.len() {
        let i = order[at];
        for &k in &nodes[i].children {
            active[k] = active[i];
            order.push(k);
        }
        at += 1;
    }
    if order.len() != n {
        return Err("the node tree contains a cycle".into());
    }
    order.retain(|&i| active[i]);
    Ok(order)
}
