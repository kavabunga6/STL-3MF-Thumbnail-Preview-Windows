//! STEP Part 21 to placed, trimmed display triangles. The model stays in f64
//! through tessellation and assembly placement, including the unit conversion.
use crate::mesh::{Face, MAX_FACES};
use solidcore_record::step::product;
use solidcore_step::{
    p21::{self, Exchange, Param},
    topology,
};
use solidcore_tess::preview;
use std::collections::BTreeMap;
use trims::ProjectTrims;

pub(super) const MAX_BYTES: usize = 32 * 1024 * 1024;
const MAX_ENTITIES: usize = 300_000;
const MAX_BODIES: usize = 4096;
const MAX_SURFACES: usize = 30_000;
type Matrix = [[f64; 4]; 4];
const IDENTITY: Matrix = [
    [1., 0., 0., 0.],
    [0., 1., 0., 0.],
    [0., 0., 1., 0.],
    [0., 0., 0., 1.],
];
type Result<T> = std::result::Result<T, &'static str>;

// The pinned parser polls cancellation at instance 0 and every 4096
// records, including duplicates. Keep the exact postcondition below too.
#[derive(Default)]
struct EntityLimit(std::sync::atomic::AtomicUsize);
impl p21::Progress for EntityLimit {
    fn cancelled(&self) -> bool {
        self.0.fetch_add(4096, std::sync::atomic::Ordering::Relaxed) >= MAX_ENTITIES
    }
    fn progress(&self, _: &'static str, _: usize, _: usize) {}
}

pub(super) fn read(data: &[u8]) -> Result<Vec<Face>> {
    if data.len() > MAX_BYTES {
        return Err("STEP exceeds 32 MiB");
    }
    // Some CAD exporters write local-code-page labels (including FILE_NAME)
    // as raw bytes. Only those invalid UTF-8 bytes are replaced; the Part 21
    // parser still validates ASCII geometry tokens, references, and numbers.
    let text = String::from_utf8_lossy(data);
    // Check the normalized text before the parser allocates its entity map.
    // The parser's conservative cost is 32 bytes per input byte. The Shell
    // worker has a separate limit on actual committed process memory.
    let ex = p21::parse_with_budget(&text, Some(&EntityLimit::default()), MAX_BYTES, 1 << 30)
        .map_err(|_| "Invalid STEP Part 21 document")?;
    if ex.entities.len() > MAX_ENTITIES || !ex.duplicates.is_empty() {
        return Err("Duplicate or too many STEP entities");
    }

    let mut surfaces = 0;
    let mut bodies = 0;
    for entity in ex.entities.values() {
        let name = entity.name();
        if matches!(name, "ADVANCED_FACE" | "FACE_SURFACE" | "FACE") {
            surfaces += 1;
        }
        if topology::is_solid_item(name) {
            bodies += 1;
        }
    }
    if bodies > MAX_BODIES || surfaces > MAX_SURFACES {
        return Err("STEP topology exceeds thumbnail limits");
    }

    // Prefer exact topology. A faceted AP242 model may instead consist only
    // of COORDINATES_LIST and indexed patches without any ADVANCED_FACE.
    if bodies == 0 && surfaces == 0 {
        let triangles = display::read(&ex)?;
        return if triangles.is_empty() {
            wire::read(&ex)
        } else {
            Ok(triangles)
        };
    }

    // The evaluator needs more stack than a Shell apartment may have.
    // The tessellator joins its ordered workers before this thread exits.
    let mesh = std::thread::scope(|scope| {
        std::thread::Builder::new()
            .stack_size(8 << 20)
            .spawn_scoped(scope, || {
                let trims = ProjectTrims::default();
                let result = exact(&ex, bodies, &trims);
                // Retry a rejected shorter fit with the complete knot vector.
                if result.is_err() && trims.reduced() {
                    exact(&ex, bodies, &ProjectTrims::full())
                } else {
                    result
                }
            })
            .map_err(|_| "Cannot start STEP worker")?
            .join()
            .map_err(|_| "STEP worker failed")?
    });
    // Discard any partial B-rep before trying an independent AP242 mesh.
    mesh.or_else(|error| {
        let fallback = display::read(&ex)?;
        if !fallback.is_empty() {
            return Ok(fallback);
        }
        // A rejected, unplaced body can still supply an honest wire view.
        // Never collapse a failed assembly into unplaced local coordinates,
        // or fill POLY_LOOP holes as independent polygons.
        if bodies <= 1
            && surfaces > 0
            && !has_placements(&ex)
            && !ex.entities.values().any(|e| e.has("POLY_LOOP"))
        {
            return wire::read(&ex);
        }
        Err(error)
    })
}

fn exact(ex: &Exchange, bodies: usize, trims: &ProjectTrims) -> Result<Vec<Face>> {
    let placements = placements(ex)?;
    let mut solids = topology::read_solids_with(ex, trims);
    if bodies == 0 {
        // Some exporters write open shells or standalone faces without a
        // MANIFOLD_SOLID_BREP or a shape representation.
        let roots = topology::roots(ex);
        if roots.len() > MAX_BODIES {
            return Err("Too many loose STEP shells");
        }
        for item in roots {
            let solid = topology::read_solid_with(ex, item, Default::default(), trims)
                .map_err(|_| "Could not read loose STEP shell")?;
            solids.solids.push(solid);
        }
    }
    // A STEP file can contain unused definitions. With an explicit product
    // structure only bodies reachable from its roots belong in the scene.
    if !placements.is_empty() {
        solids.solids.retain(|s| placements.contains_key(&s.item));
        solids.failures.retain(|s| placements.contains_key(&s.item));
    }
    if solids.solids.is_empty() || !solids.failures.is_empty() || solids.solids.len() > MAX_BODIES {
        return Err("SolidCore could not reconstruct all STEP bodies");
    }
    let mut out = Vec::new();
    for solid in solids.solids {
        let instances = placements
            .get(&solid.item)
            .map_or(std::slice::from_ref(&IDENTITY), Vec::as_slice);
        let body = &solid.brep;
        let mut remaining = (MAX_FACES - out.len()) / instances.len();
        preview::admit(body.faces.len(), remaining).map_err(|_| "Too many STEP faces")?;
        let mut lo = [f64::INFINITY; 3];
        let mut hi = [f64::NEG_INFINITY; 3];
        for v in &body.vertices {
            for i in 0..3 {
                lo[i] = lo[i].min(v.point[i]);
                hi[i] = hi[i].max(v.point[i]);
            }
        }
        let size = (hi[0] - lo[0]).hypot(hi[1] - lo[1]).hypot(hi[2] - lo[2]);
        let size = if size.is_finite() && size > 0.0 {
            size
        } else {
            1.0
        };
        let mut tolerance = preview::tolerance(size, 8);
        // Flat shading makes the viewport's default 20° steps visible on
        // small cylindrical features. Keep the angular change below 6°.
        tolerance.angle = Some(std::f64::consts::PI / 30.);
        let (plan, stats) = solidcore_tess::plan(body, &tolerance, size)
            .map_err(|_| "Could not plan STEP tessellation")?;
        if !stats.unmeshed.is_empty()
            || plan.faces.iter().map(|f| f.triangles.len()).sum::<usize>() > remaining
            || plan.vertex_count() > MAX_FACES * 3
        {
            return Err("Incomplete or oversized STEP mesh");
        }
        let (mesh, refused) = plan.evaluate();
        if mesh.triangles.is_empty() || !refused.is_empty() {
            return Err("STEP surface evaluation failed");
        }
        preview::charge(&mesh, &mut remaining).map_err(|_| "Invalid STEP mesh")?;
        out.try_reserve(mesh.triangles.len() * instances.len())
            .map_err(|_| "Insufficient STEP mesh memory")?;
        for m in instances {
            for tri in &mesh.triangles {
                let mut vertices = [[0f32; 3]; 3];
                for (p, &index) in vertices.iter_mut().zip(tri) {
                    let v = mesh
                        .positions
                        .get(index as usize)
                        .ok_or("Invalid tessellator index")?;
                    *p = transform([v.x, v.y, v.z], m);
                }
                out.push(Face::from_vertices(vertices)?);
            }
        }
    }
    Ok(out)
}

fn has_placements(ex: &Exchange) -> bool {
    ex.entities.values().any(|e| {
        e.has("MAPPED_ITEM")
            || e.has("NEXT_ASSEMBLY_USAGE_OCCURRENCE")
            || e.has("REPRESENTATION_RELATIONSHIP_WITH_TRANSFORMATION")
    })
}

fn placements(ex: &Exchange) -> Result<BTreeMap<u64, Vec<Matrix>>> {
    let mut out = BTreeMap::<u64, Vec<Matrix>>::new();
    if !has_placements(ex) {
        return Ok(out);
    }
    let structure = product::read(ex).map_err(|_| "Invalid STEP assembly structure")?;
    check_assembly(&structure)?;
    let mut count = 0;
    for placed in
        solidcore_ops::placed_bodies(&structure).map_err(|_| "Invalid STEP assembly placement")?
    {
        for item in topology::items(ex, placed.entity) {
            count += 1;
            if count > MAX_BODIES {
                return Err("Too many STEP body instances");
            }
            out.entry(item).or_default().push(placed.transform);
        }
    }
    Ok(out)
}

// placed_bodies materializes the entire result. Bound repeated subassemblies
// and nested representation maps before asking it to allocate all instances.
fn check_assembly(s: &product::ProductStructure) -> Result<()> {
    const LIMIT: &str = "STEP assembly too large";
    if [
        s.definitions.len(),
        s.occurrences.len(),
        s.representations.len(),
        s.maps.len(),
        s.links.len(),
    ]
    .into_iter()
    .any(|n| n > MAX_BODIES)
    {
        return Err(LIMIT);
    }
    let instances = s.instances().map_err(|_| LIMIT)?;
    if instances.len() > MAX_BODIES {
        return Err(LIMIT);
    }
    let mut linked = vec![Vec::new(); s.representations.len()];
    for link in &s.links {
        if link.transformation.is_none() {
            linked[link.rep_1].push(link.rep_2);
            linked[link.rep_2].push(link.rep_1);
        }
    }
    let mut budget = MAX_BODIES * 16;
    let mut bodies = 0;
    for instance in instances {
        let mut groups = vec![s.definitions[instance.definition].shapes.clone()];
        while let Some(mut pending) = groups.pop() {
            let mut seen = std::collections::BTreeSet::new();
            while let Some(index) = pending.pop() {
                if !seen.insert(index) {
                    continue;
                }
                let rep = &s.representations[index];
                budget = budget
                    .checked_sub(1 + rep.items.len() + linked[index].len())
                    .ok_or(LIMIT)?;
                pending.extend_from_slice(&linked[index]);
                for item in &rep.items {
                    match item.kind {
                        product::ItemKind::Body(_) => {
                            bodies += 1;
                            if bodies > MAX_BODIES {
                                return Err(LIMIT);
                            }
                        }
                        product::ItemKind::Mapped { map, .. } => {
                            groups.push(vec![s.maps[map].representation])
                        }
                        product::ItemKind::Other(_) => {}
                    }
                }
            }
        }
    }
    Ok(())
}

// SolidCore places points as row vectors (x,y,z,1) * M.
fn transform([x, y, z]: [f64; 3], m: &Matrix) -> [f32; 3] {
    std::array::from_fn(|i| (x * m[0][i] + y * m[1][i] + z * m[2][i] + m[3][i]) as f32)
}

mod display;
mod trims;
mod wire;

#[cfg(test)]
mod tests;
