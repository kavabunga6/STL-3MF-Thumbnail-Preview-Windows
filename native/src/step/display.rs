//! Indexed AP242 display geometry, including placed copies in assemblies.
use super::{
    BTreeMap, Exchange, Face, IDENTITY, MAX_ENTITIES, MAX_FACES, Matrix, Param, Result,
    check_assembly, has_placements, product, transform,
};

fn is_patch(name: &str) -> bool {
    matches!(name, "TRIANGULATED_FACE" | "TRIANGULATED_SURFACE_SET")
}

fn is_group(name: &str) -> bool {
    matches!(
        name,
        "TESSELLATED_SOLID" | "TESSELLATED_SHELL" | "TESSELLATED_GEOMETRIC_SET"
    )
}

fn placements(ex: &Exchange) -> Result<BTreeMap<u64, Vec<Matrix>>> {
    let mut scene = product::read(ex).map_err(|_| "Invalid display assembly")?;
    let mut units = BTreeMap::new();
    for rep in &mut scene.representations {
        for item in &mut rep.items {
            let product::ItemKind::Other(kind) = &item.kind else {
                continue;
            };
            if !is_patch(kind) && !is_group(kind) {
                continue;
            }
            // placed_bodies walks only Body and Mapped items. Mark the roots
            // in this private placement tree so the kernel applies the same
            // transforms as for B-reps. Never pass these markers to topology.
            item.kind = product::ItemKind::Body(product::BodyKind::ShellBasedSurfaceModel);
            let scale = rep.units.units.len;
            if !scale.is_finite()
                || scale <= 0.
                || units
                    .insert(item.entity, scale)
                    .is_some_and(|prev| prev != scale)
            {
                return Err("Inconsistent STEP display units");
            }
        }
    }
    check_assembly(&scene)?;
    let mut out = BTreeMap::<u64, Vec<Matrix>>::new();
    let mut budget = MAX_ENTITIES;
    for placed in solidcore_ops::placed_bodies(&scene).map_err(|_| "Bad display placement")? {
        let Some(&scale) = units.get(&placed.entity) else {
            continue;
        };
        let mut matrix = placed.transform;
        // The kernel gives translations in mm. Convert local coordinates only.
        for row in &mut matrix[..3] {
            for x in &mut row[..3] {
                *x *= scale;
            }
        }
        let mut pending = vec![(placed.entity, 0)];
        while let Some((id, depth)) = pending.pop() {
            if depth > 16 || budget == 0 {
                return Err("Excessive STEP display nesting");
            }
            budget -= 1;
            let entity = ex.get(id).ok_or("Missing STEP display item")?;
            if is_patch(entity.name()) {
                out.entry(id).or_default().push(matrix);
            } else if is_group(entity.name()) {
                let children = entity
                    .params()
                    .iter()
                    .find_map(Param::as_list)
                    .ok_or("Missing STEP display elements")?;
                if children.is_empty() || children.len() + pending.len() > budget {
                    return Err("Invalid STEP display group");
                }
                for child in children {
                    pending.push((
                        child.as_ref_id().ok_or("Bad STEP display reference")?,
                        depth + 1,
                    ));
                }
            } else {
                return Err("Unsupported STEP display item");
            }
        }
    }
    if out.is_empty() {
        return Err("No placed STEP display geometry");
    }
    Ok(out)
}

pub(super) fn read(ex: &Exchange) -> Result<Vec<Face>> {
    let mut out = Vec::new();
    let placed = if has_placements(ex) {
        Some(placements(ex)?)
    } else {
        None
    };
    for (&id, set) in &ex.entities {
        if !is_patch(set.name()) {
            continue;
        }
        let instances = if let Some(map) = &placed {
            let Some(items) = map.get(&id) else { continue };
            items.as_slice()
        } else {
            std::slice::from_ref(&IDENTITY)
        };
        let params = set.params();
        let coords = params
            .get(1)
            .and_then(Param::as_ref_id)
            .and_then(|id| ex.get(id))
            .filter(|e| e.has("COORDINATES_LIST"))
            .and_then(|e| e.params().get(2))
            .and_then(Param::as_list)
            .ok_or("Missing STEP coordinate list")?;
        let [.., map, triangles] = params else {
            return Err("Missing STEP indices");
        };
        let map = map.as_list().unwrap_or_default();
        let ordinal = |p: &Param| {
            p.as_i64()
                .and_then(|n| usize::try_from(n).ok())
                .and_then(|n| n.checked_sub(1))
                .ok_or("Invalid STEP index")
        };
        for triangle in triangles.as_list().ok_or("Invalid STEP tessellation")? {
            let indices = triangle
                .as_list()
                .filter(|i| i.len() == 3)
                .ok_or("Invalid STEP triangle")?;
            if instances.len() > MAX_FACES - out.len() {
                return Err("Too many STEP triangles");
            }
            let mut vertices = [[0f64; 3]; 3];
            for (p, index) in vertices.iter_mut().zip(indices) {
                let mut i = ordinal(index)?;
                if !map.is_empty() {
                    i = ordinal(map.get(i).ok_or("Bad STEP index map")?)?;
                }
                let xyz = coords
                    .get(i)
                    .and_then(Param::as_list)
                    .filter(|v| v.len() == 3)
                    .ok_or("Invalid STEP vertex")?;
                for (component, value) in p.iter_mut().zip(xyz) {
                    *component = value.as_f64().ok_or("Invalid STEP coordinate")?;
                }
            }
            for m in instances {
                out.push(Face::from_vertices(vertices.map(|p| transform(p, m)))?);
            }
        }
    }
    Ok(out)
}
