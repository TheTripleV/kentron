//! kentron's own documents (`.kentron`): exact shapes with the structure and names an
//! application edits them by, in one file.
//!
//! A document holds
//! - its **shapes**, exactly, as OCCT's binary BRep holds them ([`super::brep`]: any OCCT
//!   program, FreeCAD among them, reads that part as it is);
//! - its **tree**: products and their occurrences as STEP and Parasolid files have them
//!   ([`Node`]: names, colours and opacity, placements, materials, layers, what occurrences
//!   share a product), and names and colours of faces, edges and wires within shapes
//!   (a feature's name on the faces it made, a face's colour);
//! - the **design** it was made by, as the application that made it keeps that: its feature
//!   list, sketches and constraints, variables, ..., in the application's own form, kept as
//!   written (kentron does not rebuild designs; the shapes are their result, readable without
//!   the application);
//! - any other **sections** an application adds, kept as they are by readers that do not
//!   know them.
//!
//! The file: a first line `KENTRON <version>`; then sections, each a line `<name> <length>`
//! (a name of letters, digits, `-`, `_` and `.`; its length in bytes) followed by that many
//! bytes and a line end; last a line `end 0`. The sections kentron writes:
//! - `tree`: JSON (UTF-8): `{"format":"kentron","version":1,"units":"mm","properties":{..},
//!   "design":{"type":..}|null,"roots":[node..]}`, a node being `{"name","shape","placement",
//!   "color","alpha","definition","layer","material","external","occurrence_color",
//!   "occurrence_layer","subshapes","children"}`. `shape` is the index of its shape among the
//!   compound's children in `shapes` (or null); `placement` the 12 numbers of its rows
//!   (3 × 4, millimetres); a subshape is `{"kind":"face"|"edge"|"wire","index","name",
//!   "color","layer"}`, `index` counting that kind's distinct sub-shapes of the node's shape in
//!   the order exploring it finds them.
//! - `shapes`: binary BRep of a compound of the tree's shapes, in order.
//! - `design`: the application's design, bytes as given (its type, a media type such as
//!   `application/vnd.freeshape+json`, in the tree's `design.type`).
//!
//! Lengths are millimetres, as everywhere in kentron.

use std::io::{Read, Write};

use super::json::{self, Value};
use super::step::{Material, Node, Subshape};
use crate::error::{Error, Result};
use crate::math::Transform;
use crate::topology::{Model, NodeKind, Shape};

/// The format's version: the first line's number, and the tree's `version`.
pub const VERSION: u32 = 1;

/// A document's contents, besides its shapes (in the model).
#[derive(Debug, Clone, Default)]
pub struct Document {
    /// Products and their occurrences, each node's shape in the model.
    pub roots: Vec<Node>,
    /// Properties of the document as a whole (creator, title, ...), in order.
    pub properties: Vec<(String, String)>,
    /// The design the shapes were made by, in the form of the application that made it.
    pub design: Option<Design>,
    /// Other sections, by name, kept as read.
    pub sections: Vec<(String, Vec<u8>)>,
}

/// An application's design: its media type and its bytes.
#[derive(Debug, Clone, PartialEq)]
pub struct Design {
    pub kind: String,
    pub data: Vec<u8>,
}

/// The sections kentron itself writes (others are an application's own).
const OWN: [&str; 3] = ["tree", "shapes", "design"];

/// Writes `document`, its nodes' shapes from `model`.
pub fn write(model: &Model, document: &Document, out: &mut dyn Write) -> Result<()> {
    let mut shapes: Vec<Shape> = Vec::new();
    let mut roots = Vec::new();
    for node in &document.roots {
        roots.push(node_json(model, node, &mut shapes, 0)?);
    }
    let compound = {
        // (A compound of them, made in a model of its own: writing changes nothing here.)
        let mut scratch = model.clone();
        let c = scratch.new_empty(NodeKind::Compound);
        for &s in &shapes {
            scratch.add(c, s)?;
        }
        let mut bytes = Vec::new();
        super::brep::write_binary(&scratch, c, &mut bytes)?;
        bytes
    };
    let tree = Value::Object(vec![
        ("format".into(), "kentron".into()),
        ("version".into(), (VERSION as usize).into()),
        ("units".into(), "mm".into()),
        ("properties".into(), Value::Object(document.properties.iter().map(|(k, v)| (k.clone(), v.as_str().into())).collect())),
        ("design".into(), document.design.as_ref().map_or(Value::Null, |d| Value::Object(vec![("type".into(), d.kind.as_str().into())]))),
        ("roots".into(), Value::Array(roots)),
    ]);
    let io = |e: std::io::Error| Error::Failed(format!("writing a document: {e}"));
    writeln!(out, "KENTRON {VERSION}").map_err(io)?;
    let mut section = |name: &str, bytes: &[u8]| -> Result<()> {
        if !valid_name(name) {
            return Err(Error::InvalidInput(format!("a document section named {name:?}")));
        }
        writeln!(out, "{name} {}", bytes.len()).map_err(io)?;
        out.write_all(bytes).map_err(io)?;
        writeln!(out).map_err(io)
    };
    section("tree", tree.to_json().as_bytes())?;
    section("shapes", &compound)?;
    if let Some(d) = &document.design {
        section("design", &d.data)?;
    }
    for (name, bytes) in &document.sections {
        if OWN.contains(&name.as_str()) || name == "end" {
            return Err(Error::InvalidInput(format!("a document's own section {name:?} given as another")));
        }
        section(name, bytes)?;
    }
    writeln!(out, "end 0").map_err(io)
}

/// Reads a document, its shapes into `model`.
pub fn read(model: &mut Model, input: &mut dyn Read) -> Result<Document> {
    let mut data = Vec::new();
    input.read_to_end(&mut data).map_err(|e| Error::Failed(format!("reading a document: {e}")))?;
    let bad = |what: &str| Error::InvalidInput(format!("not a kentron document: {what}"));
    let mut at = 0;
    let line = |at: &mut usize| -> Result<String> {
        let end = data[*at..].iter().position(|&b| b == b'\n').ok_or_else(|| bad("a line without its end"))?;
        let text = std::str::from_utf8(&data[*at..*at + end]).map_err(|_| bad("a header not in UTF-8"))?.trim_end_matches('\r').to_string();
        *at += end + 1;
        Ok(text)
    };
    let first = line(&mut at)?;
    let version: u32 = first.strip_prefix("KENTRON ").and_then(|v| v.trim().parse().ok()).ok_or_else(|| bad("no KENTRON line first"))?;
    if version > VERSION {
        return Err(Error::InvalidInput(format!("a kentron document of version {version}, newer than this reader's ({VERSION})")));
    }
    let mut sections: Vec<(String, Vec<u8>)> = Vec::new();
    loop {
        let header = line(&mut at)?;
        let (name, length) = header.split_once(' ').ok_or_else(|| bad("a section header without a length"))?;
        let length: usize = length.parse().map_err(|_| bad("a section's length"))?;
        if name == "end" {
            break;
        }
        if !valid_name(name) {
            return Err(bad("a section's name"));
        }
        let bytes = data.get(at..at + length).ok_or_else(|| bad("a section cut short"))?.to_vec();
        at += length;
        // (Its line end.)
        match data.get(at) {
            Some(b'\n') => at += 1,
            Some(b'\r') if data.get(at + 1) == Some(&b'\n') => at += 2,
            _ => return Err(bad("a section not ended by a line end")),
        }
        sections.push((name.to_string(), bytes));
    }
    let take = |sections: &mut Vec<(String, Vec<u8>)>, name: &str| sections.iter().position(|(n, _)| n == name).map(|i| sections.remove(i).1);
    let tree = take(&mut sections, "tree").ok_or_else(|| bad("no tree"))?;
    let tree = json::parse(std::str::from_utf8(&tree).map_err(|_| bad("a tree not in UTF-8"))?)?;
    if tree.get("format").and_then(Value::as_str) != Some("kentron") {
        return Err(bad("a tree of another format"));
    }
    if let Some(units) = tree.get("units").and_then(Value::as_str) {
        if units != "mm" {
            return Err(Error::InvalidInput(format!("a kentron document in {units} (only mm is read)")));
        }
    }
    let shapes: Vec<Shape> = match take(&mut sections, "shapes") {
        Some(bytes) => {
            let compound = super::brep::read_binary(model, &mut &bytes[..])?;
            model.children(compound).collect()
        }
        None => Vec::new(),
    };
    let design = take(&mut sections, "design").map(|data| Design {
        kind: tree.get("design").and_then(|d| d.get("type")).and_then(Value::as_str).unwrap_or("application/octet-stream").to_string(),
        data,
    });
    let properties = match tree.get("properties") {
        Some(Value::Object(members)) => members.iter().filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string()))).collect(),
        _ => Vec::new(),
    };
    let roots = tree.get("roots").and_then(Value::as_array).unwrap_or(&[]).iter().map(|n| node_from(model, n, &shapes, 0)).collect::<Result<Vec<_>>>()?;
    Ok(Document { roots, properties, design, sections })
}

fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.len() <= 64 && name.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.'))
}

/// How deep a tree may nest (against a stack overflow on hostile input).
const MAX_DEPTH: usize = 256;

/// The distinct sub-shapes of `kind` below `shape`, in the order exploring it finds them
/// (OCCT's `TopExp::MapShapes` order): what a subshape's index counts.
pub fn distinct(model: &Model, shape: Shape, kind: NodeKind) -> Vec<Shape> {
    model.unique_subshapes(shape, kind)
}

/// The same sub-shape, whatever its orientation.
fn same(a: Shape, b: Shape) -> bool {
    a.node == b.node && a.placement == b.placement
}

fn kind_name(kind: NodeKind) -> Option<&'static str> {
    match kind {
        NodeKind::Face => Some("face"),
        NodeKind::Edge => Some("edge"),
        NodeKind::Wire => Some("wire"),
        NodeKind::Vertex => Some("vertex"),
        NodeKind::Shell => Some("shell"),
        NodeKind::Solid => Some("solid"),
        _ => None,
    }
}

fn kind_of(name: &str) -> Option<NodeKind> {
    [NodeKind::Face, NodeKind::Edge, NodeKind::Wire, NodeKind::Vertex, NodeKind::Shell, NodeKind::Solid].into_iter().find(|&k| kind_name(k) == Some(name))
}

fn numbers(values: &[f64]) -> Value {
    Value::Array(values.iter().map(|&x| Value::Number(x)).collect())
}

fn node_json(model: &Model, node: &Node, shapes: &mut Vec<Shape>, depth: usize) -> Result<Value> {
    if depth > MAX_DEPTH {
        return Err(Error::InvalidInput("a document tree nested too deep".into()));
    }
    let shape = match node.shape {
        Some(s) => Some(match shapes.iter().position(|&t| t == s) {
            Some(i) => i,
            None => {
                shapes.push(s);
                shapes.len() - 1
            }
        }),
        None => None,
    };
    let mut subshapes = Vec::new();
    for sub in &node.subshapes {
        let owner = node.shape.ok_or_else(|| Error::InvalidInput(format!("node {:?}: a subshape without a shape", node.name)))?;
        let kind = sub.shape.kind();
        let name = kind_name(kind).ok_or_else(|| Error::InvalidInput(format!("node {:?}: a subshape of kind {kind:?}", node.name)))?;
        let index = distinct(model, owner, kind)
            .iter()
            .position(|&s| same(s, sub.shape))
            .ok_or_else(|| Error::InvalidInput(format!("node {:?}: a {name} not in its shape", node.name)))?;
        subshapes.push(Value::Object(vec![
            ("kind".into(), name.into()),
            ("index".into(), index.into()),
            ("name".into(), sub.name.clone().into()),
            ("color".into(), sub.color.map_or(Value::Null, |c| numbers(&c))),
            ("layer".into(), sub.layer.clone().into()),
        ]));
    }
    let children = node.children.iter().map(|c| node_json(model, c, shapes, depth + 1)).collect::<Result<Vec<_>>>()?;
    let rows = node.placement.rows();
    let placement: Vec<f64> = rows.iter().flatten().copied().collect();
    Ok(Value::Object(vec![
        ("name".into(), node.name.as_str().into()),
        ("shape".into(), shape.into()),
        ("placement".into(), numbers(&placement)),
        ("color".into(), node.color.map_or(Value::Null, |c| numbers(&c))),
        ("alpha".into(), node.alpha.into()),
        ("definition".into(), node.definition.into()),
        ("layer".into(), node.layer.clone().into()),
        (
            "material".into(),
            node.material.as_ref().map_or(Value::Null, |m| {
                Value::Object(vec![
                    ("name".into(), m.name.as_str().into()),
                    ("description".into(), m.description.as_str().into()),
                    ("density".into(), m.density.into()),
                    ("density_unit".into(), m.density_unit.as_str().into()),
                ])
            }),
        ),
        ("external".into(), node.external.clone().into()),
        ("occurrence_color".into(), node.occurrence_color.map_or(Value::Null, |c| numbers(&c))),
        ("occurrence_layer".into(), node.occurrence_layer.clone().into()),
        ("subshapes".into(), Value::Array(subshapes)),
        ("children".into(), Value::Array(children)),
    ]))
}

fn fixed<const N: usize>(v: Option<&Value>) -> Option<[f64; N]> {
    let a = v?.as_array()?;
    if a.len() != N {
        return None;
    }
    let mut out = [0.0; N];
    for (o, x) in out.iter_mut().zip(a) {
        *o = x.as_f64()?;
    }
    Some(out)
}

fn text(v: &Value, key: &str) -> Option<String> {
    v.get(key).and_then(Value::as_str).map(str::to_string)
}

fn node_from(model: &Model, v: &Value, shapes: &[Shape], depth: usize) -> Result<Node> {
    let bad = |what: String| Error::InvalidInput(format!("a kentron document's tree: {what}"));
    if depth > MAX_DEPTH {
        return Err(bad("nested too deep".into()));
    }
    let name = text(v, "name").unwrap_or_default();
    let shape = match v.get("shape") {
        None | Some(Value::Null) => None,
        Some(i) => Some(*i.as_usize().and_then(|i| shapes.get(i)).ok_or_else(|| bad(format!("node {name:?}: no shape {i:?}")))?),
    };
    let placement = match fixed::<12>(v.get("placement")) {
        Some(p) => Transform::from_rows([[p[0], p[1], p[2], p[3]], [p[4], p[5], p[6], p[7]], [p[8], p[9], p[10], p[11]]]).ok_or_else(|| bad(format!("node {name:?}: a placement that is not one")))?,
        None => Transform::IDENTITY,
    };
    let mut subshapes = Vec::new();
    for s in v.get("subshapes").and_then(Value::as_array).unwrap_or(&[]) {
        let owner = shape.ok_or_else(|| bad(format!("node {name:?}: a subshape without a shape")))?;
        let kind = s.get("kind").and_then(Value::as_str).and_then(kind_of).ok_or_else(|| bad(format!("node {name:?}: a subshape's kind")))?;
        let index = s.get("index").and_then(Value::as_usize).ok_or_else(|| bad(format!("node {name:?}: a subshape's index")))?;
        let sub = *distinct(model, owner, kind).get(index).ok_or_else(|| bad(format!("node {name:?}: no subshape {index}")))?;
        subshapes.push(Subshape { shape: sub, name: text(s, "name"), color: fixed::<4>(s.get("color")), layer: text(s, "layer") });
    }
    let material = v.get("material").filter(|m| !m.is_null()).map(|m| Material {
        name: text(m, "name").unwrap_or_default(),
        description: text(m, "description").unwrap_or_default(),
        density: m.get("density").and_then(Value::as_f64).unwrap_or(0.0),
        density_unit: text(m, "density_unit").unwrap_or_default(),
    });
    let children = v.get("children").and_then(Value::as_array).unwrap_or(&[]).iter().map(|c| node_from(model, c, shapes, depth + 1)).collect::<Result<Vec<_>>>()?;
    Ok(Node {
        name,
        shape,
        color: fixed::<3>(v.get("color")),
        alpha: v.get("alpha").and_then(Value::as_f64),
        placement,
        children,
        subshapes,
        material,
        layer: text(v, "layer"),
        external: text(v, "external"),
        occurrence_color: fixed::<4>(v.get("occurrence_color")),
        occurrence_layer: text(v, "occurrence_layer"),
        definition: v.get("definition").and_then(Value::as_usize),
        ..Node::default()
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::{Point, Vector};

    fn boxed(model: &mut Model) -> Shape {
        crate::primitives::Cuboid::from_corners(Point::new(0.0, 0.0, 0.0), Point::new(10.0, 20.0, 30.0)).build(model).unwrap()
    }

    #[test]
    fn round_trips_a_tree_with_names_colours_and_a_design() {
        let mut model = Model::new();
        let part = boxed(&mut model);
        let faces = distinct(&model, part, NodeKind::Face);
        let edges = distinct(&model, part, NodeKind::Edge);
        let leaf = |name: &str, x: f64| Node {
            name: name.into(),
            shape: Some(part),
            color: Some([0.2, 0.4, 0.6]),
            alpha: Some(0.5),
            placement: Transform::translation(Vector::new(x, 0.0, 0.0)),
            definition: Some(7),
            subshapes: vec![
                Subshape { shape: faces[3], name: Some("Extrude 1: end".into()), color: Some([1.0, 0.0, 0.0, 1.0]), layer: None },
                Subshape { shape: edges[5], name: Some("Fillet 2".into()), color: None, layer: Some("edges".into()) },
            ],
            material: Some(Material { name: "Aluminium".into(), description: "6061".into(), density: 2.7, density_unit: "g/cm^3".into() }),
            ..Node::default()
        };
        let root = Node { name: "Assembly \"A\" é".into(), children: vec![leaf("left", 0.0), leaf("right", 50.0)], ..Node::default() };
        let document = Document {
            roots: vec![root],
            properties: vec![("creator".into(), "kentron tests".into())],
            design: Some(Design { kind: "application/vnd.test+json".into(), data: br#"{"features":[{"type":"sketch"}]}"#.to_vec() }),
            sections: vec![("thumbnail.png".into(), vec![0, 1, 2, 255, b'\n'])],
        };
        let mut bytes = Vec::new();
        write(&model, &document, &mut bytes).unwrap();

        let mut other = Model::new();
        let back = read(&mut other, &mut &bytes[..]).unwrap();
        assert_eq!(back.properties, document.properties);
        assert_eq!(back.design, document.design);
        assert_eq!(back.sections, document.sections);
        let root = &back.roots[0];
        assert_eq!(root.name, "Assembly \"A\" é");
        assert_eq!(root.children.len(), 2);
        let (left, right) = (&root.children[0], &root.children[1]);
        // (One product, placed twice: one shape.)
        assert_eq!(left.shape, right.shape);
        assert_eq!(right.placement.translation_part(), Vector::new(50.0, 0.0, 0.0));
        assert_eq!(left.color, Some([0.2, 0.4, 0.6]));
        assert_eq!(left.alpha, Some(0.5));
        assert_eq!(left.definition, Some(7));
        assert_eq!(left.material, document.roots[0].children[0].material);
        let shape = left.shape.unwrap();
        let volume = crate::properties::volume(&other, shape).mass;
        assert!((volume - 6000.0).abs() < 1e-9, "{volume}");
        // The names land on the same faces and edges: the same places.
        let (faces2, edges2) = (distinct(&other, shape, NodeKind::Face), distinct(&other, shape, NodeKind::Edge));
        assert!(same(left.subshapes[0].shape, faces2[3]));
        assert_eq!(left.subshapes[0].name.as_deref(), Some("Extrude 1: end"));
        assert!(same(left.subshapes[1].shape, edges2[5]));
        assert_eq!(left.subshapes[1].layer.as_deref(), Some("edges"));
        let centre = |m: &Model, f: Shape| crate::properties::area(m, f).center_of_mass;
        assert!(centre(&model, faces[3]).distance(centre(&other, faces2[3])) < 1e-12);
        let mid = |m: &Model, e: Shape| crate::properties::length(m, e).center_of_mass;
        assert!(mid(&model, edges[5]).distance(mid(&other, edges2[5])) < 1e-12);
    }

    #[test]
    fn rejects_damaged_files() {
        let mut model = Model::new();
        let part = boxed(&mut model);
        let document = Document { roots: vec![Node { name: "p".into(), shape: Some(part), ..Node::default() }], ..Document::default() };
        let mut bytes = Vec::new();
        write(&model, &document, &mut bytes).unwrap();
        for cut in [5, bytes.len() / 2, bytes.len() - 3] {
            assert!(read(&mut Model::new(), &mut &bytes[..cut]).is_err(), "cut at {cut}");
        }
        assert!(read(&mut Model::new(), &mut &b"KENTRON 99\nend 0\n"[..]).is_err());
        assert!(read(&mut Model::new(), &mut &b"STEP\n"[..]).is_err());
        let bad = Document { sections: vec![("tree".into(), Vec::new())], ..Document::default() };
        assert!(write(&model, &bad, &mut Vec::new()).is_err());
    }
}
