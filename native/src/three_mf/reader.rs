//! Parse OPC relationships and model parts directly from the ZIP entry.
//! Neither a copy of the decompressed XML nor a DOM is kept in the scene.
use super::{
    Archive, Instance, Key, MAX_FACES, MAX_INSTANCES, Object, PRODUCTION, Result, Scene, Transform,
    number,
};
use crate::polygon::MAX_VERTICES;
use quick_xml::{
    XmlVersion,
    events::{BytesStart, Event},
    name::{NamespaceResolver, ResolveResult},
    reader::NsReader,
};
use std::{
    borrow::Cow,
    io::{BufReader, Read, Seek},
};

const XML: &str = "Invalid 3MF XML";

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Part {
    Relationships,
    Root,
    Component,
}

#[derive(Clone, Copy, PartialEq)]
enum Element {
    Document,
    Relationships,
    Model,
    Resources,
    Object(Key),
    Mesh,
    Vertices,
    Triangles,
    Components,
    Build,
    Other,
}

fn attr<'a>(tag: &'a BytesStart<'_>, name: &str) -> Result<Option<Cow<'a, str>>> {
    tag.try_get_attribute(name)
        .map_err(|_| XML)?
        .map(|attr| {
            attr.normalized_value(XmlVersion::Implicit1_0)
                .map_err(|_| XML)
        })
        .transpose()
}

fn id(tag: &BytesStart<'_>, name: &str) -> Result<u32> {
    attr(tag, name)?
        .ok_or("Missing 3MF ID")?
        .trim()
        .parse()
        .map_err(|_| "Invalid 3MF ID")
}

// Common slicer output has exactly three double-quoted attributes in
// order. Accept only this complete grammar here. Attribute reordering,
// entity references, colour properties and alternate quotes go through
// the general XML reader below, including its duplicate checks.
#[inline]
fn ordered<'a>(mut data: &'a [u8], keys: [&[u8]; 3]) -> Option<[&'a str; 3]> {
    let mut values = [""; 3];
    for (name, value) in keys.into_iter().zip(&mut values) {
        data = data
            .strip_prefix(b" ")?
            .strip_prefix(name)?
            .strip_prefix(b"=\"")?;
        let i = data.iter().position(|&b| b == b'"' || b == b'&')?;
        if data[i] != b'"' {
            return None;
        }
        *value = std::str::from_utf8(data[..i].trim_ascii()).ok()?;
        data = &data[i + 1..];
    }
    data.is_empty().then_some(values)
}

// All three coordinates or indices are required. Read each attribute once,
// including out-of-order declarations and optional material properties.
fn triple<T: Copy + Default>(
    tag: &BytesStart<'_>,
    keys: [&[u8]; 3],
    parse: impl Fn(&str) -> Result<T>,
) -> Result<[T; 3]> {
    if let Some([a, b, c]) = ordered(tag.attributes_raw(), keys) {
        return Ok([parse(a)?, parse(b)?, parse(c)?]);
    }
    let mut result = [T::default(); 3];
    let mut mask = 0u8;
    // The mask doubles as the duplicate check for the geometry attributes.
    // Avoid allocating a separate vector of keys per vertex and triangle.
    for (i, attr) in tag.attributes().with_checks(false).enumerate() {
        if i >= 128 {
            return Err("Excessive 3MF attributes");
        }
        let attr = attr.map_err(|_| XML)?;
        if let Some(slot) = keys.iter().position(|&k| k == attr.key.as_ref()) {
            if mask & (1 << slot) != 0 {
                return Err("Duplicate 3MF coordinate or index");
            }
            result[slot] = if attr.value.contains(&b'&') {
                let value = attr
                    .normalized_value(XmlVersion::Implicit1_0)
                    .map_err(|_| XML)?;
                parse(value.trim())?
            } else {
                parse(std::str::from_utf8(attr.value.trim_ascii()).map_err(|_| XML)?)?
            };
            mask |= 1 << slot;
        }
    }
    if mask != 7 {
        return Err("Incomplete 3MF vertex or triangle");
    }
    Ok(result)
}

struct Document<'a> {
    scene: &'a mut Scene,
    part: usize,
    kind: Part,
    target: Option<String>,
    resources: bool,
    object: Option<Object>,
    local: Vec<Key>,
}

impl Document<'_> {
    fn instance(&mut self, tag: &BytesStart<'_>, resolver: &NamespaceResolver) -> Result<Instance> {
        let mut part = self.part;
        for attribute in tag.attributes() {
            let attribute = attribute.map_err(|_| XML)?;
            let (namespace, local) = resolver.resolve_attribute(attribute.key);
            if local.as_ref() != b"path" {
                continue;
            }
            if matches!(namespace, ResolveResult::Unknown(_)) {
                return Err(XML);
            }
            if matches!(namespace, ResolveResult::Bound(n) if n.as_ref() == PRODUCTION.as_bytes()) {
                let path = attribute
                    .normalized_value(XmlVersion::Implicit1_0)
                    .map_err(|_| XML)?;
                part = self.scene.resolve(&path)?;
                if part != self.part {
                    self.scene.referenced.insert(part);
                }
            }
        }
        Ok(Instance {
            key: (part, id(tag, "objectid")?),
            transform: Transform::parse(attr(tag, "transform")?.as_deref())?,
        })
    }

    fn open(
        &mut self,
        parent: Element,
        tag: &BytesStart<'_>,
        resolver: &NamespaceResolver,
    ) -> Result<Element> {
        use Element::*;
        let name = tag.local_name();
        Ok(match (parent, name.as_ref()) {
            (Document, b"Relationships") if self.kind == Part::Relationships => Relationships,
            (Document, b"model") if self.kind != Part::Relationships => {
                let unit = match attr(tag, "unit")?.as_deref().map(str::trim) {
                    None | Some("millimeter") => 1.,
                    Some("micron") => 0.001,
                    Some("centimeter") => 10.,
                    Some("meter") => 1000.,
                    Some("inch") => 25.4,
                    Some("foot") => 304.8,
                    _ => return Err("Invalid 3MF units"),
                };
                self.scene.units.insert(self.part, unit);
                Model
            }
            (Document, _) => return Err("Unexpected 3MF document root"),
            (Relationships, b"Relationship") => {
                let kind = attr(tag, "Type")?.unwrap_or_default();
                if kind.ends_with("/3dmodel") {
                    if self.target.is_some()
                        || attr(tag, "TargetMode")?
                            .is_some_and(|s| !s.eq_ignore_ascii_case("Internal"))
                    {
                        return Err("External or ambiguous 3MF model");
                    }
                    self.target = Some(
                        attr(tag, "Target")?
                            .ok_or("Missing 3MF target")?
                            .into_owned(),
                    );
                } else if kind.to_ascii_lowercase().ends_with("/metadata/thumbnail")
                    && self.scene.thumbnails.len() < crate::picture::MAX_PICTURES
                    && attr(tag, "TargetMode")?.is_none_or(|v| v.eq_ignore_ascii_case("Internal"))
                    && let Some(target) = attr(tag, "Target")?
                    && let Ok(path) = super::part_name(&target)
                {
                    self.scene.thumbnails.push(path);
                }
                Other
            }
            (Model, b"resources") => {
                if self.resources {
                    return Err("Repeated 3MF resources");
                }
                self.resources = true;
                Resources
            }
            (Resources, b"object") => Object((self.part, id(tag, "id")?)),
            (Object(_), b"mesh") => {
                if self.object.is_some() {
                    return Err("Ambiguous 3MF object");
                }
                self.object = Some(super::Object::Mesh(Vec::new(), Vec::new()));
                Mesh
            }
            (Mesh, b"vertices") => Vertices,
            (Mesh, b"triangles") => Triangles,
            (Vertices, b"vertex") => {
                let Some(super::Object::Mesh(vertices, _)) = &mut self.object else {
                    return Err(XML);
                };
                if vertices.len() >= MAX_VERTICES {
                    return Err("Too many 3MF vertices");
                }
                vertices.push(triple(tag, [b"x", b"y", b"z"], number)?);
                Other
            }
            (Triangles, b"triangle") => {
                let Some(super::Object::Mesh(vertices, faces)) = &mut self.object else {
                    return Err(XML);
                };
                if faces.len() >= MAX_FACES {
                    return Err("Too many 3MF triangles");
                }
                let face = triple(tag, [b"v1", b"v2", b"v3"], |s| {
                    s.parse::<u32>().map_err(|_| "Invalid 3MF index")
                })?;
                if face.iter().any(|&i| i as usize >= vertices.len()) {
                    return Err("Missing 3MF vertex");
                }
                faces.push(face);
                Other
            }
            (Object(_), b"components") => {
                if self.object.is_some() {
                    return Err("Ambiguous 3MF object");
                }
                self.object = Some(super::Object::Components(Vec::new()));
                Components
            }
            (Components, b"component") => {
                let item = self.instance(tag, resolver)?;
                let Some(super::Object::Components(items)) = &mut self.object else {
                    return Err(XML);
                };
                if items.len() >= MAX_INSTANCES {
                    return Err("Excessive 3MF components");
                }
                items.push(item);
                Other
            }
            (Model, b"build") if self.kind == Part::Root => Build,
            (Build, b"item") => {
                if self.scene.build.len() >= MAX_INSTANCES {
                    return Err("Excessive 3MF items");
                }
                let item = self.instance(tag, resolver)?;
                self.scene.build.push(item);
                Other
            }
            _ => Other,
        })
    }

    fn close(&mut self, element: Element) -> Result<()> {
        if let Element::Object(key) = element
            && let Some(object) = self.object.take()
        {
            if let Object::Mesh(vertices, faces) = &object
                && (vertices.is_empty() || faces.is_empty())
            {
                return Err("Empty 3MF mesh");
            }
            if self.scene.objects.len() >= MAX_INSTANCES
                || self.scene.objects.insert(key, object).is_some()
            {
                return Err("Duplicate or excessive 3MF object IDs");
            }
            self.local.push(key);
        }
        Ok(())
    }
}

pub(super) fn read(
    scene: &mut Scene,
    archive: &mut Archive<impl Read + Seek>,
    part: usize,
    kind: Part,
    remaining: &mut usize,
) -> Result<Option<usize>> {
    let file = archive.by_index(part).map_err(|_| "Cannot open 3MF part")?;
    let size = usize::try_from(file.size()).map_err(|_| "Invalid 3MF part size")?;
    *remaining = remaining
        .checked_sub(size)
        .ok_or("3MF XML size limit exceeded")?;
    // Even a misleading central directory cannot inflate past this bound.
    let mut reader = NsReader::from_reader(BufReader::with_capacity(
        64 * 1024,
        file.take(size as u64 + 1),
    ));
    reader.config_mut().check_comments = true;
    let mut doc = Document {
        scene,
        part,
        kind,
        target: None,
        resources: false,
        object: None,
        local: Vec::new(),
    };
    let mut buffer = Vec::new();
    let mut stack = vec![Element::Document];
    let mut root_ns = None;
    loop {
        buffer.clear();
        let event = reader.read_event_into(&mut buffer).map_err(|_| XML)?;
        let empty = matches!(event, Event::Empty(_));
        match event {
            Event::Start(tag) | Event::Empty(tag) => {
                if stack.len() > 64 || tag.len() > 1024 * 1024 {
                    return Err("3MF element too large or deeply nested");
                }
                let resolver = reader.resolver();
                let namespace = match resolver.resolve_element(tag.name()).0 {
                    ResolveResult::Unbound => &[][..],
                    ResolveResult::Bound(ns) => ns.into_inner(),
                    ResolveResult::Unknown(_) => return Err(XML),
                };
                if stack.len() == 1 && root_ns.replace(namespace.to_vec()).is_some() {
                    return Err("Multiple 3MF roots");
                }
                let element = if root_ns.as_deref() == Some(namespace) {
                    doc.open(*stack.last().ok_or(XML)?, &tag, resolver)?
                } else {
                    Element::Other
                };
                if empty {
                    doc.close(element)?;
                } else {
                    stack.push(element);
                }
            }
            Event::End(_) => doc.close(stack.pop().ok_or(XML)?)?,
            Event::DocType(_) => return Err("3MF DTD is not supported"),
            Event::Eof => break,
            Event::Text(text) if stack.len() == 1 && !text.trim_ascii().is_empty() => {
                return Err(XML);
            }
            _ => (),
        }
    }
    if stack.len() != 1 || root_ns.is_none() || reader.get_ref().get_ref().limit() != 1 {
        return Err(XML);
    }
    if kind != Part::Relationships && !doc.resources {
        return Err("Missing 3MF resources");
    }
    if kind == Part::Root && doc.scene.build.is_empty() {
        doc.scene.build_unreferenced(doc.local);
    }
    doc.target.map(|path| doc.scene.resolve(&path)).transpose()
}
