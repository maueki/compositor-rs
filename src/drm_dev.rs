use drm::control::{connector, crtc, Device as ControlDevice, Mode, ResourceHandles};
use drm::Device as DrmDevice;
use std::fs::OpenOptions;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

/// Thin wrapper around an open DRM device file descriptor.
/// Implements the drm crate traits so the control API is available directly on this type.
pub struct Card(OwnedFd);

impl AsFd for Card {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

// Both traits are marker-like; the implementations are provided by the drm crate
// once AsFd is satisfied.
impl DrmDevice for Card {}
impl ControlDevice for Card {}

impl Card {
    pub fn open(path: &Path) -> std::io::Result<Self> {
        let file = OpenOptions::new().read(true).write(true).open(path)?;
        Ok(Card(OwnedFd::from(file)))
    }
}

/// A fully resolved output: the connector, CRTC, and display mode to use.
#[derive(Debug, Clone)]
pub struct DrmOutput {
    pub connector: connector::Handle,
    pub crtc: crtc::Handle,
    pub mode: Mode,
}

/// Walk the DRM resource graph and return the first usable output.
///
/// Strategy:
///   1. Find a connected connector that has at least one mode.
///   2. Prefer the CRTC already attached to its encoder.
///   3. Fall back to any CRTC listed in the resource handles.
pub fn find_output(card: &Card) -> Option<DrmOutput> {
    let resources = card.resource_handles().ok()?;

    for &conn_handle in resources.connectors() {
        let conn = match card.get_connector(conn_handle, false) {
            Ok(c) => c,
            Err(_) => continue,
        };

        if conn.state() != connector::State::Connected {
            continue;
        }

        // First mode is the preferred/native resolution.
        let mode = conn.modes().first()?.clone();

        if let Some(crtc) = find_crtc(card, &conn, &resources) {
            eprintln!(
                "DRM: using connector {} mode {}x{}@{}Hz crtc {:?}",
                conn,
                mode.size().0,
                mode.size().1,
                mode.vrefresh(),
                crtc,
            );
            return Some(DrmOutput { connector: conn_handle, crtc, mode });
        }
    }

    None
}

/// Find a CRTC compatible with `connector`.
fn find_crtc(card: &Card, conn: &connector::Info, resources: &ResourceHandles) -> Option<crtc::Handle> {
    // Prefer the CRTC currently driving the connector's encoder.
    for &enc_handle in conn.encoders() {
        if let Ok(enc) = card.get_encoder(enc_handle) {
            if let Some(crtc) = enc.crtc() {
                return Some(crtc);
            }
        }
    }

    // Fallback: pick the first CRTC in the resource list.
    // A real compositor would check encoder.possible_crtcs bitmask here.
    resources.crtcs().first().copied()
}
