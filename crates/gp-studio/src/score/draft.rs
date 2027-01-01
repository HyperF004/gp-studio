//! The GP file is an immutable template. Revisions share it and the layout assets.
//! Keep the uncompressed GPIF as the editable source of truth until explicit export.
use super::*;
use std::{borrow::Cow, collections::BTreeMap};

#[derive(Default, Debug, PartialEq)]
struct Package {
    original: Arc<[u8]>,
    layout_assets: BTreeMap<String, Vec<u8>>,
}

#[derive(Default, Debug, PartialEq)]
pub(crate) struct Draft {
    package: Arc<Package>,
    pub xml: Vec<u8>,
    edited: bool,
}

impl Draft {
    pub fn open(original: Arc<[u8]>) -> Result<Self> {
        let mut members = gp_container::members(&original)?;
        let key = members
            .keys()
            .find(|key| key.ends_with("/score.gpif"))
            .cloned()
            .context("缺少 score.gpif")?;
        let xml = members.remove(&key).unwrap();
        members.retain(|key, _| {
            matches!(
                key.as_str(),
                "/Content/BinaryStylesheet" | "/Content/PartConfiguration"
            )
        });
        Ok(Self {
            package: Arc::new(Package {
                original,
                layout_assets: members,
            }),
            xml,
            edited: false,
        })
    }
    pub fn revised(&self, xml: Vec<u8>) -> Arc<Self> {
        Arc::new(Self {
            package: self.package.clone(),
            xml,
            edited: true,
        })
    }
    pub(super) fn format(&self, path: &Path) -> Result<String> {
        detect_format(&self.package.original, &extension_of(path))
    }
    pub(super) fn models(&self, path: &Path) -> Result<model::LoadedModels> {
        model::load_models_from_gpif(
            &self.xml,
            &self.package.layout_assets,
            &path.display().to_string(),
        )
        .context("解析乐谱失败")
    }
    pub fn export(&self) -> Result<Cow<'_, [u8]>> {
        if !self.edited {
            return Ok(Cow::Borrowed(&self.package.original));
        }
        let (data, _) = gp_container::replace_score_gpif(&self.package.original, &self.xml)?;
        anyhow::ensure!(gp_container::score_gpif(&data)? == self.xml, "另存验证失败");
        Ok(Cow::Owned(data))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn edits_share_package_and_plain_gpif_exports_as_xml() {
        let zip = Draft::open(Arc::from(
            include_bytes!("../../tests/fixtures/Empty.gp").as_slice(),
        ))
        .unwrap();
        assert!(matches!(zip.export().unwrap(), Cow::Borrowed(_)));
        let raw = Draft::open(Arc::from(zip.xml.as_slice())).unwrap();
        let mut xml = raw.xml.clone();
        xml.push(b'\n');
        let updated = raw.revised(xml.clone());
        assert!(Arc::ptr_eq(&updated.package, &raw.package));
        assert_eq!(updated.export().unwrap().as_ref(), xml);
        assert_eq!(raw.export().unwrap().as_ref(), zip.xml);
    }
}

impl AsRef<[u8]> for Draft {
    fn as_ref(&self) -> &[u8] { &self.xml }
}
