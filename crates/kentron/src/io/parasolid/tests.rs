//! Small Parasolid models built in memory (there is no Parasolid writer to make files with,
//! and real parts are not ours to ship), read as from a file, against exact volumes and areas.

use parasolid_core::brep::{
    self as ps, Attribute, AttributeField, AttributeOwner, BrepId, BrepModel, CurveKind, InstancePart, RegionKind, SurfaceKind,
};

use crate::properties::{area, volume};
use crate::topology::{Model, NodeKind, Shape};
use crate::validity::check;

fn src() -> ps::SourceNodeRef {
    ps::SourceNodeRef { node_index: 0, node_type: 0, type_name: String::new(), node_id: None, byte_range: 0..0 }
}

fn v(x: f64, y: f64, z: f64) -> ps::Vector3 {
    ps::Vector3 { x, y, z }
}

fn sense(positive: bool) -> ps::Sense {
    if positive { ps::Sense::Positive } else { ps::Sense::Negative }
}

/// A model built entity by entity, in metres as Parasolid's are.
struct Builder {
    m: BrepModel,
    next: BrepId,
}

impl Builder {
    fn new() -> Self {
        let m = BrepModel {
            source_format: ps::BrepSourceFormat::Binary,
            schema_key: "SCH_TEST".into(),
            complete: true,
            assemblies: Vec::new(),
            instances: Vec::new(),
            bodies: Vec::new(),
            regions: Vec::new(),
            shells: Vec::new(),
            faces: Vec::new(),
            loops: Vec::new(),
            half_edges: Vec::new(),
            edges: Vec::new(),
            vertices: Vec::new(),
            points: Vec::new(),
            curves: Vec::new(),
            surfaces: Vec::new(),
            attributes: Vec::new(),
            topology: ps::TopologyValidation { valid: true, closed_loop_count: 0, closed_edge_ring_count: 0, euler_characteristic: 2 },
            metrics: ps::BrepMetrics { bounding_box: None, surface_area: None, volume: None },
            diagnostics: Vec::new(),
        };
        Builder { m, next: 0 }
    }

    fn id(&mut self) -> BrepId {
        self.next += 1;
        self.next
    }

    fn vertex(&mut self, p: ps::Vector3) -> BrepId {
        let (point, vertex) = (self.id(), self.id());
        self.m.points.push(ps::PointGeometry { id: point, position: p, owner: None, source: src() });
        self.m.vertices.push(ps::Vertex { id: vertex, point, tolerance: None, owner: src(), source: src() });
        vertex
    }

    fn curve(&mut self, kind: CurveKind) -> BrepId {
        let id = self.id();
        self.m.curves.push(ps::CurveGeometry { id, sense: ps::Sense::Positive, owner: None, kind, source: src() });
        id
    }

    fn surface(&mut self, kind: SurfaceKind, positive: bool) -> BrepId {
        let id = self.id();
        self.m.surfaces.push(ps::SurfaceGeometry { id, sense: sense(positive), owner: None, kind, source: src() });
        id
    }

    fn edge(&mut self, ends: Option<(BrepId, BrepId)>, curve: BrepId) -> BrepId {
        let id = self.id();
        self.m.edges.push(ps::Edge {
            id,
            owner: src(),
            half_edges: Vec::new(),
            start_vertex: ends.map(|e| e.0),
            end_vertex: ends.map(|e| e.1),
            curve: Some(curve),
            tolerance: None,
            source: src(),
        });
        id
    }

    /// A face of fins `(edge, along it)` in one loop each, on `surface`.
    fn face(&mut self, surface: BrepId, positive: bool, loops: &[Vec<(BrepId, bool)>]) -> BrepId {
        let face = self.id();
        let mut loop_ids = Vec::new();
        for fins in loops {
            let lp = self.id();
            let mut ids = Vec::new();
            for &(edge, along) in fins {
                let fin = self.id();
                ids.push(fin);
                let e = self.m.edges.iter_mut().find(|e| e.id == edge).expect("edge");
                let other = e.half_edges.first().copied();
                e.half_edges.push(fin);
                let vertex = if along { e.start_vertex } else { e.end_vertex };
                if let Some(o) = other {
                    self.m.half_edges.iter_mut().find(|h| h.id == o).expect("fin").other = Some(fin);
                }
                self.m.half_edges.push(ps::HalfEdge {
                    id: fin,
                    loop_id: Some(lp),
                    forward: None,
                    backward: None,
                    vertex,
                    other,
                    edge: Some(edge),
                    curve: None,
                    sense: sense(along),
                    dummy: false,
                    source: src(),
                });
            }
            let n = ids.len();
            for k in 0..n {
                let (next, previous) = (ids[(k + 1) % n], ids[(k + n - 1) % n]);
                let h = self.m.half_edges.iter_mut().find(|h| h.id == ids[k]).expect("fin");
                h.forward = Some(next);
                h.backward = Some(previous);
            }
            self.m.loops.push(ps::Loop { id: lp, face, half_edges: ids, source: src() });
            loop_ids.push(lp);
        }
        self.m.faces.push(ps::Face { id: face, back_shell: 0, front_shell: 0, loops: loop_ids, surface: Some(surface), sense: sense(positive), attributes: Vec::new(), source: src() });
        face
    }

    /// A solid body of one shell of `faces` (outward: its back faces).
    fn solid(&mut self, faces: Vec<BrepId>) -> BrepId {
        let (body, void, region, shell) = (self.id(), self.id(), self.id(), self.id());
        for f in &mut self.m.faces {
            if faces.contains(&f.id) {
                f.back_shell = shell;
            }
        }
        self.m.shells.push(ps::Shell { id: shell, region, back_faces: faces, front_faces: Vec::new(), wire_edges: Vec::new(), isolated_vertex: None, source: src() });
        self.m.regions.push(ps::Region { id: void, kind: RegionKind::Void, body, shells: Vec::new(), source: src() });
        self.m.regions.push(ps::Region { id: region, kind: RegionKind::Solid, body, shells: vec![shell], source: src() });
        let edges = self.m.edges.iter().map(|e| e.id).collect();
        let vertices = self.m.vertices.iter().map(|v| v.id).collect();
        self.m.bodies.push(ps::Body {
            id: body,
            kind: ps::BodyKind::Solid,
            size_resolution: 1000.0,
            linear_resolution: 1e-8,
            regions: vec![void, region],
            edges,
            vertices,
            attributes: Vec::new(),
            source: src(),
        });
        body
    }

    fn name(&mut self, owner: AttributeOwner, name: &str) {
        let id = self.id();
        self.m.attributes.push(Attribute { id, identifier: "SDL/TYSA_NAME".into(), kind_id: None, owner, fields: vec![AttributeField::Text(name.into())], source: src() });
    }

    /// A closed polyhedron: `faces` each a polygon of `corners`, anticlockwise seen from
    /// outside. `inward`: its planes' normals point in, the faces' senses turning them out.
    fn polyhedron(&mut self, corners: &[[f64; 3]], faces: &[Vec<usize>], inward: bool) -> BrepId {
        let vertices: Vec<BrepId> = corners.iter().map(|c| self.vertex(v(c[0], c[1], c[2]))).collect();
        let mut edges: Vec<((usize, usize), BrepId)> = Vec::new();
        let mut made = Vec::new();
        for polygon in faces {
            let n = polygon.len();
            let mut fins = Vec::new();
            for k in 0..n {
                let (a, b) = (polygon[k], polygon[(k + 1) % n]);
                let found = edges.iter().find(|((x, y), _)| (*x, *y) == (a, b) || (*x, *y) == (b, a)).map(|&((x, _), e)| (e, x == a));
                let (edge, along) = match found {
                    Some(f) => f,
                    None => {
                        let (p, q) = (corners[a], corners[b]);
                        let d = [q[0] - p[0], q[1] - p[1], q[2] - p[2]];
                        let l = (d[0] * d[0] + d[1] * d[1] + d[2] * d[2]).sqrt();
                        let line = self.curve(CurveKind::Line { point: v(p[0], p[1], p[2]), direction: v(d[0] / l, d[1] / l, d[2] / l) });
                        let e = self.edge(Some((vertices[a], vertices[b])), line);
                        edges.push(((a, b), e));
                        (e, true)
                    }
                };
                fins.push((edge, along));
            }
            // (Its plane: through its first corner, across the polygon's area vector.)
            let p = |i: usize| corners[polygon[i]];
            let mut normal = [0.0; 3];
            for k in 0..n {
                let (a, b) = (p(k), p((k + 1) % n));
                normal[0] += (a[1] - b[1]) * (a[2] + b[2]);
                normal[1] += (a[2] - b[2]) * (a[0] + b[0]);
                normal[2] += (a[0] - b[0]) * (a[1] + b[1]);
            }
            let l = (normal[0] * normal[0] + normal[1] * normal[1] + normal[2] * normal[2]).sqrt();
            let s = if inward { -1.0 / l } else { 1.0 / l };
            let normal = v(normal[0] * s, normal[1] * s, normal[2] * s);
            let (a, b) = (p(0), p(1));
            let x = [b[0] - a[0], b[1] - a[1], b[2] - a[2]];
            let lx = (x[0] * x[0] + x[1] * x[1] + x[2] * x[2]).sqrt();
            let plane = self.surface(SurfaceKind::Plane { point: v(a[0], a[1], a[2]), normal, x_axis: v(x[0] / lx, x[1] / lx, x[2] / lx) }, true);
            made.push(self.face(plane, !inward, &[fins]));
        }
        self.solid(made)
    }

    /// A box from the origin to `size`.
    fn cuboid(&mut self, size: [f64; 3], inward: bool) -> BrepId {
        let [x, y, z] = size;
        let corners = [[0.0, 0.0, 0.0], [x, 0.0, 0.0], [x, y, 0.0], [0.0, y, 0.0], [0.0, 0.0, z], [x, 0.0, z], [x, y, z], [0.0, y, z]];
        let faces = [vec![0, 3, 2, 1], vec![4, 5, 6, 7], vec![0, 1, 5, 4], vec![1, 2, 6, 5], vec![2, 3, 7, 6], vec![3, 0, 4, 7]];
        self.polyhedron(&corners, &faces, inward)
    }

    /// An upright cylinder of `radius` and `height` on the origin: its rims ring edges
    /// (circles without vertices), each in one loop of one fin.
    fn cylinder(&mut self, radius: f64, height: f64) -> BrepId {
        let z = v(0.0, 0.0, 1.0);
        let x = v(1.0, 0.0, 0.0);
        let low = self.curve(CurveKind::Circle { center: v(0.0, 0.0, 0.0), normal: z, x_axis: x, radius });
        let high = self.curve(CurveKind::Circle { center: v(0.0, 0.0, height), normal: z, x_axis: x, radius });
        let (low, high) = (self.edge(None, low), self.edge(None, high));
        let side = self.surface(SurfaceKind::Cylinder { point: v(0.0, 0.0, 0.0), axis: z, radius, x_axis: x }, true);
        let bottom = self.surface(SurfaceKind::Plane { point: v(0.0, 0.0, 0.0), normal: v(0.0, 0.0, -1.0), x_axis: x }, true);
        let top = self.surface(SurfaceKind::Plane { point: v(0.0, 0.0, height), normal: z, x_axis: x }, true);
        // (Seen from outside, anticlockwise: the bottom against its circle, the top along
        // its own; the side the other way round on each.)
        let faces = vec![
            self.face(bottom, true, &[vec![(low, false)]]),
            self.face(top, true, &[vec![(high, true)]]),
            self.face(side, true, &[vec![(low, true)], vec![(high, false)]]),
        ];
        self.solid(faces)
    }
}

/// The single solid read from `m`, checked valid: its volume and area.
fn measured(m: &BrepModel) -> (f64, f64) {
    let mut model = Model::new();
    let roots = super::read_model(&mut model, m).expect("read");
    assert_eq!(roots.len(), 1);
    let shape = roots[0].shape.expect("a shape");
    let solids: Vec<Shape> = std::iter::once(shape).chain(model.explore(shape, NodeKind::Solid)).filter(|s| s.kind() == NodeKind::Solid).collect();
    assert!(!solids.is_empty(), "no solid read");
    let report = check(&model, shape);
    assert!(report.is_valid(), "{:?}", report.errors().collect::<Vec<_>>());
    (volume(&model, solids[0]).mass, area(&model, shape).mass)
}

fn close(got: f64, want: f64) {
    assert!((got - want).abs() <= 1e-9 * want.abs(), "{got} against {want}");
}

#[test]
fn reads_a_box_in_millimetres() {
    let mut b = Builder::new();
    b.cuboid([0.01, 0.02, 0.03], false);
    let (vol, area) = measured(&b.m);
    close(vol, 6000.0);
    close(area, 2200.0);
}

#[test]
fn reads_faces_turned_out_by_their_sense() {
    let mut b = Builder::new();
    b.cuboid([0.01, 0.02, 0.03], true);
    let (vol, area) = measured(&b.m);
    close(vol, 6000.0);
    close(area, 2200.0);
}

#[test]
fn reads_a_cylinder_bounded_by_ring_edges() {
    let mut b = Builder::new();
    b.cylinder(0.005, 0.01);
    let (vol, area) = measured(&b.m);
    close(vol, 250.0 * std::f64::consts::PI);
    close(area, 150.0 * std::f64::consts::PI);
}

#[test]
fn reads_an_assembly_of_placed_named_instances() {
    let mut b = Builder::new();
    let body = b.cuboid([0.01, 0.01, 0.01], false);
    let assembly = b.id();
    let mut instances = Vec::new();
    for (k, offset) in [[0.1, 0.0, 0.0], [0.0, 0.2, 0.0]].into_iter().enumerate() {
        let id = b.id();
        let rotation = [[1.0, 0.0, 0.0], [0.0, 1.0, 0.0], [0.0, 0.0, 1.0]];
        let transform = ps::Transform { rotation, translation: v(offset[0], offset[1], offset[2]), scale: 1.0, flags: 0, perspective: v(0.0, 0.0, 0.0), source: src() };
        b.m.instances.push(ps::Instance { id, negative: false, part: InstancePart::Body(body), transform: Some(transform), assembly, source: src() });
        b.name(AttributeOwner::Instance(id), &format!("cube {k}"));
        instances.push(id);
    }
    b.m.assemblies.push(ps::Assembly { id: assembly, kind: ps::AssemblyKind::Collective, size_resolution: 1000.0, linear_resolution: 1e-8, instances, referencing_instances: Vec::new(), source: src() });
    b.name(AttributeOwner::Assembly(assembly), "pair");
    let mut model = Model::new();
    let roots = super::read_model(&mut model, &b.m).expect("read");
    assert_eq!(roots.len(), 1);
    let root = &roots[0];
    assert_eq!(root.name, "pair");
    assert_eq!(root.children.len(), 2);
    let names: Vec<&str> = root.children.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(names, ["cube 0", "cube 1"]);
    let offsets: Vec<[f64; 3]> = root.children.iter().map(|c| c.placement.translation_part()).map(|t| [t.x, t.y, t.z]).collect();
    assert_eq!(offsets, [[100.0, 0.0, 0.0], [0.0, 200.0, 0.0]]);
    // (One body, placed twice: the same shape.)
    assert_eq!(root.children[0].shape, root.children[1].shape);
    let shape = root.children[0].shape.expect("a shape");
    close(volume(&model, shape).mass, 1000.0);
}
