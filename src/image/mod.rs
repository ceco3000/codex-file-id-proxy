pub mod decode;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImageLimits {
    pub max_images: usize,
    pub max_image_bytes: usize,
    pub max_total_image_bytes: usize,
}

impl Default for ImageLimits {
    fn default() -> Self {
        Self {
            max_images: 32,
            max_image_bytes: 32 * 1024 * 1024,
            max_total_image_bytes: 32 * 1024 * 1024,
        }
    }
}
