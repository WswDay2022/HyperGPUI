use crate::{DevicePixels, Pixels, Result, SharedString, Size, size};
use smallvec::SmallVec;

use image::{Delay, Frame};
use std::{
    borrow::Cow,
    collections::{BTreeMap, BTreeSet, btree_map::Entry},
    fmt,
    hash::Hash,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering::SeqCst},
    },
};

/// A source of assets for this app to use.
pub trait AssetSource: 'static + Send + Sync {
    /// Load the given asset from the source path.
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>>;

    /// Load asset bytes for immediate use, borrowing from this source if possible.
    /// Existing sources can continue to implement only [`AssetSource::load`] and
    /// [`AssetSource::list`].
    fn load_bytes(&self, path: &str) -> Result<Option<Cow<'_, [u8]>>> {
        self.load(path)
    }

    /// List the assets at the given path.
    fn list(&self, path: &str) -> Result<Vec<SharedString>>;
}

impl AssetSource for () {
    fn load(&self, _path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        Ok(None)
    }

    fn list(&self, _path: &str) -> Result<Vec<SharedString>> {
        Ok(vec![])
    }
}

/// Asset bytes that can be retained independently of their source.
pub type AssetData = Cow<'static, [u8]>;

/// A thread-safe loader for an on-demand registry entry.
pub type FnAssetLoader = Arc<dyn Fn() -> Result<Option<AssetData>> + Send + Sync>;

/// Bytes explicitly registered at an asset path.
pub enum AssetEntry {
    /// Static or owned bytes already loaded by the caller.
    PreLoaded(AssetData),
    /// A loader called on every lookup, without caching its result.
    OnDemand(FnAssetLoader),
}

impl AssetEntry {
    /// Creates an on-demand entry from a fallible loader.
    pub fn on_demand(
        loader: impl Fn() -> Result<Option<AssetData>> + Send + Sync + 'static,
    ) -> Self {
        Self::OnDemand(Arc::new(loader))
    }
}

impl From<AssetData> for AssetEntry {
    fn from(data: AssetData) -> Self {
        Self::PreLoaded(data)
    }
}

impl From<Vec<u8>> for AssetEntry {
    fn from(data: Vec<u8>) -> Self {
        Self::PreLoaded(Cow::Owned(data))
    }
}

impl From<&'static [u8]> for AssetEntry {
    fn from(data: &'static [u8]) -> Self {
        Self::PreLoaded(Cow::Borrowed(data))
    }
}

impl<const N: usize> From<&'static [u8; N]> for AssetEntry {
    fn from(data: &'static [u8; N]) -> Self {
        Self::from(data.as_slice())
    }
}

/// The path is already explicitly registered.
#[derive(Debug, thiserror::Error)]
#[error("an asset is already registered at {0:?}")]
pub struct DuplicateAssetPath(SharedString);

/// An explicitly populated asset source, optionally layered over another source.
///
/// Pass it to [`Application::with_assets`](crate::Application::with_assets) to use it for
/// images, SVGs, and other `AssetSource` consumers. Lookups only fall back when a key is
/// not registered; an explicit entry's missing result or error is returned as-is.
/// The registry retains only the entries you insert. It never enumerates or caches its fallback.
#[derive(Default)]
pub struct AssetRegistry {
    entries: BTreeMap<SharedString, AssetEntry>,
    fallback: Option<Arc<dyn AssetSource>>,
}

impl AssetRegistry {
    /// Creates an empty registry over an existing source, without consulting the source.
    pub fn with_fallback(fallback: Arc<dyn AssetSource>) -> Self {
        Self {
            fallback: Some(fallback),
            ..Self::default()
        }
    }

    /// Registers bytes or a loader at an exact path, without replacing an existing entry.
    /// Use `/` as the separator for paths that should appear in directory listings.
    pub fn insert(
        &mut self,
        path: impl Into<SharedString>,
        asset: impl Into<AssetEntry>,
    ) -> Result<(), DuplicateAssetPath> {
        match self.entries.entry(path.into()) {
            Entry::Vacant(entry) => {
                entry.insert(asset.into());
                Ok(())
            }
            Entry::Occupied(entry) => Err(DuplicateAssetPath(entry.key().clone())),
        }
    }

    /// Loads an asset, borrowing preloaded bytes without copying them.
    pub fn load(&self, path: &str) -> Result<Option<Cow<'_, [u8]>>> {
        match self.entries.get(path) {
            Some(AssetEntry::PreLoaded(data)) => Ok(Some(Cow::Borrowed(data.as_ref()))),
            Some(AssetEntry::OnDemand(loader)) => loader(),
            None => match &self.fallback {
                Some(source) => source.load_bytes(path),
                None => Ok(None),
            },
        }
    }
}

impl AssetSource for AssetRegistry {
    fn load(&self, path: &str) -> Result<Option<AssetData>> {
        match self.entries.get(path) {
            Some(AssetEntry::PreLoaded(data)) => Ok(Some(data.clone())),
            Some(AssetEntry::OnDemand(loader)) => loader(),
            None => match &self.fallback {
                Some(source) => source.load(path),
                None => Ok(None),
            },
        }
    }

    fn load_bytes(&self, path: &str) -> Result<Option<Cow<'_, [u8]>>> {
        self.load(path)
    }

    /// Returns the fallback's listing as-is, then appends any missing registered
    /// immediate children as relative names in lexicographic order.
    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let mut names = match &self.fallback {
            Some(source) => source.list(path)?,
            None => Vec::new(),
        };
        fn relative<'a>(key: &'a str, directory: &str) -> Option<&'a str> {
            if directory.is_empty() {
                Some(key)
            } else {
                key.strip_prefix(directory)?.strip_prefix('/')
            }
        }

        let directory = path.trim_end_matches('/');
        let mut registered: BTreeSet<_> = self
            .entries
            .keys()
            .filter_map(|key| relative(key.as_str(), directory))
            .map(|key| key.split('/').next().unwrap_or_default())
            .filter(|name| !name.is_empty())
            .collect();
        for name in &names {
            registered.remove(name.as_str());
            if let Some(relative_name) = relative(name.as_str(), directory) {
                registered.remove(relative_name);
            }
        }
        names.extend(registered.into_iter().map(SharedString::from));
        Ok(names)
    }
}

/// A unique identifier for the image cache
#[derive(Copy, Clone, Debug, Eq, PartialEq, Ord, PartialOrd, Hash)]
pub struct ImageId(pub usize);

#[derive(PartialEq, Eq, Hash, Clone)]
#[expect(missing_docs)]
pub struct RenderImageParams {
    pub image_id: ImageId,
    pub frame_index: usize,
}

/// A cached and processed image, in BGRA format
pub struct RenderImage {
    /// The ID associated with this image
    pub id: ImageId,
    /// The scale factor of this image on render.
    pub(crate) scale_factor: f32,
    data: SmallVec<[Frame; 1]>,
}

impl PartialEq for RenderImage {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

impl Eq for RenderImage {}

impl RenderImage {
    /// Create a new image from the given data.
    pub fn new(data: impl Into<SmallVec<[Frame; 1]>>) -> Self {
        static NEXT_ID: AtomicUsize = AtomicUsize::new(0);

        Self {
            id: ImageId(NEXT_ID.fetch_add(1, SeqCst)),
            scale_factor: 1.0,
            data: data.into(),
        }
    }

    /// Convert this image into a byte slice.
    pub fn as_bytes(&self, frame_index: usize) -> Option<&[u8]> {
        self.data
            .get(frame_index)
            .map(|frame| frame.buffer().as_raw().as_slice())
    }

    /// Get the size of this image, in pixels.
    pub fn size(&self, frame_index: usize) -> Size<DevicePixels> {
        self.data
            .get(frame_index)
            .map(|frame| {
                let (width, height) = frame.buffer().dimensions();
                size(width.into(), height.into())
            })
            .unwrap_or_default()
    }

    /// Get the size of this image, in pixels for display, adjusted for the scale factor.
    pub(crate) fn render_size(&self, frame_index: usize) -> Size<Pixels> {
        self.size(frame_index)
            .map(|v| (v.0 as f32 / self.scale_factor).into())
    }

    /// Get the delay of this frame from the previous
    pub fn delay(&self, frame_index: usize) -> Delay {
        self.data
            .get(frame_index)
            .map(|frame| frame.delay())
            .unwrap_or(Delay::from_numer_denom_ms(100, 1))
    }

    /// Get the number of frames for this image.
    pub fn frame_count(&self) -> usize {
        self.data.len()
    }
}

impl fmt::Debug for RenderImage {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ImageData")
            .field("id", &self.id)
            .field("size", &self.data.first().map(|f| f.buffer().dimensions()))
            .finish()
    }
}

#[cfg(test)]
mod tests {
    use super::{AssetEntry, AssetRegistry, AssetSource, Delay, RenderImage, Size};
    use crate::{Result, SharedString};
    use smallvec::SmallVec;
    use std::{
        borrow::Cow,
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering::Relaxed},
        },
    };

    #[test]
    fn asset_registry_overlays_unlisted_fallback_without_caching_it() -> Result<()> {
        #[derive(Default)]
        struct Source {
            loads: AtomicUsize,
            lists: AtomicUsize,
        }

        impl AssetSource for Source {
            fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
                self.loads.fetch_add(1, Relaxed);
                match path {
                    "media/override" => Ok(Some(Cow::Borrowed(b"shadowed"))),
                    "media/dynamic" => Ok(Some(Cow::Owned(vec![9]))),
                    "media/error" => anyhow::bail!("source failure"),
                    _ => Ok(None),
                }
            }

            fn list(&self, path: &str) -> Result<Vec<SharedString>> {
                self.lists.fetch_add(1, Relaxed);
                match path {
                    "media" => Ok(vec!["override".into(), "fallback".into()]),
                    _ => anyhow::bail!("listing is unavailable"),
                }
            }
        }

        let source = Arc::new(Source::default());
        let mut registry = AssetRegistry::with_fallback(source.clone());
        registry.insert("media/override", vec![7])?;
        registry.insert("media/nested/embedded", b"embedded")?;
        let lazy_loads = Arc::new(AtomicUsize::new(0));
        registry.insert(
            "media/lazy",
            AssetEntry::on_demand({
                let lazy_loads = lazy_loads.clone();
                move || {
                    lazy_loads.fetch_add(1, Relaxed);
                    Ok(None)
                }
            }),
        )?;
        assert!(registry.insert("media/override", vec![0]).is_err());
        assert_eq!(source.loads.load(Relaxed), 0);
        assert_eq!(source.lists.load(Relaxed), 0);
        assert_eq!(lazy_loads.load(Relaxed), 0);

        let overlay = registry.load("media/override")?.unwrap();
        assert!(matches!(overlay, Cow::Borrowed(&[7])));
        let legacy: &dyn AssetSource = &registry;
        assert_eq!(legacy.load("media/override")?.as_deref(), Some(&[7][..]));
        assert_eq!(source.loads.load(Relaxed), 0);

        for _ in 0..2 {
            assert!(registry.load("media/lazy")?.is_none());
            assert_eq!(
                legacy.load_bytes("media/dynamic")?.as_deref(),
                Some(&[9][..])
            );
        }
        assert_eq!(lazy_loads.load(Relaxed), 2);
        assert_eq!(source.loads.load(Relaxed), 2);
        assert_eq!(
            registry.load("media/error").unwrap_err().to_string(),
            "source failure"
        );
        assert!(registry.load("missing")?.is_none());
        assert_eq!(source.lists.load(Relaxed), 0);

        assert_eq!(
            legacy.list("media")?,
            ["override", "fallback", "lazy", "nested"].map(SharedString::from)
        );
        assert_eq!(
            legacy.list("").unwrap_err().to_string(),
            "listing is unavailable"
        );
        Ok(())
    }

    #[test]
    fn asset_registry_feeds_embedded_images_and_path_svgs() -> Result<()> {
        use crate::{
            Asset, DevicePixels, ImageAssetLoader, ImageCacheError, NoopTextSystem,
            RenderSvgParams, Resource, TestApp, size,
        };
        use image::{DynamicImage, ImageFormat, RgbaImage};
        use std::io::Cursor;

        const SOLID: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"><rect width="2" height="2"/></svg>"#;
        const EMPTY: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" width="2" height="2"/>"#;

        struct Fallback;
        impl AssetSource for Fallback {
            fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
                match path {
                    "override.png" | "missing.svg" | "broken.png" => {
                        anyhow::bail!("source failure: {path}")
                    }
                    "override.svg" | "fallback.svg" => Ok(Some(Cow::Borrowed(EMPTY))),
                    _ => Ok(None),
                }
            }

            fn list(&self, _: &str) -> Result<Vec<SharedString>> {
                anyhow::bail!("source does not provide a listing")
            }
        }

        let mut png = Cursor::new(Vec::new());
        DynamicImage::ImageRgba8(RgbaImage::from_raw(1, 1, vec![10, 20, 30, 255]).unwrap())
            .write_to(&mut png, ImageFormat::Png)?;
        let mut registry = AssetRegistry::with_fallback(Arc::new(Fallback));
        registry.insert("override.png", png.into_inner())?;
        registry.insert("override.svg", SOLID.to_vec())?;
        let mut app = TestApp::with_text_system_and_assets(
            Arc::new(NoopTextSystem::new()),
            Arc::new(registry),
        );

        let rendered = app.update(|cx| {
            futures::executor::block_on(ImageAssetLoader::load(
                Resource::Embedded("override.png".into()), cx,
            ))
        })?;
        assert_eq!(rendered.as_bytes(0), Some(&[30, 20, 10, 255][..]));

        let error = app.update(|cx| {
            futures::executor::block_on(ImageAssetLoader::load(
                Resource::Embedded("broken.png".into()), cx,
            ))
        });
        assert!(matches!(error, Err(ImageCacheError::Other(error)) if error.to_string() == "source failure: broken.png"));

        let renderer = app.update(|cx| cx.svg_renderer());
        let render_size = size(DevicePixels(2), DevicePixels(2));
        let render = |path: &str| {
            renderer.render_alpha_mask(
                &RenderSvgParams {
                    path: path.into(),
                    size: render_size,
                },
                None,
            )
        };
        assert_eq!(render("override.svg")?, Some((render_size, vec![255; 4])));
        assert_eq!(render("fallback.svg")?, Some((render_size, vec![0; 4])));
        assert_eq!(render("not-found.svg")?, None);
        assert_eq!(
            render("missing.svg").unwrap_err().to_string(),
            "source failure: missing.svg"
        );
        Ok(())
    }

    #[test]
    fn empty_render_image_does_not_panic() {
        let image = RenderImage::new(SmallVec::new());
        assert_eq!(image.frame_count(), 0);
        assert_eq!(image.size(0), Size::default());
        assert_eq!(image.as_bytes(0), None);
        assert_eq!(image.render_size(0), Size::default());
        assert_eq!(image.delay(0), Delay::from_numer_denom_ms(100, 1));
        let _ = format!("{image:?}");
    }
}
