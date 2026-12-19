use super::*;

// A ray parallel to Z hits a surface if its XY projection contains this point.
fn covered(faces: &[Face], x: f32, y: f32) -> bool {
    faces.iter().any(|f| {
        let [a, b, c] = f.vertices;
        let side =
            |u: [f32; 3], v: [f32; 3]| (v[0] - u[0]) * (y - u[1]) - (v[1] - u[1]) * (x - u[0]);
        let s = [side(a, b), side(b, c), side(c, a)];
        s.iter().sum::<f32>().abs() > 1e-6
            && (s.iter().all(|n| *n >= 0.) || s.iter().all(|n| *n <= 0.))
    })
}

#[test]
fn places_both_instances_and_preserves_every_through_hole() {
    // OpenCascade AP214. A single B-rep occurs twice, 100 mm apart.
    let faces = crate::decode(include_bytes!("../../tests/fixtures/flange-pair.stp")).unwrap();
    let mut lo = [f32::INFINITY; 3];
    let mut hi = [f32::NEG_INFINITY; 3];
    for v in faces.iter().flat_map(|f| f.vertices) {
        for k in 0..3 {
            lo[k] = lo[k].min(v[k]);
            hi[k] = hi[k].max(v[k]);
        }
    }
    for (i, want) in [180., 56., 20.].into_iter().enumerate() {
        assert!((hi[i] - lo[i] - want).abs() < 0.05, "{lo:?} to {hi:?}");
    }
    for dx in [0., 100.] {
        for [x, y] in [[0., 0.], [-28., 16.], [28., 16.], [-28., -16.], [28., -16.]] {
            assert!(
                !covered(&faces, x + dx, y),
                "filled through-hole at {x},{y} in {dx}"
            );
        }
        assert!(covered(&faces, dx + 14., 0.));
        assert!(covered(&faces, dx + 33., 16.));
        assert!(!covered(&faces, dx + 39., 27.)); // rounded corner
    }
    assert!(!covered(&faces, 50., 0.));
}

#[test]
fn spline_seams_stay_closed() {
    // The pinned SolidCore test corpus contains a radius-one closed NURBS seam.
    const CYLINDER: &[u8] = include_bytes!(concat!(
        "../../../artifacts/rust-preview/solidcraft-src/solidcore/crates/",
        "solidcore-step/tests/fixtures/closed-spline-cylinder.step"
    ));
    let faces = read(CYLINDER).unwrap();
    let volume: f64 = faces
        .iter()
        .map(|f| {
            let [[x, y, z], [a, b, c], [d, e, g]] = f.vertices.map(|p| p.map(f64::from));
            (x * (b * g - c * e) + y * (c * d - a * g) + z * (a * e - b * d)) / 6.
        })
        .sum();
    assert!(
        (volume.abs() - std::f64::consts::TAU).abs() < 0.1,
        "volume {volume}"
    );
    assert!(covered(&faces, 0.2, 0.2));
}

#[test]
fn fitted_trim_meshes_have_no_unpaired_edges() {
    let fixtures = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../artifacts/rust-preview/solidcraft-src/solidcore/crates/solidcore-step/tests/fixtures"
    );
    for file in [
        "discord-2026-10-30-fillet.step",
        "cone-wall-side-edge-bulging-into-its-gap.step",
    ] {
        let bytes = std::fs::read(std::path::Path::new(fixtures).join(file)).unwrap();
        let mesh = read(&bytes).unwrap();
        // CAD faces may have distinct vertex indices and normals on a shared edge.
        // Compare positions after conversion to the thumbnail's f32 coordinates.
        let mut edges = BTreeMap::new();
        for face in &mesh {
            let [a, b, c] = face.vertices.map(|p| p.map(|x| (x + 0.).to_bits()));
            for (p, q) in [(a, b), (b, c), (c, a)] {
                *edges.entry((p.min(q), p.max(q))).or_insert(0) += 1;
            }
        }
        assert!(
            !edges.is_empty() && edges.values().all(|&uses| uses == 2),
            "{file}"
        );
    }
}

#[test]
fn ap242_indices_are_one_based_and_remapped() {
    let source = "ISO-10303-21; HEADER; ENDSEC; DATA;
      #1=COORDINATES_LIST('',4,((0.,0.,0.),(1.,0.,0.),(0.,2.,0.),(0.,0.,3.)));
      #2=TRIANGULATED_SURFACE_SET('',#1,3,(),(1,3,4),((1,2,3)));
      ENDSEC; END-ISO-10303-21;";
    let mesh = read(source.as_bytes()).unwrap();
    assert_eq!(mesh.len(), 1);
    assert_eq!(mesh[0].vertices, [[0., 0., 0.], [0., 2., 0.], [0., 0., 3.]]);
    // A broken exact representation may coexist with a valid display mesh.
    let mixed = source.replace("DATA;", "DATA; #5=MANIFOLD_SOLID_BREP('',#9);");
    assert_eq!(read(mixed.as_bytes()).unwrap(), mesh);
    for invalid in ["(1,2,0)", "(4,2,3)", "(1,-1,2)"] {
        assert!(read(source.replace("(1,2,3)", invalid).as_bytes()).is_err());
    }
}

#[test]
fn places_tessellated_assembly_in_parent_units_and_skips_orphans() {
    // Reuse a real OCC product tree, replacing its single solid with one
    // AP242 patch. Two occurrences are 100 mm apart. The part is in metres.
    let pair = include_str!("../../tests/fixtures/flange-pair.stp");
    let header = pair.split_once("#36 = ADVANCED_BREP").unwrap().0;
    let tail = pair
        .split_once("#1213 = ")
        .unwrap()
        .1
        .replace("SI_UNIT(.MILLI.,.METRE.)", "SI_UNIT($,.METRE.)");
    let fixture = format!(
        "{header}
        #36=TESSELLATED_SHAPE_REPRESENTATION('',(#11,#37),#1213);
        #37=TESSELLATED_SOLID('',(#38),$);
        #38=TESSELLATED_SHELL('',(#39),$);
        #39=TRIANGULATED_SURFACE_SET('',#40,3,(),(),((1,2,3)));
        #40=COORDINATES_LIST('',3,((0.,0.,0.),(0.02,0.,0.),(0.,0.03,0.)));
        #41=TRIANGULATED_SURFACE_SET('',#40,3,(),(),((1,2,3)));
        #1213 = {tail}"
    );
    let mesh = read(fixture.as_bytes()).unwrap();
    assert_eq!(mesh.len(), 2);
    for x in [0., 100.] {
        assert!(
            mesh.iter()
                .any(|f| f.vertices == [[x, 0., 0.], [x + 20., 0., 0.], [x, 30., 0.]])
        );
    }
    let cycle = fixture.replace("(#39),$)", "(#37),$)");
    assert!(read(cycle.as_bytes()).is_err());
}

#[test]
fn isolated_polygon_preserves_a_concave_notch() {
    let data = b"ISO-10303-21; HEADER; ENDSEC; DATA;
        #1=CARTESIAN_POINT('',(0.,0.,0.));
        #2=CARTESIAN_POINT('',(4.,0.,0.));
        #3=CARTESIAN_POINT('',(4.,4.,0.));
        #4=CARTESIAN_POINT('',(2.,2.,0.));
        #5=CARTESIAN_POINT('',(0.,4.,0.));
        #6=POLY_LOOP('',(#1,#2,#3,#4,#5,#1));
        ENDSEC; END-ISO-10303-21;";
    let faces = read(data).unwrap();
    // The notch lies exactly on a diagonal. Clipping can leave a
    // collinear point, so verify area instead of a particular triangle count.
    let area: f32 = faces
        .iter()
        .map(|f| {
            let [a, b, c] = f.vertices;
            ((b[0] - a[0]) * (c[1] - a[1]) - (c[0] - a[0]) * (b[1] - a[1])).abs() * 0.5
        })
        .sum();
    assert_eq!(area, 12.);
    assert!(covered(&faces, 2., 1.));
    assert!(!covered(&faces, 2., 3.));
}

#[test]
fn spline_wire_is_clipped_to_the_endpoints() {
    let data = "ISO-10303-21; HEADER; ENDSEC; DATA;
        #1=CARTESIAN_POINT('',(0.,0.,0.));
        #2=CARTESIAN_POINT('',(2.,4.,0.));
        #3=CARTESIAN_POINT('',(4.,0.,0.));
        #4=VERTEX_POINT('',#1);
        #5=VERTEX_POINT('',#3);
        #6=B_SPLINE_CURVE_WITH_KNOTS('',2,(#1,#2,#3),.UNSPECIFIED.,.F.,.F.,(3,3),(0.,1.),.UNSPECIFIED.);
        #7=EDGE_CURVE('',#4,#5,#6,.T.);
        #8=CARTESIAN_POINT('',(2.,2.,0.));
        ENDSEC; END-ISO-10303-21;";
    let faces = read(data.as_bytes()).unwrap();
    assert!(covered(&faces, 2., 2.));
    assert!(covered(&faces, 3., 1.5));
    let half = data.replace("VERTEX_POINT('',#3)", "VERTEX_POINT('',#8)");
    let faces = read(half.as_bytes()).unwrap();
    assert!(covered(&faces, 1., 1.5));
    assert!(!covered(&faces, 3., 1.5));
}

#[test]
fn circular_wire_has_an_open_center() {
    let drawing = b"ISO-10303-21; HEADER; ENDSEC; DATA;
        #1=CARTESIAN_POINT('',(0.,0.,0.));
        #2=DIRECTION('',(0.,0.,1.));
        #3=DIRECTION('',(1.,0.,0.));
        #4=AXIS2_PLACEMENT_3D('',#1,#2,#3);
        #5=CARTESIAN_POINT('',(5.,0.,0.));
        #6=VERTEX_POINT('',#5);
        #7=CIRCLE('',#4,5.);
        #8=EDGE_CURVE('',#6,#6,#7,.T.);
        ENDSEC; END-ISO-10303-21;";
    let wire = crate::decode(drawing).unwrap();
    assert!(!covered(&wire, 0., 0.));
    assert!(covered(&wire, -5., 0.));
    assert!(covered(&wire, 5., 0.));
}

#[test]
fn rejected_body_keeps_only_its_edges_and_never_loses_placements() {
    let source = include_str!(concat!(
        "../../../artifacts/rust-preview/solidcraft-src/solidcore/crates/",
        "solidcore-step/tests/fixtures/rod_doubled_edge.step"
    ));
    let exchange = p21::parse(source).unwrap();
    let edges = wire::read(&exchange).unwrap();
    assert!(!edges.is_empty());
    assert_eq!(read(source.as_bytes()).unwrap(), edges);
    // A failed assembly must not be silently reduced to local coordinates.
    let broken = source.replacen("DATA;", "DATA; #999999=MAPPED_ITEM('',#987654,#987655);", 1);
    assert_ne!(source, broken);
    assert!(read(broken.as_bytes()).is_err());
}

#[test]
fn malformed_or_empty_step_never_creates_geometry() {
    for bad in [
        "ISO-10303-21;",
        "ISO-10303-21; HEADER; ENDSEC; DATA; ENDSEC; END-ISO-10303-21;",
        "ISO-10303-21; HEADER; ENDSEC; DATA; #1=MANIFOLD_SOLID_BREP('',#9); ENDSEC; END-ISO-10303-21;",
    ] {
        assert!(read(bad.as_bytes()).is_err());
    }
}

// Model geometry must not depend on the encoding of an exported label.
#[test]
fn legacy_step_labels_do_not_prevent_thumbnails() {
    let source = b"ISO-10303-21; HEADER;
      FILE_NAME('legacy.STEP','2026-01-01T00:00:00',(''),(''),'','','');
      ENDSEC; DATA;
      #1=COORDINATES_LIST('',3,((0.,0.,0.),(1.,0.,0.),(0.,2.,0.)));
      #2=TRIANGULATED_SURFACE_SET('',#1,3,(),(1,2,3),((1,2,3)));
      ENDSEC; END-ISO-10303-21;";
    let offset = source.windows(6).position(|w| w == b"legacy").unwrap();
    let mut legacy = source.to_vec();
    legacy[offset..offset + 6].copy_from_slice(b"\xea\xee\xeb\xfc\xf6\xee");
    assert!(std::str::from_utf8(&legacy).is_err());
    let utf8 = read(source).unwrap();
    let mesh = read(&legacy).unwrap();
    assert_eq!(mesh.len(), 1);
    assert_eq!(mesh[0].vertices, utf8[0].vertices);

    // Non-ASCII bytes must still be rejected in structural tokens.
    let offset = source.windows(3).position(|w| w == b"#1=").unwrap();
    legacy[offset + 1] = 0xea;
    assert!(read(&legacy).is_err());
}

#[test]
fn stop_large_exchanges_before_reading_the_tail() {
    // Invalid trailing input is never reached. Duplicates exercise the same
    // accounting without allocating hundreds of thousands of distinct bodies.
    let mut text = String::from("ISO-10303-21; HEADER; ENDSEC; DATA;");
    // Use real record density. Seven-byte synthetic records hit
    // SolidCore's separate 16-bytes-per-record limit before cancellation.
    text.push_str(&"#1=DIRECTION('',(1.,0.,0.));\n".repeat(MAX_ENTITIES + 4097));
    text.push_str("INVALID");
    assert!(matches!(
        p21::parse_with_budget(&text, Some(&EntityLimit::default()), MAX_BYTES, 1 << 30),
        Err(p21::Error::Cancelled)
    ));
}
