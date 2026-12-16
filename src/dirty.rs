//! Which parts of the overlay a frame changes, on a grid of square tiles: only those are cleared before drawing and
//! sent to the screen after it, instead of the whole virtual screen every frame.
//!
//! A tile is dirty if the current frame draws into it or the last one did: what the last frame drew there has to
//! go, and what this one draws has to come. Everything else is still transparent from before.

/// Side of a tile in pixels: small enough to follow single flakes, large enough to keep the bookkeeping cheap.
const TILE: i32 = 32;

pub struct DirtyTiles {
    width: i32,
    height: i32,
    cols: i32,
    rows: i32,
    /// Tiles this frame draws into, and the ones the last frame drew into.
    now: Vec<bool>,
    before: Vec<bool>,
    /// The next frame is cleared and sent whole (the start, a new size, a frame drawn some other way).
    everything: bool,
}

impl DirtyTiles {
    pub fn new(width: i32, height: i32) -> Self {
        let cols = (width.max(1) + TILE - 1) / TILE;
        let rows = (height.max(1) + TILE - 1) / TILE;
        let count = (cols * rows) as usize;
        Self {
            width: width.max(1),
            height: height.max(1),
            cols,
            rows,
            now: vec![false; count],
            before: vec![false; count],
            everything: true,
        }
    }

    /// Makes the next frame clear and send the whole overlay.
    pub fn mark_everything(&mut self) {
        self.everything = true;
    }

    /// Starts a frame: what was drawn becomes what the last frame drew.
    pub fn begin_frame(&mut self) {
        std::mem::swap(&mut self.now, &mut self.before);
        self.now.fill(false);
    }

    /// Records that this frame draws into (left, top, right, bottom).
    pub fn mark(&mut self, left: f32, top: f32, right: f32, bottom: f32) {
        let col = |x: f32| ((x.floor() as i32).clamp(0, self.width - 1)) / TILE;
        let row = |y: f32| ((y.floor() as i32).clamp(0, self.height - 1)) / TILE;
        if right <= 0.0 || bottom <= 0.0 || left >= self.width as f32 || top >= self.height as f32 {
            return;
        }
        let (c0, c1) = (col(left), col(right));
        let (r0, r1) = (row(top), row(bottom));
        for r in r0..=r1 {
            let start = (r * self.cols) as usize;
            self.now[start + c0 as usize..=start + c1 as usize].fill(true);
        }
    }

    fn dirty(&self, index: usize) -> bool {
        self.everything || self.now[index] || self.before[index]
    }

    /// Clears the dirty tiles of `pixels`, premultiplied 4-byte pixels `width` x `height`, top-down.
    pub fn clear(&self, pixels: &mut [u8]) {
        if self.everything {
            pixels.fill(0);
            return;
        }
        let stride = self.width as usize * 4;
        for r in 0..self.rows {
            let mut c = 0;
            while c < self.cols {
                if !self.dirty((r * self.cols + c) as usize) {
                    c += 1;
                    continue;
                }
                // A run of dirty tiles in this row, cleared one pixel row at a time.
                let start = c;
                while c < self.cols && self.dirty((r * self.cols + c) as usize) {
                    c += 1;
                }
                let x0 = (start * TILE) as usize * 4;
                let x1 = ((c * TILE).min(self.width)) as usize * 4;
                for y in (r * TILE)..((r + 1) * TILE).min(self.height) {
                    let row = y as usize * stride;
                    pixels[row + x0..row + x1].fill(0);
                }
            }
        }
    }

    /// The smallest rectangle (left, top, right, bottom) holding every dirty tile, or `None` if the frame changed
    /// nothing. Ends the frame: a frame cleared whole has been sent whole.
    pub fn bounds(&mut self) -> Option<(i32, i32, i32, i32)> {
        if std::mem::take(&mut self.everything) {
            return Some((0, 0, self.width, self.height));
        }
        let mut found: Option<(i32, i32, i32, i32)> = None;
        for r in 0..self.rows {
            for c in 0..self.cols {
                if !self.dirty((r * self.cols + c) as usize) {
                    continue;
                }
                let (l, t) = (c * TILE, r * TILE);
                let (rt, b) = ((l + TILE).min(self.width), (t + TILE).min(self.height));
                found = Some(match found {
                    None => (l, t, rt, b),
                    Some((fl, ft, fr, fb)) => (fl.min(l), ft.min(t), fr.max(rt), fb.max(b)),
                });
            }
        }
        found
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn clears_only_what_this_frame_or_the_last_drew() {
        let (w, h) = (100, 70);
        let mut tiles = DirtyTiles::new(w, h);
        let mut pixels = vec![9u8; (w * h * 4) as usize];
        let at = |pixels: &[u8], x: i32, y: i32| pixels[((y * w + x) * 4) as usize];

        // The first frame is whole.
        tiles.begin_frame();
        tiles.clear(&mut pixels);
        assert_eq!(tiles.bounds(), Some((0, 0, w, h)));
        assert!(pixels.iter().all(|&b| b == 0));

        // A flake at (40, 10): its tile, (32..64, 0..32), is cleared; the rest keeps what it had.
        pixels.fill(9);
        tiles.begin_frame();
        tiles.mark(40.0, 10.0, 45.0, 15.0);
        tiles.clear(&mut pixels);
        assert_eq!(at(&pixels, 33, 1), 0);
        assert_eq!(at(&pixels, 63, 31), 0);
        assert_eq!(at(&pixels, 31, 1), 9);
        assert_eq!(at(&pixels, 64, 1), 9);
        assert_eq!(tiles.bounds(), Some((32, 0, 64, 32)));

        // Moved down into the next row: both tiles are dirty, the old one to remove it.
        tiles.begin_frame();
        tiles.mark(40.0, 40.0, 45.0, 45.0);
        assert_eq!(tiles.bounds(), Some((32, 0, 64, 64)));

        // Gone from view: only the last position is left to clear.
        tiles.begin_frame();
        assert_eq!(tiles.bounds(), Some((32, 32, 64, 64)));
        // And then nothing at all.
        tiles.begin_frame();
        assert_eq!(tiles.bounds(), None);

        // Off-screen areas are ignored; partial edge tiles stay inside the frame.
        tiles.begin_frame();
        tiles.mark(-50.0, -50.0, -10.0, -10.0);
        tiles.mark(90.0, 60.0, 200.0, 200.0);
        assert_eq!(tiles.bounds(), Some((64, 32, 100, 70)));
        tiles.clear(&mut pixels);
    }
}
