//! Reading Parasolid transmit files (`X_T` text, `X_B` binary), as Onshape, NX, Solid Edge
//! and SolidWorks write them: the vendored `parasolid-core` parses a file into Parasolid's
//! own boundary representation (its topology, geometry, assembly structure and attributes),
//! which this makes into kentron's.
//!
//! Parasolid gives faces no curves in their surfaces' parameters (save the few edges it
//! keeps as such curves), so each edge is projected onto its faces' surfaces, as for a STEP
//! file without pcurves; faces are then finished as the STEP reader finishes them (seams
//! added, poles, loops turned). Lengths are in metres in the file, millimetres here.
//!
//! Exact surfaces and curves are kentron's own (Parasolid's analytic surfaces and curves,
//! B-splines, swept, spun and offset surfaces). Three kinds are not, and are approximated
//! within a millionth of a millimetre or so: a rolling-ball blend (the pipe of the ball's
//! radius around its spine, as a rational B-spline: exact as a cylinder or torus about a
//! straight or circular spine), an intersection curve (the B-spline through the points
//! Parasolid charts it by), and a curve given in a surface's parameters (the B-spline
//! through its points on the surface; its own pcurve kept for its faces on that surface).

use std::io::Read;

use parasolid_core::brep::{
    self as ps, AttributeField, BrepId, BrepModel, CurveKind, InstancePart, RegionKind, SurfaceKind,
};
use parasolid_core::{BuiltinProfileRegistry, DocumentLimits, InspectionLimits, SchemaKey};

use super::faces::{align_periods, drop_slits, finish_face, fits, follows, project, split_at_poles, CurveSpan, Gaps};
use super::step::{periodic_if_closed, range, Node, Subshape};
use crate::error::{Error, Result};
use crate::geometry::curve::{BSplineCurve, Circle, Curve, Ellipse, Hyperbola, Line, Parabola, TrimmedCurve};
use crate::geometry::curve2::{BSplineCurve2, Curve2};
use crate::geometry::surface::{
    BSplineSurface, Cone, Cylinder, ExtrusionSurface, KnotVector, OffsetSurface, Plane, RevolutionSurface, Sphere, Surface, Torus,
};
use crate::geometry::{ParametricCurve, ParametricSurface};
use crate::hashing::FastMap as HashMap;
use crate::math::{Axis, Direction, Frame, Point, Point2, Transform, Vector};
use crate::topology::{EdgeId, Model, NodeKind, Shape, VertexId};

/// Millimetres per metre: Parasolid's lengths are in metres.
const SCALE: f64 = 1000.0;

fn invalid(what: String) -> Error {
    Error::InvalidInput(format!("Parasolid: {what}"))
}

/// The Parasolid model of a transmit file's bytes (text or binary, told apart by their
/// header), through the vendored parser and its built-in schemas.
pub fn parse(bytes: &[u8]) -> Result<BrepModel> {
    let registry = BuiltinProfileRegistry::compiled().map_err(|e| invalid(format!("schemas: {e}")))?;
    let limits = DocumentLimits { max_file_size: bytes.len().max(DocumentLimits::default().max_file_size), ..DocumentLimits::default() };
    let provider_for = |key: &str| -> Result<_> {
        let key = SchemaKey::parse(key).map_err(|e| invalid(format!("schema key {key}: {e}")))?;
        registry.provider_for_key(&key).ok_or_else(|| invalid(format!("schema {key:?} is not one the reader knows")))
    };
    let inspection = InspectionLimits { max_file_size: limits.max_file_size, ..InspectionLimits::default() };
    if let Ok(header) = parasolid_core::inspect_xt(bytes, inspection) {
        let provider = provider_for(&header.schema_key)?;
        let document = parasolid_core::parse_xt(bytes, &provider, limits).map_err(|e| invalid(e.to_string()))?;
        return ps::map_xt_brep(&document).map_err(|e| invalid(e.to_string()));
    }
    let header = parasolid_core::inspect_xb(bytes, inspection).map_err(|e| invalid(format!("neither X_T nor X_B: {e}")))?;
    let provider = provider_for(&header.schema_key)?;
    let document = parasolid_core::parse_xb(bytes, &provider, limits).map_err(|e| invalid(e.to_string()))?;
    ps::map_xb_brep(&document).map_err(|e| invalid(e.to_string()))
}

/// Reads a Parasolid file's parts as a tree: one node per root (an assembly, or a body no
/// assembly places), each body's solid made once and shared by its instances.
pub fn read_assembly(model: &mut Model, input: &mut dyn Read) -> Result<Vec<Node>> {
    let mut bytes = Vec::new();
    input.read_to_end(&mut bytes).map_err(|e| invalid(format!("reading: {e}")))?;
    let brep = parse(&bytes)?;
    read_model(model, &brep)
}

/// Kentron's assembly tree of a Parasolid model already parsed.
pub fn read_model(model: &mut Model, brep: &BrepModel) -> Result<Vec<Node>> {
    // The bodies (sharing nothing) each made in a model of its own, at once on the thread
    // pool, and copied into `model` in order; their faces kept by their places in them.
    let ids: Vec<BrepId> = brep.bodies.iter().map(|b| b.id).collect();
    let built = crate::parallel::map(&ids, |&id| {
        let mut own = Model::new();
        let made = alone(&mut own, brep, id);
        (own, made)
    });
    let mut reader = Reader::new(brep, model);
    for ((own, made), &id) in built.into_iter().zip(&ids) {
        let (shape, faces) = made?;
        let shape = reader.model.import(&own, shape)?;
        let order = face_order(reader.model, shape);
        for (face, k, orientation) in faces {
            reader.imported.insert(face, Shape { node: order[k], orientation, placement: Transform::IDENTITY });
        }
        reader.bodies.insert(id, shape);
    }
    reader.roots()
}

/// A body made alone in `model`, its tolerances settled, and its faces by the file's
/// identifiers: their places among the body's faces (in exploring order) and orientations.
fn alone(model: &mut Model, brep: &BrepModel, id: BrepId) -> Result<(Shape, Vec<(BrepId, usize, crate::topology::Orientation)>)> {
    let mut r = Reader::new(brep, model);
    let shape = r.body(id)?;
    r.gaps.apply(r.model)?;
    let faces = std::mem::take(&mut r.made_faces);
    crate::validity::cover_crossings_at_vertices(r.model, &faces, 1.0);
    let order = face_order(r.model, shape);
    let at: HashMap<crate::topology::NodeId, usize> = order.iter().enumerate().map(|(k, &n)| (n, k)).collect();
    let faces = r.faces.iter().filter_map(|(&f, made)| at.get(&made.shape.node).map(|&k| (f, k, made.shape.orientation))).collect();
    Ok((shape, faces))
}

/// A shape's faces, each once, in exploring order.
fn face_order(model: &Model, shape: Shape) -> Vec<crate::topology::NodeId> {
    let mut seen = std::collections::HashSet::new();
    model.explore(shape, NodeKind::Face).map(|f| f.node).filter(|n| seen.insert(*n)).collect()
}

/// One body of a Parasolid model alone (unplaced), with its faces by the file's
/// identifiers and their surfaces' kinds: for looking into a reading.
#[doc(hidden)]
pub fn read_body(model: &mut Model, brep: &BrepModel, body: BrepId) -> Result<(Shape, Vec<(BrepId, Shape, &'static str)>, Vec<(BrepId, Shape, &'static str)>)> {
    let mut reader = Reader::new(brep, model);
    let shape = reader.body(body)?;
    reader.gaps.apply(reader.model)?;
    let mut faces: Vec<(BrepId, Shape, &'static str)> = reader
        .faces
        .iter()
        .map(|(&id, f)| (id, f.shape, brep.faces[reader.at.faces[&id]].surface.and_then(|s| reader.surface_def(s).ok()).map_or("none", |s| s.kind.as_str())))
        .collect();
    faces.sort_by_key(|f| f.0);
    let mut edges: Vec<(BrepId, Shape, &'static str)> = reader
        .edges
        .iter()
        .filter(|(_, e)| reader.model.is_live(e.id.into()))
        .map(|(&id, e)| (id, Shape::from(e.id), reader.m.edges[reader.at.edges[&id]].curve.and_then(|c| reader.curve_def(c).ok()).map_or("fins'", |c| c.kind.as_str())))
        .collect();
    edges.sort_by_key(|e| e.0);
    Ok((shape, faces, edges))
}

/// Reads a Parasolid file's shapes as one: a compound of its bodies, placed.
pub fn read(model: &mut Model, input: &mut dyn Read) -> Result<Shape> {
    let roots = read_assembly(model, input)?;
    let mut shapes = Vec::new();
    fn collect(node: &Node, placement: Transform, out: &mut Vec<Shape>) {
        let here = placement * node.placement;
        if let Some(s) = node.shape {
            out.push(s.moved(&here));
        }
        for child in &node.children {
            collect(child, here, out);
        }
    }
    for root in &roots {
        collect(root, Transform::IDENTITY, &mut shapes);
    }
    if shapes.len() == 1 {
        return Ok(shapes[0]);
    }
    let compound = model.new_empty(NodeKind::Compound);
    for s in shapes {
        model.add(compound, s)?;
    }
    Ok(compound)
}

/// Positions of a model's entities by their identifiers.
#[derive(Default)]
struct Index {
    bodies: HashMap<BrepId, usize>,
    shells: HashMap<BrepId, usize>,
    regions: HashMap<BrepId, usize>,
    faces: HashMap<BrepId, usize>,
    loops: HashMap<BrepId, usize>,
    fins: HashMap<BrepId, usize>,
    edges: HashMap<BrepId, usize>,
    vertices: HashMap<BrepId, usize>,
    points: HashMap<BrepId, usize>,
    curves: HashMap<BrepId, usize>,
    surfaces: HashMap<BrepId, usize>,
    assemblies: HashMap<BrepId, usize>,
    instances: HashMap<BrepId, usize>,
}

impl Index {
    fn of(m: &BrepModel) -> Self {
        fn map<T>(items: &[T], id: impl Fn(&T) -> BrepId) -> HashMap<BrepId, usize> {
            items.iter().enumerate().map(|(i, x)| (id(x), i)).collect()
        }
        Index {
            bodies: map(&m.bodies, |x| x.id),
            shells: map(&m.shells, |x| x.id),
            regions: map(&m.regions, |x| x.id),
            faces: map(&m.faces, |x| x.id),
            loops: map(&m.loops, |x| x.id),
            fins: map(&m.half_edges, |x| x.id),
            edges: map(&m.edges, |x| x.id),
            vertices: map(&m.vertices, |x| x.id),
            points: map(&m.points, |x| x.id),
            curves: map(&m.curves, |x| x.id),
            surfaces: map(&m.surfaces, |x| x.id),
            assemblies: map(&m.assemblies, |x| x.id),
            instances: map(&m.instances, |x| x.id),
        }
    }
}

/// An edge as made in the model: the model's edge runs along its curve's parameter;
/// `flipped` if that is against the file's edge.
#[derive(Clone)]
struct EdgeMade {
    id: EdgeId,
    flipped: bool,
    curve: Curve,
    first: f64,
    last: f64,
    /// Curves in surfaces' parameters the file gives the edge (its curve's, its fins'), by
    /// the surface, in kentron's parameters of it and at the model edge's parameters.
    pcurves: Vec<(BrepId, Curve2)>,
}

impl EdgeMade {
    fn span(&self) -> CurveSpan<'_> {
        CurveSpan { curve: &self.curve, first: self.first, last: self.last }
    }
}

/// How a surface's parameters in the file become kentron's: `(u, v)` scaled, or for a
/// surface of revolution (whose parameters kentron takes the other way round)
/// `(-v sv, u su)`.
#[derive(Clone, Copy)]
struct UvMap {
    su: f64,
    sv: f64,
    swap: bool,
}

impl UvMap {
    fn apply(&self, u: f64, v: f64) -> Point2 {
        if self.swap {
            Point2::new(-v * self.sv, u * self.su)
        } else {
            Point2::new(u * self.su, v * self.sv)
        }
    }
}

/// A face made: its surface and whether it faces along the surface's normal.
#[derive(Clone)]
struct FaceMade {
    shape: Shape,
    surface: Surface,
    same_sense: bool,
}

struct Reader<'a> {
    m: &'a BrepModel,
    at: Index,
    model: &'a mut Model,
    curves: HashMap<BrepId, Curve>,
    surfaces: HashMap<BrepId, Surface>,
    vertices: HashMap<BrepId, VertexId>,
    edges: HashMap<BrepId, EdgeMade>,
    faces: HashMap<BrepId, FaceMade>,
    bodies: HashMap<BrepId, Shape>,
    /// Attributes by their owner: (kind, id).
    attributes: HashMap<(&'static str, BrepId), Vec<usize>>,
    /// Every face made (for the crossings check at the end).
    made_faces: Vec<Shape>,
    /// Faces of bodies made apart and copied in, by the file's identifiers.
    imported: HashMap<BrepId, Shape>,
    /// The faces on each surface, and the intersection curves on each blend (or on its
    /// boundaries), by their places.
    faces_on: HashMap<BrepId, Vec<usize>>,
    charts_on: HashMap<BrepId, Vec<usize>>,
    /// Points the curve being made must reach (an edge's vertices, the points on a blend
    /// its spine runs by): an intersection curve is made over that part of its chart only
    /// (charts run on along unbounded intersections, metres away).
    focus: Vec<Point>,
    /// How near the curve must pass every focus point (an edge's vertices lie on it, a
    /// blend's points a ball's radius from its spine).
    focus_reach: f64,
    /// The focus (and reach) each intersection curve made for part of its chart was made for.
    made_for: HashMap<BrepId, (Vec<Point>, f64)>,
    /// How near the curve should pass the focus points, within the reach (an edge's vertices
    /// mostly within a thousandth of a millimetre; a blend's points its radius from its spine).
    focus_aim: f64,
    /// Intersection curves' curves in their surfaces' parameters, made with them.
    made_pcurves: HashMap<BrepId, Vec<(BrepId, Curve2)>>,
    /// The projection precision, in millimetres.
    precision: f64,
    gaps: Gaps,
}

fn sense_positive(s: ps::Sense) -> bool {
    s != ps::Sense::Negative
}

fn point(p: ps::Vector3) -> Point {
    Point::new(p.x * SCALE, p.y * SCALE, p.z * SCALE)
}

fn direction(p: ps::Vector3, what: &str) -> Result<Direction> {
    Direction::try_new(p.x, p.y, p.z).ok_or_else(|| invalid(format!("a null {what} direction")))
}

fn frame(origin: ps::Vector3, z: ps::Vector3, x: ps::Vector3, what: &str) -> Result<Frame> {
    let z = direction(z, what)?;
    match Direction::try_new(x.x, x.y, x.z) {
        Some(x) if Vector::from(z).cross(Vector::from(x)).length() > 1e-9 => Ok(Frame::new(point(origin), z, x)),
        _ => Ok(Frame::from_z(point(origin), z)),
    }
}

impl<'a> Reader<'a> {
    fn new(m: &'a BrepModel, model: &'a mut Model) -> Self {
        let mut attributes: HashMap<(&'static str, BrepId), Vec<usize>> = HashMap::default();
        for (i, a) in m.attributes.iter().enumerate() {
            if let Some(id) = a.owner.id() {
                attributes.entry((a.owner.kind(), id)).or_default().push(i);
            }
        }
        // (The bodies' linear resolution: Parasolid's 1e-8 m, a hundred-thousandth of a
        // millimetre, as the projections' precision.)
        let resolution = m.bodies.iter().map(|b| b.linear_resolution).filter(|r| r.is_finite() && *r > 0.0).fold(0.0, f64::max);
        let precision = if resolution > 0.0 { (resolution * SCALE).clamp(1e-7, 1e-3) } else { 1e-5 };
        let mut faces_on: HashMap<BrepId, Vec<usize>> = HashMap::default();
        for (i, f) in m.faces.iter().enumerate() {
            if let Some(s) = f.surface {
                faces_on.entry(s).or_default().push(i);
            }
        }
        let at = Index::of(m);
        let mut charts_on: HashMap<BrepId, Vec<usize>> = HashMap::default();
        for (i, c) in m.curves.iter().enumerate() {
            if let CurveKind::Intersection { surfaces, .. } = &c.kind {
                for s in surfaces {
                    let blend = match at.surfaces.get(s).map(|&k| &m.surfaces[k].kind) {
                        Some(SurfaceKind::BlendedEdge { .. }) => Some(*s),
                        Some(SurfaceKind::BlendBoundary { blend_surface, .. }) => Some(*blend_surface),
                        _ => None,
                    };
                    if let Some(b) = blend {
                        charts_on.entry(b).or_default().push(i);
                    }
                }
            }
        }
        Reader {
            m,
            at,
            faces_on,
            charts_on,
            focus: Vec::new(),
            focus_reach: 0.0,
            made_for: HashMap::default(),
            focus_aim: 0.0,
            made_pcurves: HashMap::default(),
            model,
            curves: HashMap::default(),
            surfaces: HashMap::default(),
            vertices: HashMap::default(),
            edges: HashMap::default(),
            faces: HashMap::default(),
            bodies: HashMap::default(),
            attributes,
            made_faces: Vec::new(),
            imported: HashMap::default(),
            precision,
            gaps: Gaps::default(),
        }
    }

    fn curve_def(&self, id: BrepId) -> Result<&'a ps::CurveGeometry> {
        self.at.curves.get(&id).map(|&i| &self.m.curves[i]).ok_or_else(|| invalid(format!("curve {id} missing")))
    }

    fn surface_def(&self, id: BrepId) -> Result<&'a ps::SurfaceGeometry> {
        self.at.surfaces.get(&id).map(|&i| &self.m.surfaces[i]).ok_or_else(|| invalid(format!("surface {id} missing")))
    }

    fn point_of_vertex(&self, id: BrepId) -> Result<Point> {
        let v = self.at.vertices.get(&id).map(|&i| &self.m.vertices[i]).ok_or_else(|| invalid(format!("vertex {id} missing")))?;
        let p = self.at.points.get(&v.point).map(|&i| &self.m.points[i]).ok_or_else(|| invalid(format!("point {} missing", v.point)))?;
        Ok(point(p.position))
    }

    // --- attributes ----------------------------------------------------------------------

    fn attribute(&self, kind: &'static str, id: BrepId, identifier: &str) -> Option<&'a ps::Attribute> {
        self.attributes.get(&(kind, id))?.iter().map(|&i| &self.m.attributes[i]).find(|a| a.identifier == identifier)
    }

    fn name_of(&self, kind: &'static str, id: BrepId) -> Option<String> {
        self.attribute(kind, id, "SDL/TYSA_NAME").and_then(|a| match a.fields.first() {
            Some(AttributeField::Text(s) | AttributeField::Unicode(s)) => Some(s.clone()),
            _ => None,
        })
    }

    fn colour_of(&self, kind: &'static str, id: BrepId) -> Option<[f64; 3]> {
        self.attribute(kind, id, "SDL/TYSA_COLOUR").and_then(|a| match a.fields.first() {
            Some(AttributeField::Reals(r)) if r.len() == 3 => Some([r[0]?, r[1]?, r[2]?]),
            _ => None,
        })
    }

    /// The opacity of an entity's translucency (1 opaque), where it is not opaque.
    fn alpha_of(&self, kind: &'static str, id: BrepId) -> Option<f64> {
        self.attribute(kind, id, "SDL/TYSA_TRANSLUCENCY").and_then(|a| match a.fields.first() {
            Some(AttributeField::Reals(r)) => r.first().copied().flatten().map(|t| 1.0 - t).filter(|a| *a < 1.0),
            _ => None,
        })
    }

    // --- curves --------------------------------------------------------------------------

    fn curve(&mut self, id: BrepId) -> Result<Curve> {
        let partial = matches!(self.curve_def(id).map(|d| &d.kind), Ok(CurveKind::Intersection { .. }));
        if let Some(c) = self.curves.get(&id) {
            // (An intersection curve made for some points only: again, for those and these
            // too, where it does not reach these.)
            match self.made_for.get(&id) {
                None => return Ok(c.clone()),
                Some(_) if self.focus.is_empty() => {}
                // (Made for these already, as near as it comes.)
                Some((before, _)) if self.focus.iter().all(|p| before.contains(p)) => return Ok(c.clone()),
                Some(_) if passes_by(c, &self.focus, self.focus_reach) => return Ok(c.clone()),
                Some((before, reach)) => {
                    let (before, reach) = (before.clone(), *reach);
                    for p in before {
                        if !self.focus.contains(&p) {
                            self.focus.push(p);
                        }
                    }
                    self.focus_reach = self.focus_reach.max(reach);
                }
            }
        }
        self.made_pcurves.remove(&id);
        let c = self.make_curve(id)?;
        self.curves.insert(id, c.clone());
        if partial && !self.focus.is_empty() {
            self.made_for.insert(id, (self.focus.clone(), self.focus_reach));
        } else {
            self.made_for.remove(&id);
        }
        Ok(c)
    }

    fn make_curve(&mut self, id: BrepId) -> Result<Curve> {
        let def = self.curve_def(id)?;
        Ok(match &def.kind {
            CurveKind::Line { point: p, direction: d } => Curve::Line(Line::new(point(*p), direction(*d, "line")?)),
            CurveKind::Circle { center, normal, x_axis, radius } => {
                if !(radius.is_finite() && *radius > 0.0) {
                    return Err(invalid(format!("curve {id}: a circle of radius {radius}")));
                }
                Curve::Circle(Circle::new(frame(*center, *normal, *x_axis, "circle")?, radius * SCALE))
            }
            CurveKind::Ellipse { center, normal, x_axis, major_radius, minor_radius } => {
                if !(*minor_radius > 0.0 && minor_radius <= major_radius) {
                    return Err(invalid(format!("curve {id}: an ellipse of radii {major_radius}, {minor_radius}")));
                }
                Curve::Ellipse(Ellipse::new(frame(*center, *normal, *x_axis, "ellipse")?, major_radius * SCALE, minor_radius * SCALE))
            }
            CurveKind::Parabola { origin, normal, x_axis, focal_length } => {
                Curve::Parabola(Parabola::new(frame(*origin, *normal, *x_axis, "parabola")?, focal_length * SCALE))
            }
            CurveKind::Hyperbola { origin, normal, x_axis, transverse_radius, conjugate_radius } => {
                Curve::Hyperbola(Hyperbola::new(frame(*origin, *normal, *x_axis, "hyperbola")?, transverse_radius * SCALE, conjugate_radius * SCALE))
            }
            // (The basis: edges set their ranges from their vertices.)
            CurveKind::Trimmed { basis_curve, .. } => self.curve(*basis_curve)?,
            CurveKind::Nurbs(n) => Curve::BSpline(nurbs_curve(n, id)?),
            CurveKind::SurfaceParametric { surface, parameter_curve, original_curve, .. } => match self.surface_parametric(*surface, *parameter_curve) {
                Ok((_, three_d)) => Curve::BSpline(three_d),
                Err(e) => match original_curve {
                    Some(c) => self.curve(*c)?,
                    None => return Err(e),
                },
            },
            CurveKind::Intersection { chart_points, surfaces, .. } => {
                let focus = self.focus.clone();
                let (reach, aim) = (self.focus_reach, self.focus_aim);
                Curve::BSpline(self.intersection(id, *surfaces, chart_points, &focus, reach, aim)?)
            }
            CurveKind::Unsupported { type_name } => return Err(invalid(format!("curve {id}: {type_name} curves are not read"))),
        })
    }

    /// A curve in a surface's parameters: the curve in kentron's parameters of the surface,
    /// and the B-spline through its points on the surface (at the same parameters).
    fn surface_parametric(&mut self, surface: BrepId, parameter_curve: BrepId) -> Result<(Curve2, BSplineCurve)> {
        let map = self.uv_map(surface)?.ok_or_else(|| invalid(format!("surface {surface}: curves in its parameters are not read")))?;
        let s = self.surface(surface)?;
        let pc = pcurve_of(self.curve_def(parameter_curve)?, map)?;
        let (lo, hi) = (pc.first_parameter(), pc.last_parameter());
        let at = |t: f64| {
            let q = pc.point(t);
            s.point(q.x, q.y)
        };
        // (Its curve in the parameters may turn at its knots: a polyline's does.)
        let breaks: Vec<f64> = match &pc {
            Curve2::BSpline(b) => b.knots().iter().copied().filter(|&k| k > lo && k < hi).collect(),
            _ => Vec::new(),
        };
        let three_d = through_function(&mut { at }, lo, hi, &breaks)?;
        Ok((pc, three_d))
    }

    /// An intersection curve: the B-spline through its chart's points, each moved onto
    /// both surfaces, points added halfway between them (moved so too) until it lies within
    /// 1e-7 mm of both. A surface bounding a blend (a construction surface without geometry
    /// of its own) meets its support along the blend's contact curve: the support's points
    /// nearest the spine.
    fn intersection(&mut self, id: BrepId, surfaces: [BrepId; 2], chart: &[ps::Vector3], focus: &[Point], reach: f64, aim: f64) -> Result<BSplineCurve> {
        let fitted = through_chart(chart, id)?;
        // The part of the chart's curve the focus lies along (a little beyond).
        let part = match (fitted.period(), focus.is_empty()) {
            (None, false) => {
                let (lo, hi) = (fitted.first_parameter(), fitted.last_parameter());
                let as_curve = Curve::BSpline(fitted.clone());
                let ts: Vec<f64> = focus.iter().map(|&p| crate::geometry::extrema::nearest_on_curve(p, &as_curve, lo, hi).parameter).collect();
                let (a, b) = ts.iter().fold((f64::INFINITY, f64::NEG_INFINITY), |(a, b), &t| (a.min(t), b.max(t)));
                // (The chart's parameter is its length in millimetres.)
                let margin = 0.1 * (b - a) + 2.0;
                Some(((a - margin).max(lo), (b + margin).min(hi)))
            }
            _ => None,
        };
        let mut on: Vec<OnSurface> = Vec::new();
        let mut ids: Vec<BrepId> = Vec::new();
        let mut contact = None;
        for s in surfaces {
            match &self.surface_def(s)?.kind {
                SurfaceKind::BlendBoundary { blend_surface, .. } => {
                    if let SurfaceKind::BlendedEdge { spine_curve, ranges, .. } = &self.surface_def(*blend_surface)?.kind {
                        if let Ok(spine) = self.spine(*blend_surface, *spine_curve) {
                            contact = Some((spine, ranges[0].abs() * SCALE));
                        }
                    }
                }
                kind => {
                    // (A pipe made for a blend runs only along the part of its spine the
                    // blend's faces lie by: no further on its tangent planes.)
                    let extends = !matches!(kind, SurfaceKind::BlendedEdge { .. });
                    if let Ok(surface) = self.surface(s) {
                        ids.push(s);
                        on.push(OnSurface { surface, start: None, at_boundary: false, extends, last: Point2::new(0.0, 0.0) });
                    }
                }
            }
        }
        match (on.len(), contact) {
            (2, _) => {
                let (mut a, mut b) = (on.remove(0), on.remove(0));
                // (How far it passes from the focus points; past `reach` from one, it is
                // another branch of the intersection.)
                let far = |c: &BSplineCurve| {
                    let (lo, hi) = (c.first_parameter(), c.last_parameter());
                    let c = Curve::BSpline(c.clone());
                    focus.iter().map(|&p| crate::geometry::extrema::nearest_on_curve(p, &c, lo, hi).point.distance(p)).fold(0.0, f64::max)
                };
                // (On the surfaces as they are first; on their tangent planes beyond their
                // boundaries too where that does not reach the focus: the surfaces in the file
                // are extended there, though not always so.)
                let extends = (a.extends, b.extends);
                (a.extends, b.extends) = (false, false);
                let mut refined = refined_curve(fitted.clone(), Box::new(|p, t| onto_both_at(p, t, &mut a, &mut b)), part).map(|r| (far(&r.curve), r));
                (a.extends, b.extends) = extends;
                // (An edge's vertices are within their tolerance of its curve, mostly far less
                // than the reach.)
                let aim = aim.min(reach);
                if (a.extends || b.extends) && !focus.is_empty() && refined.as_ref().is_none_or(|(d, _)| *d > aim) {
                    let extended = refined_curve(fitted.clone(), Box::new(|p, t| onto_both_at(p, t, &mut a, &mut b)), part).map(|r| (far(&r.curve), r));
                    if extended.as_ref().is_some_and(|(d, _)| refined.as_ref().is_none_or(|(r, _)| d < r)) {
                        refined = extended;
                    }
                }
                let chosen = match refined {
                    Some((d, r)) if d <= reach || focus.is_empty() => Some(r),
                    refined => {
                        // (A chart too sparse to start from near the focus: the curve marched
                        // from the focus points too, the nearer kept.)
                        let marched = if focus.is_empty() {
                            None
                        } else {
                            let chart: Vec<Point> = chart.iter().map(|&p| point(p)).collect();
                            marched_curve(focus, &chart, &mut a, &mut b).map(|r| (far(&r.curve), r))
                        };
                        [refined, marched].into_iter().flatten().filter(|(d, _)| *d <= reach).min_by(|x, y| x.0.total_cmp(&y.0)).map(|(_, r)| r)
                    }
                };
                let Some(r) = chosen else { return Ok(fitted) };
                // Its curves in the two surfaces' parameters, through its points' feet (each
                // found from the one before: on a surface folded over itself, as a pipe round a
                // tight spine is, the right sheet's).
                if !r.params.is_empty() {
                    let mut made = Vec::new();
                    for (k, (surface, sid)) in [(&a.surface, ids[0]), (&b.surface, ids[1])].into_iter().enumerate() {
                        if let Some(pc) = pcurve_through(surface, &r.params, r.uvs.iter().map(|uv| uv[k])) {
                            made.push((sid, pc));
                        }
                    }
                    self.made_pcurves.insert(id, made);
                }
                Ok(r.curve)
            }
            (1, Some((spine, _))) => {
                let mut a = on.remove(0);
                // (From the chart's ends where that reaches the focus; else over the focus'
                // part of the spine.)
                let whole = contact_curve(chart, &spine, &mut a, &[], reach);
                if let Some(c) = whole.as_ref().filter(|c| focus.is_empty() || passes_by(&Curve::BSpline((*c).clone()), focus, reach)) {
                    return Ok(c.clone());
                }
                Ok(contact_curve(chart, &spine, &mut a, focus, reach).or(whole).unwrap_or(fitted))
            }
            _ => Ok(fitted),
        }
    }

    // --- surfaces ------------------------------------------------------------------------

    /// A face's surface.
    fn surface(&mut self, id: BrepId) -> Result<Surface> {
        if let Some(s) = self.surfaces.get(&id) {
            return Ok(s.clone());
        }
        let s = self.make_surface(id)?;
        self.surfaces.insert(id, s.clone());
        Ok(s)
    }

    fn make_surface(&mut self, id: BrepId) -> Result<Surface> {
        let def = self.surface_def(id)?;
        Ok(match &def.kind {
            SurfaceKind::Plane { point: p, normal, x_axis } => Surface::Plane(Plane::from_frame(frame(*p, *normal, *x_axis, "plane")?)),
            SurfaceKind::Cylinder { point: p, axis, radius, x_axis } => {
                if !(radius.is_finite() && *radius > 0.0) {
                    return Err(invalid(format!("surface {id}: a cylinder of radius {radius}")));
                }
                Surface::Cylinder(Cylinder::new(frame(*p, *axis, *x_axis, "cylinder")?, radius * SCALE))
            }
            SurfaceKind::Cone { point: p, axis, radius, sin_half_angle, cos_half_angle, x_axis } => {
                let angle = sin_half_angle.atan2(*cos_half_angle);
                if !(angle != 0.0 && angle.abs() < std::f64::consts::FRAC_PI_2 && *radius >= 0.0) {
                    return Err(invalid(format!("surface {id}: a cone of half-angle {angle} and radius {radius}")));
                }
                Surface::Cone(Cone::new(frame(*p, *axis, *x_axis, "cone")?, angle, radius * SCALE))
            }
            SurfaceKind::Sphere { center, radius, axis, x_axis } => {
                if !(radius.is_finite() && *radius > 0.0) {
                    return Err(invalid(format!("surface {id}: a sphere of radius {radius}")));
                }
                Surface::Sphere(Sphere::new(frame(*center, *axis, *x_axis, "sphere")?, radius * SCALE))
            }
            SurfaceKind::Torus { center, axis, major_radius, minor_radius, x_axis } => {
                let f = frame(*center, *axis, *x_axis, "torus")?;
                if !(*minor_radius > 0.0) {
                    return Err(invalid(format!("surface {id}: a torus of minor radius {minor_radius}")));
                }
                if *major_radius >= 0.0 {
                    Surface::Torus(Torus::new(f, major_radius * SCALE, minor_radius * SCALE))
                } else {
                    // A lemon torus (major radius negative, the part of the spindle torus
                    // inside): the circle of the minor radius about the major one turned.
                    let x = Vector::from(f.x());
                    let centre = point(*center) + x * (major_radius * SCALE);
                    let circle = Circle::new(Frame::new(centre, Direction::from_vector(x.cross(Vector::from(f.z()))), f.x()), minor_radius * SCALE);
                    Surface::Revolution(RevolutionSurface::new(Curve::Circle(circle), Axis::new(point(*center), f.z())))
                }
            }
            SurfaceKind::Nurbs(n) => periodic_if_closed(Surface::BSpline(nurbs_surface(n, id)?)),
            SurfaceKind::Swept { section, direction: d } => Surface::Extrusion(ExtrusionSurface::new(self.curve(*section)?, direction(*d, "sweep")?)),
            SurfaceKind::Spun { profile, base, axis, start_parameter, end_parameter, .. } => {
                // Parasolid parametrizes by the profile's parameter, then the angle; kentron
                // (as OCCT) the angle first, which turns the normal round: the axis reversed
                // makes the two agree.
                let mut curve = self.curve(*profile)?;
                if let (Some(a), Some(b)) = (start_parameter, end_parameter) {
                    let scale = if matches!(curve, Curve::Line(_) | Curve::Parabola(_)) { SCALE } else { 1.0 };
                    let (a, mut b) = (a * scale, b * scale);
                    if let Some(p) = curve.period() {
                        while b <= a {
                            b += p;
                        }
                    }
                    let inside = curve.period().is_some() || (curve.first_parameter() <= a && b <= curve.last_parameter());
                    if a.is_finite() && b.is_finite() && a < b && inside {
                        curve = Curve::Trimmed(TrimmedCurve::new(curve, a, b));
                    }
                }
                let axis = direction(*axis, "spin axis")?;
                Surface::Revolution(RevolutionSurface::new(curve, Axis::new(point(*base), Direction::from_vector(-Vector::from(axis)))))
            }
            SurfaceKind::Offset { basis_surface, offset } => {
                // Offset along the basis' normal "taking into account the surface sense".
                let sign = if sense_positive(self.surface_def(*basis_surface)?.sense) { 1.0 } else { -1.0 };
                let basis = smooth_joins(self.surface(*basis_surface)?);
                Surface::Offset(OffsetSurface::new(basis, sign * offset * SCALE))
            }
            SurfaceKind::BlendedEdge { spine_curve, ranges, .. } => {
                let radius = ranges[0].abs();
                if !(radius > 0.0 && (ranges[1].abs() - radius).abs() <= 1e-9 * radius) {
                    return Err(invalid(format!("surface {id}: a blend of ranges {ranges:?} (only equal ones are read)")));
                }
                let near = self.blend_near(id);
                let spine = self.spine(id, *spine_curve)?;
                pipe(&spine, radius * SCALE, &near).map_err(|e| invalid(format!("surface {id}: blend: {e}")))?
            }
            SurfaceKind::BlendBoundary { .. } => return Err(invalid(format!("surface {id}: a blend's boundary bounds no face"))),
            SurfaceKind::Mesh(_) => return Err(invalid(format!("surface {id}: mesh surfaces are not read"))),
            SurfaceKind::Unsupported { type_name } => return Err(invalid(format!("surface {id}: {type_name} surfaces are not read"))),
        })
    }

    /// How a surface's parameters in the file become kentron's (`None` for a blend's, which
    /// kentron's pipe does not share).
    fn uv_map(&mut self, id: BrepId) -> Result<Option<UvMap>> {
        let def = self.surface_def(id)?;
        let plain = |su: f64, sv: f64| Some(UvMap { su, sv, swap: false });
        Ok(match &def.kind {
            SurfaceKind::Plane { .. } => plain(SCALE, SCALE),
            SurfaceKind::Cylinder { .. } => plain(1.0, SCALE),
            // (v along the axis in the file, along the generator in kentron.)
            SurfaceKind::Cone { cos_half_angle, .. } if *cos_half_angle > 0.0 => plain(1.0, SCALE / cos_half_angle),
            SurfaceKind::Sphere { .. } | SurfaceKind::Nurbs(_) => plain(1.0, 1.0),
            SurfaceKind::Torus { major_radius, .. } if *major_radius >= 0.0 => plain(1.0, 1.0),
            SurfaceKind::Swept { section, .. } => {
                let su = if matches!(self.curve(*section)?, Curve::Line(_) | Curve::Parabola(_)) { SCALE } else { 1.0 };
                plain(su, SCALE)
            }
            SurfaceKind::Spun { profile, .. } => {
                let su = if matches!(self.curve(*profile)?, Curve::Line(_) | Curve::Parabola(_)) { SCALE } else { 1.0 };
                Some(UvMap { su, sv: 1.0, swap: true })
            }
            SurfaceKind::Offset { basis_surface, .. } => self.uv_map(*basis_surface)?,
            _ => None,
        })
    }

    // --- topology ------------------------------------------------------------------------

    fn vertex(&mut self, id: BrepId) -> Result<VertexId> {
        if let Some(&v) = self.vertices.get(&id) {
            return Ok(v);
        }
        let p = self.point_of_vertex(id)?;
        let tolerance = self.at.vertices.get(&id).and_then(|&i| self.m.vertices[i].tolerance).map_or(crate::tolerance::LINEAR, |t| (t * SCALE).max(crate::tolerance::LINEAR));
        let v = self.model.add_vertex(p, tolerance);
        self.vertices.insert(id, v);
        Ok(v)
    }

    /// An edge's curve made from its fins' surfaces (the surfaces their curves lie in), two
    /// of them, intersected along the chord between its two distinct vertices.
    fn between_fins(&mut self, id: BrepId, fins: &[&ps::HalfEdge], ends: [Option<BrepId>; 2]) -> Option<BSplineCurve> {
        let mut surfaces: Vec<BrepId> = Vec::new();
        for f in fins {
            let mut c = f.curve;
            for _ in 0..8 {
                match c.and_then(|c| self.curve_def(c).ok()).map(|d| &d.kind) {
                    Some(CurveKind::Trimmed { basis_curve, .. }) => c = Some(*basis_curve),
                    Some(CurveKind::SurfaceParametric { surface, .. }) => {
                        if !surfaces.contains(surface) {
                            surfaces.push(*surface);
                        }
                        break;
                    }
                    _ => break,
                }
            }
        }
        let [Some(a), Some(b)] = ends else { return None };
        if surfaces.len() != 2 || a == b {
            return None;
        }
        let raw = |v: BrepId| {
            let v = self.at.vertices.get(&v).map(|&i| &self.m.vertices[i])?;
            self.at.points.get(&v.point).map(|&i| self.m.points[i].position)
        };
        let chart = [raw(a)?, raw(b)?];
        let focus = [point(chart[0]), point(chart[1])];
        self.intersection(id, [surfaces[0], surfaces[1]], &chart, &focus, EDGE_REACH, 1e-3).ok()
    }

    fn edge(&mut self, id: BrepId) -> Result<EdgeMade> {
        if let Some(e) = self.edges.get(&id) {
            return Ok(e.clone());
        }
        let e = self.at.edges.get(&id).map(|&i| &self.m.edges[i]).ok_or_else(|| invalid(format!("edge {id} missing")))?;
        let fins: Vec<&ps::HalfEdge> = e.half_edges.iter().filter_map(|h| self.at.fins.get(h).map(|&i| &self.m.half_edges[i])).collect();
        // Its curve: the edge's, or (a tolerant edge) the first of its fins' that kentron
        // makes (a curve in a blend's parameters it does not).
        let candidates: Vec<BrepId> = std::iter::once(e.curve).chain(fins.iter().map(|f| f.curve)).flatten().collect();
        let mut found = None;
        let mut failure = None;
        self.focus = [e.start_vertex, e.end_vertex].iter().flatten().filter_map(|&v| self.point_of_vertex(v).ok()).collect();
        // (Vertices are within their tolerance of the curve, a hundredth of a millimetre and
        // more; another branch of the intersection, millimetres away.)
        self.focus_reach = EDGE_REACH;
        self.focus_aim = 1e-3;
        for c in candidates {
            match self.curve(c) {
                Ok(curve) => {
                    found = Some((c, curve));
                    break;
                }
                Err(err) => failure = failure.or(Some(err)),
            }
        }
        self.focus.clear();
        let (curve_id, curve, same_sense) = match found {
            Some((c, curve)) => {
                let def = self.curve_def(c)?;
                (Some(c), curve, self.runs_along(def)?)
            }
            // None of them made (fins' curves in the parameters of blends, say): the
            // intersection of its fins' surfaces, between its vertices (start to end).
            None => match self.between_fins(id, &fins, [e.start_vertex, e.end_vertex]) {
                Some(curve) => (None, Curve::BSpline(curve), true),
                None => {
                    return Err(match failure {
                        Some(err) => invalid(format!("edge {id}: {err}")),
                        None => invalid(format!("edge {id} has no curve")),
                    });
                }
            },
        };
        // The curves in surfaces' parameters it comes with.
        let mut pcurves = Vec::new();
        for c in std::iter::once(e.curve).chain(fins.iter().map(|f| f.curve)).flatten() {
            if let Ok(ps::CurveGeometry { kind: CurveKind::SurfaceParametric { surface, parameter_curve, .. }, .. }) = self.curve_def(c) {
                if let Ok((pc, _)) = self.surface_parametric(*surface, *parameter_curve) {
                    if !pcurves.iter().any(|(s, _): &(BrepId, Curve2)| s == surface) {
                        pcurves.push((*surface, pc));
                    }
                }
            }
        }
        // (And those made with an intersection curve, its own or a trim's basis, or for
        // the edge itself.)
        if curve_id.is_none() {
            for (s, pc) in self.made_pcurves.get(&id).into_iter().flatten() {
                if !pcurves.iter().any(|(t, _): &(BrepId, Curve2)| t == s) {
                    pcurves.push((*s, pc.clone()));
                }
            }
        }
        let mut basis = curve_id;
        for _ in 0..8 {
            let Some(c) = basis else { break };
            for (s, pc) in self.made_pcurves.get(&c).into_iter().flatten() {
                if !pcurves.iter().any(|(t, _): &(BrepId, Curve2)| t == s) {
                    pcurves.push((*s, pc.clone()));
                }
            }
            basis = match self.curve_def(c).map(|d| &d.kind) {
                Ok(CurveKind::Trimmed { basis_curve, .. }) => Some(*basis_curve),
                _ => None,
            };
        }
        let tolerance = e.tolerance.map_or(crate::tolerance::LINEAR, |t| (t * SCALE).max(crate::tolerance::LINEAR));
        let (start, end, closed) = match (e.start_vertex, e.end_vertex) {
            (Some(a), Some(b)) => (self.vertex(a)?, self.vertex(b)?, a == b),
            // A ring edge (a closed curve without vertices): one at the curve's start.
            _ => {
                let p = curve.point(curve.first_parameter());
                let v = self.model.add_vertex(p, tolerance);
                (v, v, true)
            }
        };
        let (start, end, flipped) = if same_sense { (start, end, false) } else { (end, start, true) };
        let (ps_, pe) = (self.model.point(Shape::from(start)), self.model.point(Shape::from(end)));
        let (first, last) = range(&curve, ps_, pe, closed);
        let edge = self.model.add_edge(start, end, tolerance)?;
        self.model.set_edge_curve(edge.into(), curve.clone(), tolerance)?;
        self.model.set_edge_range(edge.into(), first, last)?;
        // (A vertex off its curve's end: its tolerance covering the gap.)
        for (v, t) in [(start, first), (end, last)] {
            let gap = self.model.point(Shape::from(v)).distance(curve.point(t));
            if gap > self.model.tolerance(Shape::from(v)) && gap <= 1e-2 {
                self.model.set_vertex_tolerance(v, 1.000_000_1 * gap)?;
            }
        }
        let made = EdgeMade { id: edge, flipped, curve, first, last, pcurves };
        self.edges.insert(id, made.clone());
        Ok(made)
    }

    /// Whether an edge on a curve runs along kentron's parameter of it: the curve's sense,
    /// and a trimmed curve's its basis' too (a trim on a basis of negative sense runs it
    /// backwards, from the larger parameter down).
    fn runs_along(&self, def: &ps::CurveGeometry) -> Result<bool> {
        let own = sense_positive(def.sense);
        Ok(match &def.kind {
            CurveKind::Trimmed { basis_curve, .. } => own == self.runs_along(self.curve_def(*basis_curve)?)?,
            _ => own,
        })
    }

    /// The pcurve of an edge on a face's surface: the file's where it gives one that fits,
    /// else the edge's curve projected.
    fn coedge_pcurve(&self, made: &EdgeMade, surface_id: BrepId, surface: &Surface) -> Result<Curve2> {
        let given = made.pcurves.iter().find(|(s, _)| *s == surface_id).map(|(_, c)| c.clone());
        Ok(match given {
            Some(pc) if fits(&pc, &made.span(), surface) => pc,
            Some(pc) if !matches!(surface, Surface::Plane(_) | Surface::Cylinder(_) | Surface::Cone(_) | Surface::Sphere(_) | Surface::Torus(_)) && follows(&pc, &made.span(), surface) => pc,
            given => match (project(&made.span(), surface, given.is_some(), self.precision), given) {
                (Ok(pc), _) => pc,
                (Err(_), Some(pc)) => pc,
                (Err(e), None) => return Err(e),
            },
        })
    }

    /// A blend's spine, made along the part of it the blend lies by.
    fn spine(&mut self, blend: BrepId, spine_curve: BrepId) -> Result<Curve> {
        let near = self.blend_near(blend);
        let radius = match &self.surface_def(blend)?.kind {
            SurfaceKind::BlendedEdge { ranges, .. } => ranges[0].abs().max(ranges[1].abs()) * SCALE,
            _ => 0.0,
        };
        let before = (std::mem::replace(&mut self.focus, near), std::mem::replace(&mut self.focus_reach, 1.01 * radius + 1e-2), std::mem::replace(&mut self.focus_aim, radius + 1e-3));
        let spine = self.curve(spine_curve);
        (self.focus, self.focus_reach, self.focus_aim) = before;
        spine
    }

    /// Points on a blend (for the part of its spine to make its pipe along): its faces'
    /// vertices, points along their ring edges, and the charts of the intersection curves on
    /// it (or on its boundaries).
    fn blend_near(&mut self, id: BrepId) -> Vec<Point> {
        let m = self.m;
        let mut points = Vec::new();
        for &fi in self.faces_on.get(&id).cloned().unwrap_or_default().iter() {
            for l in &m.faces[fi].loops {
                let Some(&li) = self.at.loops.get(l) else { continue };
                for h in &m.loops[li].half_edges {
                    let Some(e) = self.at.fins.get(h).and_then(|&i| m.half_edges[i].edge).and_then(|e| self.at.edges.get(&e)).map(|&i| &m.edges[i]) else { continue };
                    if let (Some(a), Some(b)) = (e.start_vertex, e.end_vertex) {
                        points.extend(self.point_of_vertex(a).ok());
                        points.extend(self.point_of_vertex(b).ok());
                    } else if let Some(c) = e.curve {
                        match self.curve_def(c).map(|d| &d.kind) {
                            Ok(CurveKind::Intersection { chart_points, .. }) => points.extend(chart_points.iter().map(|&p| point(p))),
                            Ok(CurveKind::Circle { .. } | CurveKind::Ellipse { .. } | CurveKind::Nurbs(_)) => {
                                if let Ok(curve) = self.curve(c) {
                                    let (a, b) = (curve.first_parameter(), curve.first_parameter() + curve.period().unwrap_or(curve.last_parameter() - curve.first_parameter()));
                                    points.extend((0..16).map(|k| curve.point(a + (b - a) * k as f64 / 16.0)));
                                }
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        // (Charts too run on past the blend: their points by the faces' only, where these
        // have points to go by.)
        let no_faces = points.is_empty();
        let (lo, hi) = points.iter().fold((Point::new(f64::INFINITY, f64::INFINITY, f64::INFINITY), Point::new(f64::NEG_INFINITY, f64::NEG_INFINITY, f64::NEG_INFINITY)), |(lo, hi), q| {
            (Point::new(lo.x.min(q.x), lo.y.min(q.y), lo.z.min(q.z)), Point::new(hi.x.max(q.x), hi.y.max(q.y), hi.z.max(q.z)))
        });
        let slack = 0.5 * lo.distance(hi) + 10.0;
        let within = |p: &Point| no_faces || p.x >= lo.x - slack && p.x <= hi.x + slack && p.y >= lo.y - slack && p.y <= hi.y + slack && p.z >= lo.z - slack && p.z <= hi.z + slack;
        let mut charts = Vec::new();
        for &ci in self.charts_on.get(&id).map(Vec::as_slice).unwrap_or(&[]) {
            if let CurveKind::Intersection { chart_points, .. } = &m.curves[ci].kind {
                charts.extend(chart_points.iter().map(|&p| point(p)).filter(|p| within(p)));
            }
        }
        points.extend(charts);
        points
    }

    fn face(&mut self, id: BrepId, same_sense: Option<bool>) -> Result<FaceMade> {
        if let Some(f) = self.faces.get(&id) {
            return Ok(f.clone());
        }
        let face = self.at.faces.get(&id).map(|&i| &self.m.faces[i]).ok_or_else(|| invalid(format!("face {id} missing")))?;
        let surface_id = face.surface.ok_or_else(|| invalid(format!("face {id} has no surface")))?;
        let surface = self.surface(surface_id).map_err(|e| invalid(format!("face {id}: {e}")))?;
        let same_sense = same_sense.unwrap_or(sense_positive(face.sense) == sense_positive(self.surface_def(surface_id)?.sense));
        // A face without loops: the whole surface (a sphere, a torus).
        if face.loops.is_empty() {
            let shape = crate::make::face_on_surface(self.model, surface.clone())?;
            let shape = if same_sense { shape } else { shape.reversed() };
            let made = FaceMade { shape, surface, same_sense };
            self.made_faces.push(shape);
            self.faces.insert(id, made.clone());
            return Ok(made);
        }
        let shape = self.model.new_empty(NodeKind::Face);
        self.model.set_face_surface(shape, surface.clone(), crate::tolerance::LINEAR)?;
        let mut loops = Vec::new();
        for l in &face.loops {
            let lp = self.at.loops.get(l).map(|&i| &self.m.loops[i]).ok_or_else(|| invalid(format!("loop {l} missing")))?;
            let mut coedges = Vec::new();
            let mut pole = false;
            for h in &lp.half_edges {
                let fin = self.at.fins.get(h).map(|&i| &self.m.half_edges[i]).ok_or_else(|| invalid(format!("fin {h} missing")))?;
                if fin.dummy {
                    continue;
                }
                // (A loop of one isolated fin: a pole, nothing to bound.)
                let Some(edge) = fin.edge else {
                    pole = true;
                    break;
                };
                let made = self.edge(edge)?;
                let pcurve = self.coedge_pcurve(&made, surface_id, &surface).map_err(|e| invalid(format!("face {id}: edge {edge} ({}): {e}", curve_kind(&made.curve))))?;
                let forward = sense_positive(fin.sense);
                coedges.push((made.id, forward != made.flipped, pcurve, made.first, made.last));
            }
            if pole || coedges.is_empty() {
                continue;
            }
            drop_slits(&mut coedges, &surface);
            let mut coedges = split_at_poles(self.model, &mut self.gaps, coedges, &surface, self.precision)?;
            align_periods(&mut coedges, &surface);
            loops.push((false, coedges));
        }
        let shape = finish_face(self.model, &mut self.gaps, shape, &surface, loops, same_sense)?;
        self.made_faces.push(shape);
        let made = FaceMade { shape, surface, same_sense };
        self.faces.insert(id, made.clone());
        Ok(made)
    }

    /// Which way a blend's face faces: as the face it meets tangentially along an edge
    /// (made already), the pipe kentron makes it on having its own parameters and normal.
    fn blend_sense(&mut self, id: BrepId) -> Result<Option<bool>> {
        let face = &self.m.faces[self.at.faces[&id]];
        let Some(surface_id) = face.surface else { return Ok(None) };
        let pipe = self.surface(surface_id)?;
        for l in &face.loops {
            let Some(&li) = self.at.loops.get(l) else { continue };
            for h in &self.m.loops[li].half_edges {
                let Some(&fi) = self.at.fins.get(h) else { continue };
                let Some(edge) = self.m.half_edges[fi].edge else { continue };
                let e = &self.m.edges[self.at.edges[&edge]];
                for other in &e.half_edges {
                    let Some(neighbour) = self.at.fins.get(other).and_then(|&i| self.m.half_edges[i].loop_id).and_then(|l| self.at.loops.get(&l)).map(|&i| self.m.loops[i].face) else { continue };
                    let Some(n) = self.faces.get(&neighbour).cloned() else { continue };
                    if neighbour == id {
                        continue;
                    }
                    let made = self.edge(edge)?;
                    let p = made.curve.point(0.5 * (made.first + made.last));
                    let normal = |s: &Surface| {
                        let (u, v, _) = crate::geometry::extrema::nearest_on_surface(p, s, None);
                        let (_, du, dv) = s.d1(u, v);
                        du.cross(dv)
                    };
                    let (a, b) = (normal(&n.surface), normal(&pipe));
                    let cos = a.dot(b) / (a.length() * b.length()).max(1e-300);
                    if cos.abs() > 0.5 {
                        return Ok(Some((cos > 0.0) == n.same_sense));
                    }
                }
            }
        }
        Ok(None)
    }

    fn body(&mut self, id: BrepId) -> Result<Shape> {
        if let Some(&s) = self.bodies.get(&id) {
            return Ok(s);
        }
        let body = self.at.bodies.get(&id).map(|&i| &self.m.bodies[i]).ok_or_else(|| invalid(format!("body {id} missing")))?;
        let mut shells: Vec<(Vec<BrepId>, Vec<BrepId>)> = Vec::new();
        for r in &body.regions {
            let Some(&ri) = self.at.regions.get(r) else { continue };
            let region = &self.m.regions[ri];
            if body.kind == ps::BodyKind::Solid && region.kind != RegionKind::Solid {
                continue;
            }
            for s in &region.shells {
                let Some(&si) = self.at.shells.get(s) else { continue };
                let shell = &self.m.shells[si];
                shells.push((shell.back_faces.clone(), shell.front_faces.clone()));
            }
        }
        // Faces of blends last, each facing as the face it meets along an edge.
        let is_blend = |r: &Self, f: &BrepId| {
            r.at.faces.get(f).and_then(|&i| r.m.faces[i].surface).and_then(|s| r.surface_def(s).ok()).is_some_and(|s| matches!(s.kind, SurfaceKind::BlendedEdge { .. }))
        };
        let all: Vec<BrepId> = shells.iter().flat_map(|(b, f)| b.iter().chain(f.iter()).copied()).collect();
        let (mut pending, plain): (Vec<BrepId>, Vec<BrepId>) = all.iter().partition(|f| is_blend(self, f));
        for f in plain {
            self.face(f, None)?;
        }
        while !pending.is_empty() {
            let mut left = Vec::new();
            for &f in &pending {
                match self.blend_sense(f)? {
                    Some(sense) => {
                        self.face(f, Some(sense))?;
                    }
                    None => left.push(f),
                }
            }
            if left.len() == pending.len() {
                // (Blends meeting no other face: as the file says, on the pipe's normal.)
                for &f in &left {
                    self.face(f, None)?;
                }
                break;
            }
            pending = left;
        }
        let mut made_shells = Vec::new();
        for (back, front) in &shells {
            let shell = self.model.new_empty(NodeKind::Shell);
            for f in back {
                let made = self.face(*f, None)?;
                self.model.add(shell, made.shape)?;
            }
            for f in front {
                let made = self.face(*f, None)?;
                self.model.add(shell, made.shape.reversed())?;
            }
            made_shells.push(shell);
        }
        let made = if body.kind == ps::BodyKind::Solid {
            let solid = self.model.new_empty(NodeKind::Solid);
            // (The outer shell first: the one whose box is the largest, as it encloses the
            // voids. Each faces as the file has it, its faces' backs or fronts to the solid
            // region; it isn't measured, which with dense curves round a face takes long.)
            let size = |model: &Model, shell: Shape| {
                let b = crate::properties::bounding_box(model, shell);
                if b.min.x <= b.max.x { b.min.distance(b.max) } else { 0.0 }
            };
            let mut ordered: Vec<(f64, Shape)> = if made_shells.len() == 1 { vec![(0.0, made_shells[0])] } else { made_shells.iter().map(|&s| (size(self.model, s), s)).collect() };
            ordered.sort_by(|a, b| b.0.total_cmp(&a.0));
            for (_, s) in ordered {
                self.model.add(solid, s)?;
            }
            solid
        } else if made_shells.len() == 1 {
            made_shells[0]
        } else {
            let c = self.model.new_empty(NodeKind::Compound);
            for s in made_shells {
                self.model.add(c, s)?;
            }
            c
        };
        self.bodies.insert(id, made);
        Ok(made)
    }

    // --- assembly ------------------------------------------------------------------------

    fn transform(&self, t: &Option<ps::Transform>) -> Result<Transform> {
        let Some(t) = t else { return Ok(Transform::IDENTITY) };
        let r = t.rotation;
        let s = t.scale;
        let m = [
            [r[0][0] * s, r[0][1] * s, r[0][2] * s, t.translation.x * s * SCALE],
            [r[1][0] * s, r[1][1] * s, r[1][2] * s, t.translation.y * s * SCALE],
            [r[2][0] * s, r[2][1] * s, r[2][2] * s, t.translation.z * s * SCALE],
        ];
        Transform::from_rows(m).ok_or_else(|| invalid("an instance's transform is not a placement".into()))
    }

    fn body_node(&mut self, id: BrepId) -> Result<Node> {
        let shape = self.body(id)?;
        let body = &self.m.bodies[self.at.bodies[&id]];
        let mut subshapes = Vec::new();
        let mut faces: Vec<BrepId> = Vec::new();
        for r in &body.regions {
            let Some(&ri) = self.at.regions.get(r) else { continue };
            for s in &self.m.regions[ri].shells {
                let Some(&si) = self.at.shells.get(s) else { continue };
                faces.extend(self.m.shells[si].back_faces.iter().chain(&self.m.shells[si].front_faces));
            }
        }
        let color = self.colour_of("body", id);
        for f in faces {
            let (name, colour) = (self.name_of("face", f), self.colour_of("face", f));
            if name.is_none() && (colour.is_none() || colour == color) {
                continue;
            }
            let Some(shape) = self.faces.get(&f).map(|m| m.shape).or_else(|| self.imported.get(&f).copied()) else { continue };
            let alpha = self.alpha_of("face", f).unwrap_or(1.0);
            subshapes.push(Subshape { shape, name, color: colour.map(|c| [c[0], c[1], c[2], alpha]), layer: None });
        }
        Ok(Node {
            name: self.name_of("body", id).unwrap_or_default(),
            shape: Some(shape),
            color,
            alpha: self.alpha_of("body", id),
            subshapes,
            definition: Some(2 * id as usize),
            ..Node::default()
        })
    }

    fn assembly_node(&mut self, id: BrepId, depth: usize) -> Result<Node> {
        if depth > 64 {
            return Err(invalid(format!("assembly {id} nests in itself")));
        }
        let a = &self.m.assemblies[self.at.assemblies.get(&id).copied().ok_or_else(|| invalid(format!("assembly {id} missing")))?];
        let mut children = Vec::new();
        for i in &a.instances {
            let Some(&ii) = self.at.instances.get(i) else { continue };
            let instance = &self.m.instances[ii];
            if instance.negative {
                continue;
            }
            let mut node = match instance.part {
                InstancePart::Body(b) => self.body_node(b)?,
                InstancePart::Assembly(sub) => self.assembly_node(sub, depth + 1)?,
            };
            node.placement = self.transform(&instance.transform)?;
            if let Some(name) = self.name_of("instance", *i) {
                node.name = name;
            }
            if let Some(c) = self.colour_of("instance", *i) {
                node.occurrence_color = Some([c[0], c[1], c[2], self.alpha_of("instance", *i).unwrap_or(1.0)]);
            }
            children.push(node);
        }
        Ok(Node { name: self.name_of("assembly", id).unwrap_or_default(), children, definition: Some(2 * id as usize + 1), ..Node::default() })
    }

    /// The roots: assemblies no instance places, and bodies none does.
    fn roots(&mut self) -> Result<Vec<Node>> {
        let mut roots = Vec::new();
        for k in 0..self.m.assemblies.len() {
            let a = &self.m.assemblies[k];
            if a.referencing_instances.is_empty() {
                roots.push(self.assembly_node(a.id, 0)?);
            }
        }
        let placed: std::collections::HashSet<BrepId> = self.m.instances.iter().filter_map(|i| match i.part {
            InstancePart::Body(b) => Some(b),
            InstancePart::Assembly(_) => None,
        }).collect();
        for k in 0..self.m.bodies.len() {
            let b = self.m.bodies[k].id;
            if !placed.contains(&b) {
                roots.push(self.body_node(b)?);
            }
        }
        Ok(roots)
    }
}

fn curve_kind(c: &Curve) -> &'static str {
    match c {
        Curve::Line(_) => "line",
        Curve::Circle(_) => "circle",
        Curve::Ellipse(_) => "ellipse",
        Curve::BSpline(_) => "B-spline",
        _ => "curve",
    }
}

/// A Parasolid NURBS curve's B-spline (its periodic ones stored in full, with their
/// imaginary knots: the plain B-spline over the stored range is the same curve).
/// An offset's basis surface without the joins of its B-splines (knots as many times as
/// their degree, where it is only C0 by its parameters) that it is smooth across: those
/// knots lowered to one fewer where that moves it by at most 1e-9 mm. (OpenCascade makes no
/// offset of a basis not C1, and only lowers them itself to 1e-7 mm, and placed elsewhere,
/// its rounding in the poles, not at all.)
fn smooth_joins(surface: Surface) -> Surface {
    const MOVE: f64 = 1e-9;
    fn curve(mut c: BSplineCurve) -> BSplineCurve {
        let p = c.degree();
        let mut i = 1;
        while i + 1 < c.knots().len() {
            let m = c.multiplicities()[i];
            if m >= p && p >= 2 && c.remove_knot(i, p - 1, MOVE) {
                continue;
            }
            i += 1;
        }
        c
    }
    match surface {
        Surface::Extrusion(e) => match e.basis() {
            Curve::BSpline(b) if b.multiplicities().iter().skip(1).rev().skip(1).any(|&m| m >= b.degree()) => {
                Surface::Extrusion(ExtrusionSurface::new(Curve::BSpline(curve(b.clone())), e.direction()))
            }
            _ => Surface::Extrusion(e),
        },
        Surface::BSpline(mut b) => {
            let (pu, pv) = (b.u_degree(), b.v_degree());
            let mut i = 1;
            while i + 1 < b.u_knots().len() {
                if b.u_multiplicities()[i] >= pu && pu >= 2 && b.remove_u_knot(i, pu - 1, MOVE) {
                    continue;
                }
                i += 1;
            }
            let mut i = 1;
            while i + 1 < b.v_knots().len() {
                if b.v_multiplicities()[i] >= pv && pv >= 2 && b.remove_v_knot(i, pv - 1, MOVE) {
                    continue;
                }
                i += 1;
            }
            Surface::BSpline(b)
        }
        other => other,
    }
}

fn nurbs_curve(n: &ps::NurbsCurve, id: BrepId) -> Result<BSplineCurve> {
    let dim = n.vertex_dimension as usize;
    if dim != if n.rational { 4 } else { 3 } {
        return Err(invalid(format!("curve {id}: a 3D B-spline of {dim} coordinates per vertex")));
    }
    let mut poles = Vec::with_capacity(n.control_vertices.len());
    let mut weights = Vec::with_capacity(n.control_vertices.len());
    for c in &n.control_vertices {
        let w = if n.rational { c[3] } else { 1.0 };
        poles.push(Point::new(c[0] / w * SCALE, c[1] / w * SCALE, c[2] / w * SCALE));
        weights.push(w);
    }
    let mults = n.knot_multiplicities.iter().map(|&m| m as usize).collect();
    let curve = BSplineCurve::try_new(poles, n.knots.clone(), mults, n.degree as usize)?;
    Ok(if n.rational { curve.with_weights(weights) } else { curve })
}

fn nurbs_surface(n: &ps::NurbsSurface, id: BrepId) -> Result<BSplineSurface> {
    let dim = n.vertex_dimension as usize;
    if dim != if n.rational { 4 } else { 3 } {
        return Err(invalid(format!("surface {id}: a B-spline of {dim} coordinates per vertex")));
    }
    let (nu, nv) = (n.u_control_vertex_count as usize, n.v_control_vertex_count as usize);
    if n.control_vertices.len() != nu * nv {
        return Err(invalid(format!("surface {id}: {} vertices for a {nu} by {nv} grid", n.control_vertices.len())));
    }
    let mut poles = vec![Vec::with_capacity(nv); nu];
    let mut weights = vec![Vec::with_capacity(nv); nu];
    for (k, c) in n.control_vertices.iter().enumerate() {
        let w = if n.rational { c[3] } else { 1.0 };
        poles[k / nv].push(Point::new(c[0] / w * SCALE, c[1] / w * SCALE, c[2] / w * SCALE));
        weights[k / nv].push(w);
    }
    let mults = |m: &[u16]| m.iter().map(|&x| x as usize).collect::<Vec<_>>();
    let u = KnotVector::new(n.u_knots.clone(), mults(&n.u_knot_multiplicities), n.u_degree as usize);
    let v = KnotVector::new(n.v_knots.clone(), mults(&n.v_knot_multiplicities), n.v_degree as usize);
    let surface = BSplineSurface::try_new(poles, u, v)?;
    Ok(if n.rational { surface.with_weights(weights) } else { surface })
}

/// A 2D B-spline curve of the file in a surface's parameters, mapped into kentron's.
fn pcurve_of(def: &ps::CurveGeometry, map: UvMap) -> Result<Curve2> {
    let CurveKind::Nurbs(n) = &def.kind else {
        return Err(invalid(format!("curve {}: a {} curve in a surface's parameters", def.id, def.kind.as_str())));
    };
    let dim = n.vertex_dimension as usize;
    if dim != if n.rational { 3 } else { 2 } {
        return Err(invalid(format!("curve {}: a 2D B-spline of {dim} coordinates per vertex", def.id)));
    }
    let mut poles = Vec::with_capacity(n.control_vertices.len());
    let mut weights = Vec::with_capacity(n.control_vertices.len());
    for c in &n.control_vertices {
        let w = if n.rational { c[2] } else { 1.0 };
        poles.push(map.apply(c[0] / w, c[1] / w));
        weights.push(w);
    }
    let mults = n.knot_multiplicities.iter().map(|&m| m as usize).collect();
    let curve = BSplineCurve2::try_new(poles, n.knots.clone(), mults, n.degree as usize)?;
    Ok(Curve2::BSpline(if n.rational { curve.with_weights(weights) } else { curve }))
}

/// The cubic B-spline through an intersection curve's chart points (at their distances
/// along the chart), which Parasolid places within its chordal tolerance of the curve:
/// periodic where the chart closes (a whole loop, which an edge may run through its start).
fn through_chart(points: &[ps::Vector3], id: BrepId) -> Result<BSplineCurve> {
    let mut pts: Vec<Point> = Vec::with_capacity(points.len());
    for p in points {
        let q = point(*p);
        if pts.last().is_none_or(|l: &Point| l.distance(q) > 1e-9) {
            pts.push(q);
        }
    }
    if pts.len() < 2 {
        return Err(invalid(format!("curve {id}: an intersection curve charted by {} points", pts.len())));
    }
    interpolate_chain(pts)
}

/// The cubic B-spline through points at their distances along them: periodic where the
/// last is the first again (and four or more others remain).
fn interpolate_chain(mut pts: Vec<Point>) -> Result<BSplineCurve> {
    let closed = pts.len() >= 5 && pts[0].distance(pts[pts.len() - 1]) <= 1e-9;
    if closed {
        pts.pop();
    }
    let mut params = vec![0.0];
    for w in pts.windows(2) {
        params.push(params.last().copied().unwrap_or(0.0) + w[0].distance(w[1]).max(1e-12));
    }
    if closed {
        let period = params[params.len() - 1] + pts[pts.len() - 1].distance(pts[0]).max(1e-12);
        return crate::geometry::fit::interpolate_periodic_with_parameters(&pts, &params, period);
    }
    crate::geometry::fit::interpolate_with_parameters(&pts, &params)
}

/// The pipe of `radius` around `spine` (the surface a rolling ball's blend lies on, the
/// ball's centre running along the spine): a cylinder about a line, a torus about a circle;
/// else a rational B-spline, the circle's quadratic arcs (exact) moved along the spine by a
/// rotation-minimizing frame, the moving poles cubic in the spine's parameter, sampled more
/// finely until within 1e-6 mm of the pipe. Over the part of the spine `near` points lie by.
fn pipe(spine: &Curve, radius: f64, near: &[Point]) -> Result<Surface> {
    match spine {
        Curve::Line(l) => return Ok(Surface::Cylinder(Cylinder::new(Frame::from_z(l.origin, l.direction), radius))),
        Curve::Circle(c) if c.radius() > radius => return Ok(Surface::Torus(Torus::new(*c.frame(), c.radius(), radius))),
        Curve::Trimmed(t) => {
            if let Curve::Line(_) | Curve::Circle(_) = t.basis() {
                return pipe(t.basis(), radius, near);
            }
        }
        _ => {}
    }
    // The spine's range near the face (a little beyond): round a closed spine, the
    // shortest arc holding the face's points (the complement of the widest gap between
    // them).
    let (lo, hi) = (spine.first_parameter(), spine.last_parameter());
    let (s, e) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (-1e6, 1e6) };
    let mut ts: Vec<f64> = near.iter().map(|&p| crate::geometry::extrema::nearest_on_curve(p, spine, s, e).parameter).collect();
    let (mut a, mut b) = (f64::INFINITY, f64::NEG_INFINITY);
    if let (Some(period), false) = (spine.period(), ts.is_empty()) {
        for t in &mut ts {
            *t = lo + (*t - lo).rem_euclid(period);
        }
        ts.sort_by(f64::total_cmp);
        let mut widest = (ts[0] + period - ts[ts.len() - 1], ts.len() - 1);
        for i in 0..ts.len() - 1 {
            if ts[i + 1] - ts[i] > widest.0 {
                widest = (ts[i + 1] - ts[i], i);
            }
        }
        if widest.0 < 0.05 * period {
            // (A face all round the spine: the whole of it.)
            a = lo;
            b = lo + period;
        } else {
            let k = widest.1;
            a = ts[(k + 1) % ts.len()];
            b = ts[k];
            if b < a {
                b += period;
            }
        }
    } else {
        for &t in &ts {
            a = a.min(t);
            b = b.max(t);
        }
    }
    if !(a < b) {
        if lo.is_finite() && hi.is_finite() {
            (a, b) = (lo, hi);
        } else {
            return Err(invalid("a blend's spine without a range".into()));
        }
    }
    // Where the face lies round the spine (its points' mean offset from the spine): the
    // pipe's seam, where its circles start, put the other side, out of the face's way.
    let mut toward = Vector::new(0.0, 0.0, 0.0);
    for &p in near {
        let c = crate::geometry::extrema::nearest_on_curve(p, spine, s, e).point;
        let d = p - c;
        if d.length() > 1e-12 {
            toward = toward + d.normalized();
        }
    }
    let away = (toward.length() > 1e-9).then(|| -toward.normalized());
    let whole = spine.period().is_some_and(|p| (b - a - p).abs() <= 1e-12 * p);
    let margin = if whole { 0.0 } else { 0.05 * (b - a) };
    let (a, b) = if spine.period().is_some() { (a - margin, b + margin) } else { ((a - margin).max(lo), (b + margin).min(hi)) };
    let mut n = 16;
    loop {
        let (surface, error) = pipe_sampled(spine, radius, a, b, n, away)?;
        if error <= 1e-6 || n >= 2048 {
            return Ok(Surface::BSpline(surface));
        }
        n *= 2;
    }
}

/// The pipe from `n` samples of the spine over `[a, b]`, and how far it strays from the
/// true pipe halfway between them.
fn pipe_sampled(spine: &Curve, radius: f64, a: f64, b: f64, n: usize, away: Option<Vector>) -> Result<(BSplineSurface, f64)> {
    let ts: Vec<f64> = (0..=n).map(|i| a + (b - a) * i as f64 / n as f64).collect();
    let mut centres = Vec::with_capacity(ts.len());
    let mut tangents = Vec::with_capacity(ts.len());
    for &t in &ts {
        let (p, d) = spine.d1(t);
        let l = d.length();
        if !(l > 1e-300) {
            return Err(invalid("a blend's spine without a tangent".into()));
        }
        centres.push(p);
        tangents.push(d * (1.0 / l));
    }
    // A rotation-minimizing frame by double reflection (Wang, Jüttler, Zheng and Liu 2008).
    let t0 = tangents[0];
    let seed = if t0.x.abs() < 0.9 { Vector::new(1.0, 0.0, 0.0) } else { Vector::new(0.0, 1.0, 0.0) };
    let seed = match away {
        Some(d) if (d - t0 * d.dot(t0)).length() > 1e-3 => d,
        _ => seed,
    };
    let mut r = (seed - t0 * seed.dot(t0)).normalized();
    let mut rs = vec![r];
    for i in 0..n {
        let v1 = centres[i + 1] - centres[i];
        let c1 = v1.dot(v1);
        let (rl, tl) = if c1 > 1e-300 { (r - v1 * (2.0 / c1 * v1.dot(r)), tangents[i] - v1 * (2.0 / c1 * v1.dot(tangents[i]))) } else { (r, tangents[i]) };
        let v2 = tangents[i + 1] - tl;
        let c2 = v2.dot(v2);
        r = if c2 > 1e-300 { rl - v2 * (2.0 / c2 * v2.dot(rl)) } else { rl };
        r = (r - tangents[i + 1] * r.dot(tangents[i + 1])).normalized();
        rs.push(r);
    }
    // The circle's nine poles (quadratic, rational) at each sample.
    let h = std::f64::consts::FRAC_1_SQRT_2;
    let corners: [(f64, f64, f64); 9] = [(1.0, 0.0, 1.0), (1.0, 1.0, h), (0.0, 1.0, 1.0), (-1.0, 1.0, h), (-1.0, 0.0, 1.0), (-1.0, -1.0, h), (0.0, -1.0, 1.0), (1.0, -1.0, h), (1.0, 0.0, 1.0)];
    let mut columns: Vec<BSplineCurve> = Vec::with_capacity(9);
    for &(cx, cy, _) in &corners {
        let pts: Vec<Point> = (0..=n).map(|i| {
            let s = tangents[i].cross(rs[i]);
            centres[i] + (rs[i] * cx + s * cy) * radius
        }).collect();
        columns.push(crate::geometry::fit::interpolate_with_parameters(&pts, &ts)?);
    }
    let rows = columns[0].poles().len();
    let poles: Vec<Vec<Point>> = (0..rows).map(|i| columns.iter().map(|c| c.poles()[i]).collect()).collect();
    let weights: Vec<Vec<f64>> = (0..rows).map(|_| corners.iter().map(|c| c.2).collect()).collect();
    let u = KnotVector::new(columns[0].knots().to_vec(), columns[0].multiplicities().to_vec(), columns[0].degree());
    let q = std::f64::consts::FRAC_PI_2;
    let v = KnotVector::new(vec![0.0, q, 2.0 * q, 3.0 * q, 4.0 * q], vec![3, 2, 2, 2, 3], 2);
    let surface = BSplineSurface::try_new(poles, u, v)?.with_weights(weights);
    let surface = surface.converted_to_periodic(false, true).unwrap_or(surface);
    // How far from the pipe halfway between samples (and at them, for the fit's own error).
    let mut error: f64 = 0.0;
    for i in 0..n {
        for t in [ts[i], 0.5 * (ts[i] + ts[i + 1])] {
            let c = spine.point(t);
            for k in 0..8 {
                let p = surface.point(t, k as f64 * std::f64::consts::FRAC_PI_4 + 0.3);
                error = error.max((p.distance(c) - radius).abs());
            }
        }
    }
    Ok((surface, error))
}

/// A surface with the parameters of the last foot found on it (where to start the next).
struct OnSurface {
    surface: Surface,
    start: Option<(f64, f64)>,
    /// Whether the last foot found is on the surface's boundary (its parameters' bounds), the
    /// point it was found for out across it: points there are taken on its tangent plane
    /// (where it `extends` so).
    at_boundary: bool,
    extends: bool,
    /// The parameters of the last foot found.
    last: Point2,
}

impl OnSurface {
    /// The point of the surface nearest `x` (near the last one found) and the unit normal
    /// there.
    fn foot(&mut self, x: Point) -> (Point, Vector) {
        let (u, v) = match self.surface.parameters(x) {
            Some(uv) => uv,
            None => {
                // (Newton's from the last foot; the nearest point searched for where that
                // lands off the surface's point nearest: the points refined come in no order
                // along the curve.)
                let near = self.start.map(|start| crate::geometry::extrema::newton_on_surface(x, &self.surface, start)).filter(|f| f.2 <= 1e-3);
                let (u, v, _) = near.unwrap_or_else(|| crate::geometry::extrema::nearest_on_surface(x, &self.surface, self.start));
                self.start = Some((u, v));
                (u, v)
            }
        };
        self.last = Point2::new(u, v);
        let (q, du, dv) = self.surface.d1(u, v);
        // (On a boundary, with `x` out across it: -1 at the low bound, +1 at the high one,
        // along that parameter's derivative.)
        let (u0, u1, v0, v1) = self.surface.bounds();
        let out = |t: f64, a: f64, b: f64, d: Vector| {
            let near = |c: f64| c.is_finite() && (t - c).abs() <= 1e-9 * (1.0 + c.abs());
            let along = (x - q).dot(d);
            (near(a) && along < 0.0) || (near(b) && along > 0.0)
        };
        let offside = (x - q).length();
        self.at_boundary = offside > 0.0
            && ((!self.surface.is_u_closed() && out(u, u0, u1, du)) || (!self.surface.is_v_closed() && out(v, v0, v1, dv)));
        let n = du.cross(dv);
        let l = n.length();
        (q, if l > 1e-300 { n * (1.0 / l) } else { n })
    }
}

/// The point on both surfaces near `p` in the plane through it across `t` (Newton's steps on
/// the two surfaces' tangent planes and that one); `None` where the surfaces are tangent.
fn onto_both(p: Point, t: Vector, a: &mut OnSurface, b: &mut OnSurface) -> Option<Point> {
    let t = t.normalized();
    let mut x = p;
    let size = 1.0 + (p - Point::ORIGIN).length();
    for _ in 0..30 {
        let (qa, na) = a.foot(x);
        let (qb, nb) = b.foot(x);
        let f = [na.dot(x - qa), nb.dot(x - qb), t.dot(x - p)];
        let m = [[na.x, na.y, na.z], [nb.x, nb.y, nb.z], [t.x, t.y, t.z]];
        let det = m[0][0] * (m[1][1] * m[2][2] - m[1][2] * m[2][1]) - m[0][1] * (m[1][0] * m[2][2] - m[1][2] * m[2][0]) + m[0][2] * (m[1][0] * m[2][1] - m[1][1] * m[2][0]);
        if !(det.abs() > 1e-8) {
            return None;
        }
        // (Cramer's rule.)
        let solve = |k: usize| {
            let mut c = m;
            for r in 0..3 {
                c[r][k] = f[r];
            }
            (c[0][0] * (c[1][1] * c[2][2] - c[1][2] * c[2][1]) - c[0][1] * (c[1][0] * c[2][2] - c[1][2] * c[2][0]) + c[0][2] * (c[1][0] * c[2][1] - c[1][1] * c[2][0])) / det
        };
        let step = Vector::new(solve(0), solve(1), solve(2));
        x = x - step;
        if step.length() <= 1e-13 * size {
            break;
        }
    }
    // (On both, not only in their tangent planes at feet found wrong; beyond a surface's
    // boundary, on its tangent plane there.)
    let (qa, _) = a.foot(x);
    let on_a = (a.extends && a.at_boundary) || qa.distance(x) <= 1e-9 * size;
    let (qb, _) = b.foot(x);
    let on_b = (b.extends && b.at_boundary) || qb.distance(x) <= 1e-9 * size;
    (on_a && on_b).then_some(x)
}

/// [`onto_both`], with the point's parameters on the two surfaces.
fn onto_both_at(p: Point, t: Vector, a: &mut OnSurface, b: &mut OnSurface) -> Option<(Point, [Point2; 2])> {
    onto_both(p, t, a, b).map(|x| (x, [a.last, b.last]))
}

/// A curve refined onto two surfaces: its points' parameters along it (`params`) and on the
/// surfaces (`uvs`), where it is open.
struct Refined {
    curve: BSplineCurve,
    params: Vec<f64>,
    uvs: Vec<[Point2; 2]>,
}

/// The cubic B-spline through `curve`'s points moved by `refine` (each given its tangent),
/// points added (moved so too) halfway between those it strays from by more than 1e-7 mm,
/// up to 4096 points, over `part` of it (else all), those that do not move onto it left
/// out; `None` where a quarter of the first ones do not. A periodic curve made whole stays so.
fn refined_curve(curve: BSplineCurve, mut refine: Box<dyn FnMut(Point, Vector) -> Option<(Point, [Point2; 2])> + '_>, part: Option<(f64, f64)>) -> Option<Refined> {
    let closed = curve.period().is_some() && part.is_none();
    let (lo, hi) = part.unwrap_or((curve.first_parameter(), curve.first_parameter() + curve.period().unwrap_or(curve.last_parameter() - curve.first_parameter())));
    let n0 = if part.is_some() { 16 } else { curve.poles().len().max(4) };
    // (Round a closed curve, the last point is the first again.)
    let ts: Vec<f64> = (0..=n0).map(|i| lo + (hi - lo) * i as f64 / n0 as f64).collect();
    let raw: Vec<(Point, Vector)> = ts.iter().map(|&t| curve.d1(t)).collect();
    // (A point moved further than its neighbours are apart, or a tenth of a millimetre, has
    // gone to another branch.)
    let mut pts: Vec<Point> = Vec::with_capacity(raw.len());
    let mut uvs: Vec<[Point2; 2]> = Vec::with_capacity(raw.len());
    let mut tangents: Vec<Vector> = Vec::with_capacity(raw.len());
    let mut missed = 0;
    for (i, &(p, d)) in raw.iter().enumerate() {
        if closed && i == n0 {
            if let (Some(&first), Some(&uv)) = (pts.first(), uvs.first()) {
                pts.push(first);
                uvs.push(uv);
            }
            break;
        }
        let gap = |j: usize| raw[j].0.distance(p);
        let spacing = if i > 0 { gap(i - 1) } else { 0.0 }.max(if i < n0 { gap(i + 1) } else { 0.0 });
        // (A point that does not move onto the curve, or goes to another branch, left out.)
        match refine(p, d) {
            Some((q, uv)) if q.distance(p) <= 0.1 + spacing => {
                pts.push(q);
                uvs.push(uv);
                tangents.push(d);
            }
            _ => missed += 1,
        }
    }
    if 4 * missed > n0 + 1 || pts.len() < 4 {
        return None;
    }
    // (Each on along the curve from the last, or they have gone to where its surfaces meet
    // otherwise.)
    if pts.windows(2).zip(&tangents).any(|(w, t)| (w[1] - w[0]).dot(*t) <= 0.0) {
        return None;
    }

    let mut current = (curve, Vec::new(), Vec::new());
    for _round in 0..8 {
        let fitted = interpolate_chain(pts.clone()).ok()?;
        // (The fit's parameters at the points: their distances along the chain.)
        let mut params = vec![fitted.first_parameter()];
        for w in pts.windows(2) {
            params.push(params.last().copied().unwrap_or(0.0) + w[0].distance(w[1]).max(1e-12));
        }
        let mut next = Vec::with_capacity(2 * pts.len());
        let mut next_uvs = Vec::with_capacity(2 * pts.len());
        let mut added = 0;
        for i in 0..pts.len() {
            next.push(pts[i]);
            next_uvs.push(uvs[i]);
            if i + 1 == pts.len() {
                break;
            }
            let (m, d) = fitted.d1(0.5 * (params[i] + params[i + 1]));
            // (A midpoint that does not move onto the curve near the fit, left out.)
            let between = |on: &Point| {
                let (a, b) = (pts[i], pts[i + 1]);
                let s = (*on - a).dot(b - a);
                s > 0.0 && s < (b - a).dot(b - a)
            };
            // (The fit strays from a smooth curve between points far less than they are apart.)
            let Some((on, uv)) = refine(m, d).filter(|(on, _)| on.distance(m) <= 0.25 * pts[i].distance(pts[i + 1]) + 1e-7 && between(on)) else { continue };
            if on.distance(m) > 1e-7 && next.len() < 4096 {
                next.push(on);
                next_uvs.push(uv);
                added += 1;
            }
        }
        current = (fitted, params, std::mem::take(&mut uvs));
        if added == 0 {
            break;
        }
        pts = next;
        uvs = next_uvs;
    }
    let (curve, params, uvs) = current;
    // (Round a closed curve, its points' parameters are not kept.)
    let open = curve.period().is_none() && params.len() == uvs.len();
    Some(Refined { curve, params: if open { params } else { Vec::new() }, uvs: if open { uvs } else { Vec::new() } })
}

/// How near an intersection curve must pass an edge's vertices (they are within their
/// tolerance of it, a hundredth of a millimetre and more; another branch, millimetres away).
const EDGE_REACH: f64 = 0.1;

/// A blend's contact curve with a support: the support's points nearest the spine (where the
/// ball, centred on the spine, touches it), as a function of the spine's parameter, over the
/// part of the spine by the focus points (else from the chart's first point to its last),
/// running the way the chart does; `None` where it does not pass by them all (within `reach`;
/// the chart's points within a tenth of a millimetre).
fn contact_curve(chart: &[ps::Vector3], spine: &Curve, support: &mut OnSurface, focus: &[Point], reach: f64) -> Option<BSplineCurve> {
    let (lo, hi) = (spine.first_parameter(), spine.last_parameter());
    let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (-1e6, 1e6) };
    let chart: Vec<Point> = chart.iter().map(|&p| point(p)).collect();
    let on_spine = |p: Point| crate::geometry::extrema::nearest_on_curve(p, spine, lo, hi).parameter;
    let (t0, t1) = if focus.is_empty() {
        let (first, last) = (*chart.first()?, *chart.last()?);
        let (t0, mut t1, mut tm) = (on_spine(first), on_spine(last), on_spine(chart[chart.len() / 2]));
        // Round a closed spine, the way through the chart's middle.
        if let Some(period) = spine.period() {
            let unwrap = |t: f64| t0 + (t - t0).rem_euclid(period);
            (t1, tm) = (unwrap(t1), unwrap(tm));
            if tm > t1 {
                t1 -= period;
            }
            if (t1 - t0).abs() <= 1e-12 * period {
                t1 = t0 + if tm > t0 { period } else { -period };
            }
        }
        (t0, t1)
    } else {
        // The focus points' span along the spine (round a closed one, the shortest arc
        // holding them), a little beyond; run the way the chart runs there.
        let mut ts: Vec<f64> = focus.iter().map(|&p| on_spine(p)).collect();
        let (mut a, mut b) = (f64::INFINITY, f64::NEG_INFINITY);
        if let Some(period) = spine.period() {
            for t in &mut ts {
                *t = lo + (*t - lo).rem_euclid(period);
            }
            ts.sort_by(f64::total_cmp);
            let mut widest = (ts[0] + period - ts[ts.len() - 1], ts.len() - 1);
            for i in 0..ts.len() - 1 {
                if ts[i + 1] - ts[i] > widest.0 {
                    widest = (ts[i + 1] - ts[i], i);
                }
            }
            a = ts[(widest.1 + 1) % ts.len()];
            b = ts[widest.1];
            if b < a {
                b += period;
            }
        } else {
            for &t in &ts {
                a = a.min(t);
                b = b.max(t);
            }
        }
        let margin = 0.1 * (b - a) + if spine.period().is_some() { 0.02 } else { 0.5 };
        let (a, b) = if spine.period().is_some() { (a - margin, b + margin) } else { ((a - margin).max(lo), (b + margin).min(hi)) };
        let middle = spine.point(0.5 * (a + b));
        let along = chart
            .windows(2)
            .min_by(|u, v| (u[0].distance(middle) + u[1].distance(middle)).total_cmp(&(v[0].distance(middle) + v[1].distance(middle))))
            .map(|w| w[1] - w[0])?;
        let (_, d) = spine.d1(0.5 * (a + b));
        if d.dot(along) >= 0.0 { (a, b) } else { (b, a) }
    };
    if !(t1 != t0) {
        return None;
    }
    let mut foot = |s: f64| support.foot(spine.point(t0 + (t1 - t0) * s)).0;
    let curve = through_function(&mut foot, 0.0, 1.0, &[]).ok()?;
    let (a, b) = (curve.first_parameter(), curve.last_parameter());
    let curve = Curve::BSpline(curve);
    let near = |p: Point, within: f64| crate::geometry::extrema::nearest_on_curve(p, &curve, a, b).point.distance(p) <= within;
    let by = if focus.is_empty() { chart.iter().all(|&c| near(c, 0.1)) } else { focus.iter().all(|&c| near(c, reach)) };
    let Curve::BSpline(curve) = curve else { return None };
    by.then_some(curve)
}

/// A cubic B-spline through points of `at` over `[lo, hi]` at their own parameters: 8 evenly
/// spaced at first, and at the `breaks` (where `at` may turn), with points added halfway
/// between those the curve strays from `at` by more than 1e-7 mm (until it doesn't, or there
/// are 4096): many only where `at` turns sharply.
fn through_function(at: &mut dyn FnMut(f64) -> Point, lo: f64, hi: f64, breaks: &[f64]) -> Result<BSplineCurve> {
    let mut params: Vec<f64> = (0..=8).map(|i| lo + (hi - lo) * f64::from(i) / 8.0).chain(breaks.iter().copied()).collect();
    params.sort_by(f64::total_cmp);
    let close = 1e-12 * (hi - lo).abs().max(1.0);
    params.dedup_by(|b, a| (*b - *a).abs() <= close);
    let mut points: Vec<Point> = params.iter().map(|&t| at(t)).collect();
    loop {
        let curve = crate::geometry::fit::interpolate_with_parameters(&points, &params)?;
        let mut next_params = Vec::with_capacity(2 * params.len());
        let mut next_points = Vec::with_capacity(2 * params.len());
        let mut added = 0;
        for i in 0..params.len() {
            next_params.push(params[i]);
            next_points.push(points[i]);
            if i + 1 == params.len() {
                break;
            }
            let t = 0.5 * (params[i] + params[i + 1]);
            if t - params[i] <= close {
                continue;
            }
            let p = at(t);
            if curve.point(t).distance(p) > 1e-7 && params.len() + added < 4096 {
                next_params.push(t);
                next_points.push(p);
                added += 1;
            }
        }
        if added == 0 {
            return Ok(curve);
        }
        params = next_params;
        points = next_points;
    }
}

/// The unit direction of the curve two surfaces meet along, near `x` (their normals' cross
/// product there); `None` where they are tangent.
fn crossing_direction(x: Point, a: &mut OnSurface, b: &mut OnSurface) -> Option<Vector> {
    let (_, na) = a.foot(x);
    let (_, nb) = b.foot(x);
    let t = na.cross(nb);
    (t.length() > 1e-6).then(|| t.normalized())
}

/// The intersection curve of two surfaces through the region of `focus` (and a little
/// beyond), marched along from a point of the curve near a focus point (each step predicted
/// along the curve's direction, then moved onto both surfaces), running the way `chart` does;
/// then refined as [`refined_curve`] does. `None` where no focus point leads to the curve or
/// the march fails.
fn marched_curve(focus: &[Point], chart: &[Point], a: &mut OnSurface, b: &mut OnSurface) -> Option<Refined> {
    let n = focus.len() as f64;
    let centre = Point::ORIGIN + focus.iter().fold(Vector::new(0.0, 0.0, 0.0), |s, &p| s + (p - Point::ORIGIN)) * (1.0 / n);
    let reach = focus.iter().map(|p| p.distance(centre)).fold(0.0, f64::max);
    let margin = 0.2 * reach + 2.0;
    let mut start = None;
    for &p in focus {
        let Some(t) = crossing_direction(p, a, b) else { continue };
        if let Some(q) = onto_both(p, t, a, b) {
            if q.distance(p) <= 10.0 {
                start = Some(q);
                break;
            }
        }
    }
    let x0 = start?;
    // (Which way the chart runs, by its segment nearest the start.)
    let along = chart
        .windows(2)
        .min_by(|u, v| (u[0].distance(x0) + u[1].distance(x0)).total_cmp(&(v[0].distance(x0) + v[1].distance(x0))))
        .map(|w| w[1] - w[0])?;
    let t0 = crossing_direction(x0, a, b)?;
    let t0 = if t0.dot(along) >= 0.0 { t0 } else { -t0 };
    let mut sides: [Vec<Point>; 2] = [Vec::new(), Vec::new()];
    let hmax = (reach / 8.0).clamp(0.05, 5.0);
    let mut closed = false;
    for (k, sign) in [(0, 1.0), (1, -1.0)] {
        if closed {
            break;
        }
        let (mut x, mut previous, mut h, mut travelled) = (x0, t0 * sign, hmax / 4.0, 0.0);
        for _ in 0..4000 {
            if x.distance(centre) > reach + margin {
                break;
            }
            // (Round a closed loop, back at the start.)
            if travelled > 4.0 * hmax && x.distance(x0) <= 1.5 * h {
                closed = true;
                sides[k].pop();
                break;
            }
            let mut t = crossing_direction(x, a, b)?;
            if t.dot(previous) < 0.0 {
                t = -t;
            }
            let p = x + t * h;
            match onto_both(p, t, a, b) {
                Some(q) if q.distance(p) <= 0.1 * h => {
                    travelled += q.distance(x);
                    sides[k].push(q);
                    x = q;
                    previous = t;
                    h = (1.5 * h).min(hmax);
                }
                _ => {
                    h *= 0.5;
                    if h < 1e-6 {
                        return None;
                    }
                }
            }
        }
    }
    let [ahead, behind] = sides;
    let points: Vec<Point> = behind.into_iter().rev().chain(std::iter::once(x0)).chain(ahead).collect();
    if points.len() < 4 {
        return None;
    }
    let curve = if closed { interpolate_chain(points.iter().copied().chain(std::iter::once(points[0])).collect()) } else { interpolate_chain(points) }.ok()?;
    refined_curve(curve.clone(), Box::new(|p, t| onto_both_at(p, t, a, b)), None).or(Some(Refined { curve, params: Vec::new(), uvs: Vec::new() }))
}

/// Whether `curve` passes within `reach` of every one of `points`.
fn passes_by(curve: &Curve, points: &[Point], reach: f64) -> bool {
    let (lo, hi) = (curve.first_parameter(), curve.last_parameter());
    let (lo, hi) = if lo.is_finite() && hi.is_finite() { (lo, hi) } else { (-1e6, 1e6) };
    points.iter().all(|&p| crate::geometry::extrema::nearest_on_curve(p, curve, lo, hi).point.distance(p) <= reach)
}

/// The curve in `surface`'s parameters through `uvs` at `params` (each unwrapped round a
/// closed direction to follow on from the one before); `None` where it does not fit.
fn pcurve_through(surface: &Surface, params: &[f64], uvs: impl Iterator<Item = Point2>) -> Option<Curve2> {
    let (u0, u1, v0, v1) = surface.bounds();
    let periods = [surface.is_u_closed().then_some(u1 - u0), surface.is_v_closed().then_some(v1 - v0)];
    let mut points: Vec<Point2> = Vec::with_capacity(params.len());
    for uv in uvs {
        let mut q = [uv.x, uv.y];
        if let Some(previous) = points.last() {
            for (k, period) in periods.iter().enumerate() {
                if let Some(period) = period.filter(|p| p.is_finite() && *p > 0.0) {
                    let before = [previous.x, previous.y][k];
                    q[k] += period * ((before - q[k]) / period).round();
                }
            }
        }
        points.push(Point2::new(q[0], q[1]));
    }
    if points.len() != params.len() || points.len() < 2 {
        return None;
    }
    crate::geometry::fit::interpolate_with_parameters(&points, params).ok().map(Curve2::BSpline)
}

#[cfg(test)]
mod tests;
