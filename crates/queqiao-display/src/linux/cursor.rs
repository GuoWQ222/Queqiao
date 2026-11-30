//! That PC's pointer shape as the session window's cursor on X11 (Windows: cursor.rs): the shape as premultiplied
//! ARGB (crate::remote_cursor) made an X cursor through RENDER.

use x11rb::connection::Connection;
use x11rb::protocol::render::{self, ConnectionExt as _, PictType};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat};
use x11rb::rust_connection::RustConnection;

pub use crate::remote_cursor::RemoteCursor;

/// An X cursor made from a [`RemoteCursor`]; the window that made it frees it (`free`).
pub(super) struct XCursor {
    pub(super) id: u32,
}

impl XCursor {
    /// The cursor on `connection` (the window's own). None without RENDER's ARGB format.
    pub(super) fn new(
        connection: &RustConnection,
        root: u32,
        cursor: &RemoteCursor,
    ) -> Option<XCursor> {
        let formats = connection.render_query_pict_formats().ok()?.reply().ok()?;
        let argb = formats.formats.iter().find(|f| {
            f.type_ == PictType::DIRECT
                && f.depth == 32
                && f.direct.alpha_mask == 0xFF
                && f.direct.alpha_shift == 24
                && f.direct.red_shift == 16
                && f.direct.green_shift == 8
                && f.direct.blue_shift == 0
        })?;
        let (width, height) = (cursor.width, cursor.height);
        let pixmap = connection.generate_id().ok()?;
        connection
            .create_pixmap(32, pixmap, root, width, height)
            .ok()?;
        let gc = connection.generate_id().ok()?;
        connection.create_gc(gc, pixmap, &Default::default()).ok()?;
        let bytes: Vec<u8> = cursor.argb.iter().flat_map(|p| p.to_le_bytes()).collect();
        let _ = connection.put_image(
            ImageFormat::Z_PIXMAP,
            pixmap,
            gc,
            width,
            height,
            0,
            0,
            0,
            32,
            &bytes,
        );
        let picture = connection.generate_id().ok()?;
        let _ = connection.render_create_picture(
            picture,
            pixmap,
            argb.id,
            &render::CreatePictureAux::new(),
        );
        let id = connection.generate_id().ok()?;
        let made = connection
            .render_create_cursor(id, picture, cursor.hot_x, cursor.hot_y)
            .ok()
            .and_then(|cookie| cookie.check().ok())
            .is_some();
        let _ = connection.render_free_picture(picture);
        let _ = connection.free_gc(gc);
        let _ = connection.free_pixmap(pixmap);
        let _ = connection.flush();
        made.then_some(XCursor { id })
    }

    pub(super) fn free(self, connection: &RustConnection) {
        let _ = connection.free_cursor(self.id);
    }
}
