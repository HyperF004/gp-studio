//! Keep the expensive raster pass off the edit path for unchanged systems.
//! Geometry, beat stops and diagrams are still rebuilt for each revision.
use anyhow::Result;
use egui::ColorImage;
use std::{
    collections::VecDeque,
    sync::{Arc, Mutex},
};

const BUDGET: usize = 80 * 1024 * 1024;
#[derive(Default)]
pub(super) struct Cache(Mutex<Rows>);
#[derive(Default)]
struct Rows {
    recent: VecDeque<Row>,
    bytes: usize,
}
struct Row {
    svg: String,
    image: Arc<ColorImage>,
}
impl Row {
    fn bytes(&self) -> usize {
        self.svg.capacity() + std::mem::size_of_val(self.image.pixels())
    }
}
impl Cache {
    pub fn render(&self, svg: String, width: u32) -> Result<Arc<ColorImage>> {
        {
            let mut rows = self.0.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(i) = rows
                .recent
                .iter()
                .position(|r| r.image.width() == width as usize && r.svg == svg)
            {
                let row = rows.recent.remove(i).unwrap();
                let image = row.image.clone();
                rows.recent.push_front(row);
                return Ok(image);
            }
        }
        let (rgba, w, h) = super::rasterize_exact(&svg, width)?;
        let image = Arc::new(ColorImage::from_rgba_premultiplied(
            [w as usize, h as usize],
            &rgba,
        ));
        let row = Row {
            svg,
            image: image.clone(),
        };
        let bytes = row.bytes();
        if bytes <= BUDGET {
            let mut rows = self.0.lock().unwrap_or_else(|e| e.into_inner());
            while rows.bytes + bytes > BUDGET {
                let old = rows.recent.pop_back().unwrap();
                rows.bytes -= old.bytes();
            }
            rows.bytes += bytes;
            rows.recent.push_front(row);
        }
        Ok(image)
    }
}
#[test]
fn reuse_only_identical_rows_at_the_same_scale() {
    let rows = Cache::default();
    let svg = r#"<svg xmlns="http://www.w3.org/2000/svg" width="100" height="20"><rect width="20" height="20" fill="black"/></svg>"#;
    let a = rows.render(svg.into(), 100).unwrap();
    assert!(Arc::ptr_eq(&a, &rows.render(svg.into(), 100).unwrap()));
    assert_ne!(
        a.pixels(),
        rows.render(svg.replace("black", "red"), 100)
            .unwrap()
            .pixels()
    );
    assert_eq!(rows.render(svg.into(), 200).unwrap().width(), 200);
}
