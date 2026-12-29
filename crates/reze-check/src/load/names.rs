use super::PartNote;
use reze_qa::glb::GltfNode;
use std::collections::HashMap;

pub(super) struct Name<'a> {
    pub text: Option<&'a str>,
    pub geometry: bool,
}

/// A nonzero pivot exports as a meshless parent and a single geometry child.
/// Either suffix can also occur in an authored name, even in the same model.
/// The loader has already validated all child indices.
pub(super) fn resolve<'a>(
    nodes: &'a [GltfNode],
    parts: &HashMap<&str, &PartNote>,
) -> Vec<Name<'a>> {
    let mut names: Vec<_> = nodes
        .iter()
        .map(|node| Name {
            text: node.name.as_deref(),
            geometry: false,
        })
        .collect();
    for (i, node) in nodes.iter().enumerate() {
        let (Some(outer), None, &[child]) =
            (node.name.as_deref(), node.mesh, node.children.as_slice())
        else {
            continue;
        };
        let Some(id) = outer.strip_suffix("__pivot").filter(|s| !s.is_empty()) else {
            continue;
        };
        let geom = &nodes[child];
        let Some(inner) = geom
            .name
            .as_deref()
            .filter(|s| s.strip_suffix("__geom") == Some(id))
        else {
            continue;
        };
        // Keep recognizing an intact pair after a repacker strips its extras.
        // In that case an explicit note for either literal name takes priority.
        let marked =
            |n: &GltfNode| n.extras.as_ref().and_then(|e| e["reze_node_id"].as_str()) == Some(id);
        if (parts.contains_key(outer) || parts.contains_key(inner))
            && !(marked(node) && marked(geom))
        {
            continue;
        }
        names[i].text = Some(id);
        names[child].text = Some(id);
        names[child].geometry = true;
    }
    names
}
