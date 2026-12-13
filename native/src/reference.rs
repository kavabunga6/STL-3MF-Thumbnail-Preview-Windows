//! Opt-in benchmark using the full SolidCraft display mesh and CPU viewport.
//! This reference path trades memory for compatibility with its scene renderer.
use crate::{BACKGROUND, Camera, Face, MATERIAL, Vec3, vector};
use cad_mesh::Mesh;
use solidcraft_viewport::{Scene, SceneMesh};

pub(super) fn render(
    faces: &[Face],
    mut camera: Camera,
    size: usize,
) -> Result<Vec<u8>, &'static str> {
    if faces.len() > crate::mesh::MAX_FACES {
        return Err("Reference scene exceeds the benchmark limit");
    }
    let mut mesh = Mesh {
        positions: Vec::with_capacity(faces.len() * 3),
        normals: Vec::with_capacity(faces.len() * 3),
        triangles: Vec::with_capacity(faces.len()),
        tri_face: Vec::with_capacity(faces.len()),
        ..Mesh::default()
    };
    let (right, up, back) = camera.basis();
    let mut lo = [f64::INFINITY; 3];
    let mut hi = [f64::NEG_INFINITY; 3];
    for face in faces {
        let start = mesh.positions.len() as u32;
        for v in face.vertices.map(vector) {
            mesh.positions.push(v);
            for (i, axis) in [right, up, back].into_iter().enumerate() {
                let d = v.x * axis.x + v.y * axis.y + v.z * axis.z;
                lo[i] = lo[i].min(d);
                hi[i] = hi[i].max(d);
            }
        }
        mesh.normals.extend([vector(face.normal); 3]);
        mesh.push_triangle([start, start + 1, start + 2], 0);
    }
    // Match the native rasterizer's projected 6% margins, rather than fitting
    // a bounding sphere that can make long thin parts unnecessarily small.
    let center = |i: usize| (hi[i] + lo[i]) * 0.5;
    let extent = (hi[0] - lo[0]).max(hi[1] - lo[1]);
    if extent <= 0.0 {
        return Err("Invalid projected bounds");
    }
    let target = |axis: fn(Vec3) -> f64| {
        center(0) * axis(right) + center(1) * axis(up) + center(2) * axis(back)
    };
    camera.target = Vec3::new(target(|v| v.x), target(|v| v.y), target(|v| v.z));
    camera.distance *= extent / (1.76 * camera.half_height());
    let scene = Scene {
        meshes: vec![SceneMesh::solid(mesh.into(), MATERIAL)],
        radius: extent.max(hi[2] - lo[2]),
        background: Some(BACKGROUND),
        ..Scene::default()
    };
    let mut pixels = solidcraft_viewport::render(&scene, &camera, size, size).rgba;
    for pixel in pixels.as_chunks_mut::<4>().0 {
        pixel.swap(0, 2);
    }
    Ok(pixels)
}
