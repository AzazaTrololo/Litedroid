//! The library that gives a phone the name of its graphics card, see `gles/layer.rs`.

use crate::{EngineError, Gpu};

const LAYER: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/layer.so"));
/// Where the names begin in it.
const MARK: &[u8] = b"litedroid names:";
/// Room for each name, with the zero at its end.
pub(crate) const LONGEST: usize = 128;
pub(crate) const ES: &str = "OpenGL ES ";

/// The layer for this graphics card, ready for a phone.
pub fn layer(gpu: &Gpu) -> Result<Vec<u8>, EngineError> {
    let mut layer = LAYER.to_vec();
    let names = layer.windows(MARK.len()).position(|bytes| bytes == MARK).map(|at| at + MARK.len());
    let names = names.and_then(|at| layer.get_mut(at..at + 3 * LONGEST));
    let names = names.ok_or_else(|| EngineError::Refused("the graphics layer is broken".into()))?;
    let version = gpu.version.clone().unwrap_or_else(|| format!("{ES}3.2"));
    for (room, text) in names.chunks_mut(LONGEST).zip([&gpu.vendor, &gpu.renderer, &version]) {
        let length = text.len().min(LONGEST - 1);
        room[..length].copy_from_slice(&text.as_bytes()[..length]);
    }
    Ok(layer)
}
