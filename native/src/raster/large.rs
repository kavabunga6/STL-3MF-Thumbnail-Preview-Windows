//! Two sequential passes give exact coverage without retaining a multi-million
//! triangle mesh. The first finds the projected bounds. The second keeps only
//! the depth buffer and colours, computing normals lazily at visible samples.
use super::{Buffer, Vec3, View, color};
use crate::{
    camera,
    mesh::{Projection, face_normal},
    stl,
};

type Result<T> = std::result::Result<T, &'static str>;

pub(crate) struct Survey {
    projection: Projection,
    lo: [f32; 3],
    hi: [f32; 3],
}

impl Survey {
    pub fn new(first: &[u8]) -> Result<Self> {
        let (vertices, _) = stl::record(first.first_chunk().ok_or("Missing STL record")?);
        Ok(Self {
            projection: Projection::new(vertices[0]),
            lo: [f32::INFINITY; 3],
            hi: [f32::NEG_INFINITY; 3],
        })
    }

    pub fn extend(&mut self, data: &[u8]) -> Result<()> {
        let (records, tail) = data.as_chunks::<{ stl::RECORD }>();
        if !tail.is_empty() {
            return Err("Incomplete STL record");
        }
        for r in records {
            let (vertices, _) = stl::record(r);
            for p in vertices {
                let point = self.projection.point(p);
                for (i, v) in point.into_iter().enumerate() {
                    if !v.is_finite() {
                        return Err("Non-finite STL point");
                    }
                    self.lo[i] = self.lo[i].min(v);
                    self.hi[i] = self.hi[i].max(v);
                }
            }
        }
        Ok(())
    }

    pub fn start(self, size: usize) -> Result<Painter> {
        let view = View::new(self.lo, self.hi, size)?;
        Ok(Painter {
            projection: self.projection,
            back: camera().back(),
            view,
            buffer: view.buffer(),
        })
    }
}

pub(crate) struct Painter {
    projection: Projection,
    back: Vec3,
    view: View,
    buffer: Buffer,
}
impl Painter {
    pub fn extend(&mut self, data: &[u8]) -> Result<()> {
        let (records, tail) = data.as_chunks::<{ stl::RECORD }>();
        if !tail.is_empty() {
            return Err("Incomplete STL record");
        }
        for r in records {
            let (vertices, normal) = stl::record(r);
            let projected = vertices.map(|p| self.view.screen(self.projection.point(p)));
            self.buffer.draw(projected, || {
                color(face_normal(vertices, normal), self.back)
            })?;
        }
        Ok(())
    }
    pub fn finish(self) -> Result<Vec<u8>> {
        self.view.finish(self.buffer)
    }
}

pub(crate) fn render(data: &[u8], size: usize) -> Result<Vec<u8>> {
    let records = &data[stl::HEADER..];
    let mut survey = Survey::new(records)?;
    survey.extend(records)?;
    let mut painter = survey.start(size)?;
    painter.extend(records)?;
    painter.finish()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn streamed_and_resident_depth_and_shading_are_identical() {
        let mut data = vec![0; stl::HEADER];
        data[80..84].copy_from_slice(&12u32.to_le_bytes());
        for i in 0..12 {
            for p in [
                [0f32; 3],
                [1000., 0., i as f32],
                [1002., 0., 0.],
                [1000., 2., i as f32],
            ] {
                for n in p {
                    data.extend(n.to_le_bytes());
                }
            }
            data.extend([0, 0]);
        }
        for size in [64, 256, 1024] {
            let expected = crate::render(&data, size).unwrap();
            assert_eq!(render(&data, size as usize).unwrap(), expected);
        }
        let mut survey = Survey::new(&data[84..]).unwrap();
        assert!(survey.extend(&data[85..]).is_err());
        data[96..100].copy_from_slice(&f32::NAN.to_le_bytes());
        assert!(survey.extend(&data[84..]).is_err());
    }
}
