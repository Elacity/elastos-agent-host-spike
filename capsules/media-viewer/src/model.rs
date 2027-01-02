//! A model in three dimensions as its triangles: STL, OBJ and packed glTF. A
//! file that names another file is refused; this app has the one it was given.

use serde::Deserialize;
use std::collections::HashMap;

const NOT_A_MODEL: &str = "This file is not a model this viewer can read.";
const EMPTY: &str = "This model has nothing to show.";
const REACHES_OUT: &str = "This model needs other files, which are not in it.";
const PACKED: &str = "This model is packed in a way this viewer cannot read.";
const TOO_LARGE: &str = "This model has more parts than this viewer can show.";

/// Each has 40 bytes, and an app has 128 MiB for everything.
pub const MOST_TRIANGLES: usize = 1_000_000;
const MOST_DEPTH: usize = 64;
const MOST_NODES: usize = 100_000;
/// Of a part that says no colour, or whose file has none.
const PLAIN: [u8; 3] = [0xc8, 0xcc, 0xd6];

pub type Point = [f32; 3];

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Triangle {
    pub at: [Point; 3],
    pub colour: [u8; 3],
}

#[derive(Debug)]
pub struct Model {
    /// Around the middle of the model, no point farther from it than 1.
    pub triangles: Vec<Triangle>,
}

type Answer<T> = Result<T, &'static str>;

pub fn is_model(name: &str) -> bool {
    let ending = name
        .rsplit_once('.')
        .map(|(_, ending)| ending.to_ascii_lowercase());
    matches!(ending.as_deref(), Some("stl" | "obj" | "glb"))
}

impl Model {
    pub fn read(name: &str, bytes: &[u8]) -> Answer<Self> {
        let ending = name
            .rsplit_once('.')
            .map(|(_, ending)| ending.to_ascii_lowercase());
        let triangles = match ending.as_deref() {
            Some("stl") => stl(bytes)?,
            Some("obj") => obj(bytes)?,
            _ => glb(bytes)?,
        };
        Self::of(triangles)
    }

    fn of(mut triangles: Vec<Triangle>) -> Answer<Self> {
        let whole = |it: &Triangle| it.at.iter().flatten().all(|side| side.is_finite());
        triangles.retain(whole);
        let (mut least, mut most) = ([f32::MAX; 3], [f32::MIN; 3]);
        for point in triangles.iter().flat_map(|it| &it.at) {
            for side in 0..3 {
                least[side] = least[side].min(point[side]);
                most[side] = most[side].max(point[side]);
            }
        }
        // Halves first: the sum of two very large numbers is none.
        let middle = [0, 1, 2].map(|side| least[side] / 2.0 + most[side] / 2.0);
        let from_middle = |point: &Point| [0, 1, 2].map(|side| point[side] - middle[side]);
        let far = triangles.iter().flat_map(|it| &it.at).map(|point| {
            let point = from_middle(point).map(f64::from);
            point.iter().map(|side| side * side).sum::<f64>().sqrt()
        });
        let far = far.fold(0.0, f64::max);
        if triangles.is_empty() || far <= 0.0 || !far.is_finite() {
            return Err(EMPTY);
        }
        for point in triangles.iter_mut().flat_map(|it| &mut it.at) {
            *point = from_middle(point).map(|side| (f64::from(side) / far) as f32);
        }
        Ok(Self { triangles })
    }
}

fn room(count: usize) -> Answer<Vec<Triangle>> {
    if count > MOST_TRIANGLES {
        return Err(TOO_LARGE);
    }
    let mut triangles = Vec::new();
    triangles.try_reserve_exact(count).map_err(|_| TOO_LARGE)?;
    Ok(triangles)
}

fn f32_at(bytes: &[u8], at: usize) -> Option<f32> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(f32::from_le_bytes([four[0], four[1], four[2], four[3]]))
}

fn point_at(bytes: &[u8], at: usize) -> Option<Point> {
    Some([
        f32_at(bytes, at)?,
        f32_at(bytes, at + 4)?,
        f32_at(bytes, at + 8)?,
    ])
}

fn u32_at(bytes: &[u8], at: usize) -> Option<usize> {
    let four = bytes.get(at..at.checked_add(4)?)?;
    Some(u32::from_le_bytes([four[0], four[1], four[2], four[3]]) as usize)
}

// -- STL -----------------------------------------------------------------------

/// Some programs begin the form with numbers with the word of the other one, so
/// the length decides.
fn stl(bytes: &[u8]) -> Answer<Vec<Triangle>> {
    const HEAD: usize = 84;
    const EACH: usize = 50;
    let count = u32_at(bytes, 80);
    let fits = |count: &usize| {
        count
            .checked_mul(EACH)
            .is_some_and(|size| size == bytes.len() - HEAD)
    };
    let Some(count) = count.filter(fits) else {
        return written_stl(bytes);
    };
    let mut triangles = room(count)?;
    for each in bytes[HEAD..].chunks_exact(EACH) {
        let at = [12, 24, 36].map(|at| point_at(each, at).unwrap_or_default());
        triangles.push(Triangle { at, colour: PLAIN });
    }
    Ok(triangles)
}

fn written_stl(bytes: &[u8]) -> Answer<Vec<Triangle>> {
    let text = std::str::from_utf8(bytes).map_err(|_| NOT_A_MODEL)?;
    if !text.trim_start().starts_with("solid") {
        return Err(NOT_A_MODEL);
    }
    let mut triangles = room(text.matches("endloop").count())?;
    let mut points = Vec::new();
    let mut words = text.split_ascii_whitespace();
    while let Some(word) = words.next() {
        match word {
            "vertex" => points.push(point(&mut words).ok_or(NOT_A_MODEL)?),
            "endloop" => {
                let [a, b, c] = points[..] else {
                    return Err(NOT_A_MODEL);
                };
                points.clear();
                let at = [a, b, c];
                triangles.push(Triangle { at, colour: PLAIN });
            }
            _ => {}
        }
    }
    Ok(triangles)
}

fn point<'a>(words: &mut impl Iterator<Item = &'a str>) -> Option<Point> {
    let mut next = || words.next()?.parse().ok();
    Some([next()?, next()?, next()?])
}

// -- OBJ -----------------------------------------------------------------------

fn obj(bytes: &[u8]) -> Answer<Vec<Triangle>> {
    // Names in it may be in any script; the numbers are plain.
    let text = String::from_utf8_lossy(bytes);
    let faces = || {
        text.lines()
            .filter_map(|line| line.trim_start().strip_prefix("f "))
    };
    let corners = |face: &str| face.split_ascii_whitespace().count().saturating_sub(2);
    let mut triangles = room(faces().map(corners).sum())?;
    let mut points: Vec<Point> = Vec::new();
    for line in text.lines() {
        let line = line.trim_start();
        if let Some(rest) = line.strip_prefix("v ") {
            points.push(point(&mut rest.split_ascii_whitespace()).ok_or(NOT_A_MODEL)?);
        } else if let Some(face) = line.strip_prefix("f ") {
            let corner = |word: &str| -> Option<Point> {
                let number: i64 = word.split('/').next()?.parse().ok()?;
                // Below zero it counts back from the newest point.
                let at = match number {
                    0 => return None,
                    1.. => number - 1,
                    _ => points.len() as i64 + number,
                };
                points.get(usize::try_from(at).ok()?).copied()
            };
            let mut corners = face.split_ascii_whitespace().map(corner);
            let mut next = || corners.next().map(|it| it.ok_or(NOT_A_MODEL));
            let (Some(first), Some(second)) = (next(), next()) else {
                continue;
            };
            let (first, mut before) = (first?, second?);
            // A face with more corners is a fan of triangles.
            while let Some(corner) = next() {
                let corner = corner?;
                let at = [first, before, corner];
                triangles.push(Triangle { at, colour: PLAIN });
                before = corner;
            }
        }
    }
    Ok(triangles)
}

// -- packed glTF -----------------------------------------------------------------

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Gltf {
    scene: usize,
    scenes: Vec<Scene>,
    nodes: Vec<Node>,
    meshes: Vec<Mesh>,
    accessors: Vec<Accessor>,
    buffer_views: Vec<View>,
    buffers: Vec<Buffer>,
    materials: Vec<Material>,
    extensions_required: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Scene {
    nodes: Vec<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Node {
    children: Vec<usize>,
    mesh: Option<usize>,
    matrix: Option<[f32; 16]>,
    translation: Option<[f32; 3]>,
    rotation: Option<[f32; 4]>,
    scale: Option<[f32; 3]>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Mesh {
    primitives: Vec<Primitive>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Primitive {
    attributes: HashMap<String, usize>,
    indices: Option<usize>,
    material: Option<usize>,
    mode: Option<u32>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Accessor {
    buffer_view: Option<usize>,
    byte_offset: usize,
    component_type: u32,
    count: usize,
    #[serde(rename = "type")]
    shape: String,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct View {
    buffer: usize,
    byte_offset: usize,
    byte_length: usize,
    byte_stride: Option<usize>,
}

#[derive(Default, Deserialize)]
#[serde(default)]
struct Buffer {
    uri: Option<String>,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Material {
    pbr_metallic_roughness: Surface,
}

#[derive(Default, Deserialize)]
#[serde(default, rename_all = "camelCase")]
struct Surface {
    base_color_factor: Option<[f32; 4]>,
}

const U8: u32 = 5121;
const U16: u32 = 5123;
const U32: u32 = 5125;
const F32: u32 = 5126;

/// Lines of a 3 by 4 matrix: how a point of a part moves into the whole.
type Way = [[f32; 4]; 3];
const STILL: Way = [
    [1.0, 0.0, 0.0, 0.0],
    [0.0, 1.0, 0.0, 0.0],
    [0.0, 0.0, 1.0, 0.0],
];

fn moved(way: &Way, point: Point) -> Point {
    way.map(|line| line[0] * point[0] + line[1] * point[1] + line[2] * point[2] + line[3])
}

/// `inner` first, then `outer`.
fn after(outer: &Way, inner: &Way) -> Way {
    let mut way = STILL;
    for (line, out) in outer.iter().zip(&mut way) {
        for (at, side) in out.iter_mut().enumerate() {
            let sum: f32 = (0..3).map(|k| line[k] * inner[k][at]).sum();
            *side = sum + if at == 3 { line[3] } else { 0.0 };
        }
    }
    way
}

impl Node {
    fn way(&self) -> Way {
        if let Some(m) = self.matrix {
            // The file has it column by column.
            return [0, 1, 2].map(|line| [m[line], m[line + 4], m[line + 8], m[line + 12]]);
        }
        let [x, y, z, w] = self.rotation.unwrap_or([0.0, 0.0, 0.0, 1.0]);
        let s = self.scale.unwrap_or([1.0; 3]);
        let t = self.translation.unwrap_or_default();
        let turn = [
            [
                1.0 - 2.0 * (y * y + z * z),
                2.0 * (x * y - z * w),
                2.0 * (x * z + y * w),
            ],
            [
                2.0 * (x * y + z * w),
                1.0 - 2.0 * (x * x + z * z),
                2.0 * (y * z - x * w),
            ],
            [
                2.0 * (x * z - y * w),
                2.0 * (y * z + x * w),
                1.0 - 2.0 * (x * x + y * y),
            ],
        ];
        [0, 1, 2].map(|line: usize| {
            let turn = turn[line];
            [turn[0] * s[0], turn[1] * s[1], turn[2] * s[2], t[line]]
        })
    }
}

struct Packed<'a> {
    told: Gltf,
    data: &'a [u8],
}

impl Packed<'_> {
    /// Where the things of an accessor are, and how far from one to the next.
    fn place(&self, accessor: &Accessor, each: usize) -> Option<(&[u8], usize)> {
        let view = self.told.buffer_views.get(accessor.buffer_view?)?;
        if view.buffer != 0 {
            return None;
        }
        let end = view.byte_offset.checked_add(view.byte_length)?;
        let bytes = self
            .data
            .get(view.byte_offset..end)?
            .get(accessor.byte_offset..)?;
        let step = view.byte_stride.unwrap_or(each).max(each);
        let last = accessor
            .count
            .checked_sub(1)?
            .checked_mul(step)?
            .checked_add(each)?;
        (last <= bytes.len()).then_some((bytes, step))
    }

    fn colour(&self, primitive: &Primitive) -> [u8; 3] {
        let material = primitive
            .material
            .and_then(|at| self.told.materials.get(at));
        let factor = material.and_then(|it| it.pbr_metallic_roughness.base_color_factor);
        let Some([red, green, blue, _]) = factor else {
            return PLAIN;
        };
        // The file has light, a screen has what an eye sees of it.
        [red, green, blue].map(|light| (light.clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0) as u8)
    }

    fn part(&self, primitive: &Primitive, way: &Way, out: &mut Vec<Triangle>) -> Answer<()> {
        if primitive.mode.unwrap_or(4) != 4 {
            // Points and lines have no surface to show.
            return Ok(());
        }
        let find = |at: usize| self.told.accessors.get(at).ok_or(NOT_A_MODEL);
        let Some(points) = primitive.attributes.get("POSITION") else {
            return Ok(());
        };
        let points = find(*points)?;
        if points.shape != "VEC3" || points.component_type != F32 {
            return Err(PACKED);
        }
        if points.count == 0 {
            return Ok(());
        }
        let (bytes, step) = self.place(points, 12).ok_or(NOT_A_MODEL)?;
        let point = |at: usize| {
            let point = (at < points.count).then(|| point_at(bytes, at * step));
            point
                .flatten()
                .map(|point| moved(way, point))
                .ok_or(NOT_A_MODEL)
        };
        let colour = self.colour(primitive);
        let indices = primitive.indices.map(find).transpose()?;
        let count = indices.map_or(points.count, |it| it.count);
        if out.len() + count / 3 > MOST_TRIANGLES {
            return Err(TOO_LARGE);
        }
        out.try_reserve_exact(count / 3).map_err(|_| TOO_LARGE)?;
        let numbers = match indices {
            Some(it) if it.count > 0 => {
                let width = match it.component_type {
                    U8 => 1,
                    U16 => 2,
                    U32 => 4,
                    _ => return Err(NOT_A_MODEL),
                };
                let (bytes, step) = self.place(it, width).ok_or(NOT_A_MODEL)?;
                Some((bytes, step, width))
            }
            _ => None,
        };
        let number = |at: usize| match numbers {
            None => at,
            Some((bytes, step, width)) => {
                let digits = bytes[at * step..][..width].iter().rev();
                digits.fold(0, |all, byte| all << 8 | usize::from(*byte))
            }
        };
        for first in (0..count - count % 3).step_by(3) {
            let at = [
                point(number(first))?,
                point(number(first + 1))?,
                point(number(first + 2))?,
            ];
            out.push(Triangle { at, colour });
        }
        Ok(())
    }
}

fn glb(bytes: &[u8]) -> Answer<Vec<Triangle>> {
    const JSON: usize = 0x4e4f_534a;
    const BIN: usize = 0x004e_4942;
    let whole = u32_at(bytes, 8)
        .filter(|_| bytes.starts_with(b"glTF"))
        .ok_or(NOT_A_MODEL)?;
    let bytes = bytes.get(..whole).ok_or(NOT_A_MODEL)?;
    let (mut told, mut data) = (None, &[][..]);
    let mut at = 12;
    while let (Some(long), Some(kind)) = (u32_at(bytes, at), u32_at(bytes, at + 4)) {
        let end = (at + 8).checked_add(long).ok_or(NOT_A_MODEL)?;
        let chunk = bytes.get(at + 8..end).ok_or(NOT_A_MODEL)?;
        match kind {
            JSON if told.is_none() => {
                told = Some(serde_json::from_slice::<Gltf>(chunk).map_err(|_| NOT_A_MODEL)?);
            }
            BIN if data.is_empty() => data = chunk,
            _ => {}
        }
        at = end.next_multiple_of(4);
    }
    let told = told.ok_or(NOT_A_MODEL)?;
    if told.buffers.iter().any(|buffer| buffer.uri.is_some()) {
        return Err(REACHES_OUT);
    }
    // One that only changes how a surface looks is no reason to refuse.
    if told
        .extensions_required
        .iter()
        .any(|name| !name.starts_with("KHR_materials"))
    {
        return Err(PACKED);
    }
    let packed = Packed { told, data };
    let mut triangles = Vec::new();
    let scene = packed
        .told
        .scenes
        .get(packed.told.scene)
        .ok_or(NOT_A_MODEL)?;
    let mut open: Vec<_> = scene.nodes.iter().map(|node| (*node, STILL, 0)).collect();
    // A node that holds itself would never end.
    let mut left = MOST_NODES;
    while let Some((node, way, depth)) = open.pop() {
        let node = packed.told.nodes.get(node).ok_or(NOT_A_MODEL)?;
        left = left.checked_sub(1 + node.children.len()).ok_or(TOO_LARGE)?;
        if depth > MOST_DEPTH {
            return Err(NOT_A_MODEL);
        }
        let way = after(&way, &node.way());
        if let Some(mesh) = node.mesh {
            let mesh = packed.told.meshes.get(mesh).ok_or(NOT_A_MODEL)?;
            for primitive in &mesh.primitives {
                packed.part(primitive, &way, &mut triangles)?;
            }
        }
        open.extend(node.children.iter().map(|child| (*child, way, depth + 1)));
    }
    Ok(triangles)
}

#[cfg(test)]
pub mod fixture {
    use super::Point;

    /// The corners of a box, two triangles for each side.
    pub fn cube(side: f32) -> Vec<[Point; 3]> {
        let mut triangles = Vec::new();
        for axis in 0..3 {
            for far in [0.0, side] {
                let corner = |u: f32, v: f32| {
                    let mut point = [far; 3];
                    point[(axis + 1) % 3] = u * side;
                    point[(axis + 2) % 3] = v * side;
                    point
                };
                let [a, b, c, d] = [
                    corner(0.0, 0.0),
                    corner(1.0, 0.0),
                    corner(1.0, 1.0),
                    corner(0.0, 1.0),
                ];
                triangles.extend([[a, b, c], [a, c, d]]);
            }
        }
        triangles
    }

    pub fn stl(triangles: &[[Point; 3]]) -> Vec<u8> {
        let mut all = b"solid said by a program that writes numbers".to_vec();
        all.resize(80, 0);
        all.extend((triangles.len() as u32).to_le_bytes());
        for triangle in triangles {
            all.extend([0; 12]);
            all.extend(
                triangle
                    .iter()
                    .flatten()
                    .flat_map(|side| side.to_le_bytes()),
            );
            all.extend([0; 2]);
        }
        all
    }

    pub fn glb(told: &serde_json::Value, data: &[u8]) -> Vec<u8> {
        let mut told = told.to_string().into_bytes();
        told.resize(told.len().next_multiple_of(4), b' ');
        let mut data = data.to_vec();
        data.resize(data.len().next_multiple_of(4), 0);
        let mut all = b"glTF\x02\0\0\0\0\0\0\0".to_vec();
        for (kind, chunk) in [(b"JSON", &told), (b"BIN\0", &data)] {
            all.extend((chunk.len() as u32).to_le_bytes());
            all.extend(kind);
            all.extend(chunk);
        }
        let size = (all.len() as u32).to_le_bytes();
        all[8..12].copy_from_slice(&size);
        all
    }
}

#[cfg(test)]
mod tests {
    use super::fixture::{cube, glb, stl};
    use super::*;
    use serde_json::json;

    fn corners(model: &Model) -> Vec<Point> {
        let mut found: Vec<Point> = Vec::new();
        for point in model.triangles.iter().flat_map(|it| it.at) {
            let known = |own: &Point| own.iter().zip(point).all(|(a, b)| (a - b).abs() < 1e-3);
            if !found.iter().any(known) {
                found.push(point);
            }
        }
        found.sort_by(|a, b| a.partial_cmp(b).unwrap());
        found
    }

    /// The eight corners of a cube around the middle, one from it.
    fn is_the_cube(model: &Model, what: &str) {
        assert_eq!(model.triangles.len(), 12, "{what}");
        let found = corners(model);
        assert_eq!(found.len(), 8, "{what}");
        let side = 1.0 / 3f32.sqrt();
        for point in found {
            assert!(
                point.iter().all(|it| (it.abs() - side).abs() < 1e-3),
                "{what}: {point:?}"
            );
        }
    }

    #[test]
    fn every_kind_of_file_is_the_same_cube() {
        let cube = cube(20.0);
        is_the_cube(
            &Model::read("a.STL", &stl(&cube)).unwrap(),
            "stl in numbers",
        );

        let mut written = "solid box\n".to_string();
        for [a, b, c] in &cube {
            written += "facet normal 0 0 0\nouter loop\n";
            for [x, y, z] in [a, b, c] {
                written += &format!("vertex {x} {y:e} {z}\n");
            }
            written += "endloop\nendfacet\n";
        }
        is_the_cube(
            &Model::read("a.stl", written.as_bytes()).unwrap(),
            "stl in words",
        );

        // Six faces with four corners, counted from the front and from the back.
        let obj =
            "# a box\nmtllib gone.mtl\nv 0 0 0\nv 1 0 0\nv 1 1 0\nv 0 1 0\nv 0 0 1\nv 1 0 1\n\
            v 1 1 1\nv 0 1 1\nvn 0 0 1\nvt 0 0\nusemtl x\nf 1/1/1 2/1/1 3/1/1 4/1/1\nf 5 6 7 8\n\
            f 1//1 2//1 6//1 5//1\nf -6 -5 -1 -2\nf 2 3 7 6\nf 1 4 8 5\nf 1 2\n";
        is_the_cube(&Model::read("a.obj", obj.as_bytes()).unwrap(), "obj");

        let points: Vec<u8> = (0..8)
            .flat_map(|at| [at & 1, at >> 1 & 1, at >> 2 & 1])
            .flat_map(|side| (side as f32).to_le_bytes())
            .collect();
        let faces: [u8; 36] = [
            0, 1, 3, 0, 3, 2, 4, 5, 7, 4, 7, 6, 0, 1, 5, 0, 5, 4, 2, 3, 7, 2, 7, 6, 0, 2, 6, 0, 6,
            4, 1, 3, 7, 1, 7, 5,
        ];
        let numbers = faces.iter().flat_map(|it| u16::from(*it).to_le_bytes());
        let data: Vec<u8> = points.iter().copied().chain(numbers).collect();
        let told = json!({
            "scene": 0, "scenes": [{ "nodes": [0] }],
            "nodes": [{ "children": [1], "translation": [5, 6, 7], "rotation": [0.0, 0.70710677, 0.0, 0.70710677] },
                { "mesh": 0, "scale": [3, 3, 3] }],
            "meshes": [{ "primitives": [{ "attributes": { "POSITION": 0 }, "indices": 1, "material": 0 },
                { "attributes": { "POSITION": 0 }, "mode": 1 }] }],
            "materials": [{ "pbrMetallicRoughness": { "baseColorFactor": [1.0, 0.0, 0.0, 1.0] } }],
            "accessors": [{ "bufferView": 0, "componentType": 5126, "count": 8, "type": "VEC3" },
                { "bufferView": 1, "componentType": 5123, "count": 36, "type": "SCALAR" }],
            "bufferViews": [{ "buffer": 0, "byteLength": 96 }, { "buffer": 0, "byteOffset": 96, "byteLength": 72 }],
            "buffers": [{ "byteLength": 168 }],
        });
        let model = Model::read("a.glb", &glb(&told, &data)).unwrap();
        is_the_cube(&model, "glb");
        assert_eq!(model.triangles[0].colour, [255, 0, 0]);

        for (change, expected) in [
            (json!({ "buffers": [{ "uri": "more.bin" }] }), REACHES_OUT),
            (
                json!({ "extensionsRequired": ["KHR_draco_mesh_compression"] }),
                PACKED,
            ),
            (json!({ "nodes": [{ "children": [0] }] }), NOT_A_MODEL),
            (
                json!({ "nodes": [{ "children": vec![0; 60_000] }] }),
                TOO_LARGE,
            ),
            (json!({ "scene": 4 }), NOT_A_MODEL),
            (json!({ "meshes": [] }), NOT_A_MODEL),
            (
                json!({ "bufferViews": [{ "byteLength": 95 }, { "byteOffset": 96, "byteLength": 72 }] }),
                NOT_A_MODEL,
            ),
            (
                json!({ "bufferViews": [{ "byteOffset": u32::MAX, "byteLength": 96 }] }),
                NOT_A_MODEL,
            ),
            (json!({ "scenes": [{}] }), EMPTY),
            (json!({ "scenes": 7 }), NOT_A_MODEL),
        ] {
            let mut other = told.clone();
            other
                .as_object_mut()
                .unwrap()
                .extend(change.as_object().unwrap().clone());
            assert_eq!(
                Model::read("a.glb", &glb(&other, &data)).err(),
                Some(expected),
                "{change:.60}"
            );
        }
    }

    #[test]
    fn what_is_no_model_is_said_so() {
        let good = stl(&cube(1.0));
        for end in 0..good.len() {
            assert!(Model::read("a.stl", &good[..end]).is_err(), "cut at {end}");
        }
        for (name, bytes, expected) in [
            ("a.stl", &b"solid x\nendsolid"[..], EMPTY),
            ("a.stl", b"solid x\nvertex 1 2 3\nendloop", NOT_A_MODEL),
            ("a.stl", b"solid x\nvertex 1 2", NOT_A_MODEL),
            ("a.stl", b"", NOT_A_MODEL),
            ("a.obj", b"", EMPTY),
            ("a.obj", b"v 1 2 3\nf 1 1 1", EMPTY),
            ("a.obj", b"v 1 2 3\nf 1 2 3", NOT_A_MODEL),
            ("a.obj", b"v 1 2 3\nf 0 0 0", NOT_A_MODEL),
            ("a.obj", b"v 1 2 x", NOT_A_MODEL),
            ("a.obj", b"v 1 nan 3\nv 0 0 0\nv 1 1 1\nf 1 2 3", EMPTY),
            ("a.glb", b"glTF", NOT_A_MODEL),
            ("a.glb", b"glTF\x02\0\0\0\xff\0\0\0", NOT_A_MODEL),
        ] {
            assert_eq!(
                Model::read(name, bytes).err(),
                Some(expected),
                "{name} {bytes:?}"
            );
        }
        let many = format!(
            "v 0 0 0\nv 1 0 0\nv 0 1 0\n{}",
            "f 1 2 3\n".repeat(MOST_TRIANGLES + 1)
        );
        assert_eq!(Model::read("a.obj", many.as_bytes()).err(), Some(TOO_LARGE));
    }

    #[test]
    fn a_model_of_any_size_comes_into_the_same_room() {
        for side in [1e-30f32, 1e-3, 1.0, 1e6, 1e30] {
            let model = Model::read("a.stl", &stl(&cube(side))).unwrap();
            let far = model
                .triangles
                .iter()
                .flat_map(|it| it.at)
                .map(|point| point.iter().map(|it| it * it).sum::<f32>().sqrt());
            let far = far.fold(0.0, f32::max);
            assert!((far - 1.0).abs() < 1e-3, "{side}: {far}");
        }
    }
}
