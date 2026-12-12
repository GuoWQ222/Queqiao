//! Where the picture lies in its window: fitted (scaled to the window, aspect kept, centred, black around it), or at
//! its own size, one of that PC's pixels to one of this screen's (the user, 2026-12-04: "the window should be freely
//! resizable while the remote desktop image remains at its original 1:1 pixel scale"): centred where it is smaller
//! than the window, cropped where it is larger, the crop moved by the window's scroll bars. The presenters draw
//! [`Placement::source`] into [`Placement::dest`]; the pointer's moves map back through the same placement.

/// How the picture fills its window.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PictureScale {
    /// Scaled to the window (as always before 2026-12-04, and the default).
    #[default]
    Fit,
    /// At its own size, scrolled where it is larger than the window.
    Actual,
    /// Fit-relative magnification and position within the scrollable range, in 65535ths.
    Watch { percent: u16, position: (u16, u16) },
}

/// A rectangle of pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Span {
    pub left: u32,
    pub top: u32,
    pub width: u32,
    pub height: u32,
}

impl Span {
    pub fn right(&self) -> u32 {
        self.left + self.width
    }

    pub fn bottom(&self) -> u32 {
        self.top + self.height
    }
}

/// Where a picture of `picture` pixels is drawn in an area of `area`: its part `source` (the picture's pixels) into
/// `dest` (the area's), the rest of the area black. `picture` as given (0 before the first picture).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Placement {
    pub picture: (u32, u32),
    pub area: (u32, u32),
    pub source: Span,
    pub dest: Span,
}

/// The aspect-preserving part of an `output`-sized area that an `input`-sized picture fills, centred.
pub fn fit_span(input: (u32, u32), output: (u32, u32)) -> Span {
    let (input, output) = (
        (input.0.max(1), input.1.max(1)),
        (output.0.max(1), output.1.max(1)),
    );
    let scale =
        (f64::from(output.0) / f64::from(input.0)).min(f64::from(output.1) / f64::from(input.1));
    let width = ((f64::from(input.0) * scale).round() as u32).clamp(1, output.0);
    let height = ((f64::from(input.1) * scale).round() as u32).clamp(1, output.1);
    Span {
        left: (output.0 - width) / 2,
        top: (output.1 - height) / 2,
        width,
        height,
    }
}

/// How far the crop of a picture at its own size moves each way in an area of `area`: 0 where it fits.
pub fn scroll_range(picture: (u32, u32), area: (u32, u32)) -> (u32, u32) {
    (
        picture.0.saturating_sub(area.0),
        picture.1.saturating_sub(area.1),
    )
}

/// Where a picture of `picture` pixels goes in an area of `area`, as `scale` says; `scroll`: the crop's top left (at
/// its own size; kept within [`scroll_range`]).
pub fn place(
    picture: (u32, u32),
    area: (u32, u32),
    scale: PictureScale,
    scroll: (u32, u32),
) -> Placement {
    let given = picture;
    let picture = (picture.0.max(1), picture.1.max(1));
    let area = (area.0.max(1), area.1.max(1));
    let (source, dest) = match scale {
        PictureScale::Fit => (
            Span {
                left: 0,
                top: 0,
                width: picture.0,
                height: picture.1,
            },
            fit_span(picture, area),
        ),
        PictureScale::Watch { percent, position } => {
            let ratio = (f64::from(area.0) / f64::from(picture.0))
                .min(f64::from(area.1) / f64::from(picture.1)) * f64::from(percent.max(1)) / 100.0;
            let axis = |full: u32, room: u32, pos: u16| {
                let visible = ((f64::from(room) / ratio).round() as u32).clamp(1, full);
                let drawn = ((f64::from(full) * ratio).round() as u32).clamp(1, room);
                let origin = (u64::from(full - visible) * u64::from(pos) / 65535) as u32;
                (origin, visible, (room - drawn) / 2, drawn)
            };
            let (left, width, x, w) = axis(picture.0, area.0, position.0);
            let (top, height, y, h) = axis(picture.1, area.1, position.1);
            (Span { left, top, width, height }, Span { left: x, top: y, width: w, height: h })
        }
        PictureScale::Actual => {
            let range = scroll_range(picture, area);
            // One way: the picture's whole width centred where it is narrower, else the area's width of it from the
            // scroll position.
            let axis = |size: u32, room: u32, scroll: u32, range: u32| {
                if size <= room {
                    (0, size, (room - size) / 2)
                } else {
                    (scroll.min(range), room, 0)
                }
            };
            let (sx, width, dx) = axis(picture.0, area.0, scroll.0, range.0);
            let (sy, height, dy) = axis(picture.1, area.1, scroll.1, range.1);
            (
                Span {
                    left: sx,
                    top: sy,
                    width,
                    height,
                },
                Span {
                    left: dx,
                    top: dy,
                    width,
                    height,
                },
            )
        }
    };
    Placement {
        picture: given,
        area,
        source,
        dest,
    }
}

impl Placement {
    /// A point of the area (pixels from its top left) as that PC's screen position, 0..=65535 each way: where the
    /// pointer is over the picture, the nearest edge beyond it.
    pub fn to_screen(&self, x: i32, y: i32) -> (u16, u16) {
        let axis =
            |value: i32, source_start: u32, source_size: u32, start: u32, size: u32, full: u32| {
                let along = i64::from(value) - i64::from(start);
                let units = if source_size == size {
                    // At its own size: the picture's pixel under the pointer.
                    (i64::from(source_start) + along) * 65535 / i64::from(full.max(2) - 1)
                } else {
                    // Map the scaled crop back into the full picture, including the crop's origin.
                    let source = f64::from(source_start) + along as f64
                        * f64::from(source_size.saturating_sub(1)) / f64::from(size.max(2) - 1);
                    (source * 65535.0 / f64::from(full.max(2) - 1)) as i64
                };
                units.clamp(0, 65535) as u16
            };
        (
            axis(
                x,
                self.source.left,
                self.source.width,
                self.dest.left,
                self.dest.width,
                self.picture.0,
            ),
            axis(
                y,
                self.source.top,
                self.source.height,
                self.dest.top,
                self.dest.height,
                self.picture.1,
            ),
        )
    }

    /// The other way: a point of that PC's screen (fractions of it, 0..=1) in the area's pixels, beyond the area where
    /// it is not shown now.
    pub fn to_area(&self, fx: f64, fy: f64) -> (i32, i32) {
        let axis = |fraction: f64,
                    source_start: u32,
                    source_size: u32,
                    start: u32,
                    size: u32,
                    full: u32| {
            let pixel = if source_size == size {
                fraction * f64::from(full.max(2) - 1) - f64::from(source_start)
            } else {
                (fraction * f64::from(full.max(2) - 1) - f64::from(source_start))
                    * f64::from(size.max(2) - 1) / f64::from(source_size.max(2) - 1)
            };
            (f64::from(start) + pixel).round() as i32
        };
        (
            axis(
                fx,
                self.source.left,
                self.source.width,
                self.dest.left,
                self.dest.width,
                self.picture.0,
            ),
            axis(
                fy,
                self.source.top,
                self.source.height,
                self.dest.top,
                self.dest.height,
                self.picture.1,
            ),
        )
    }
}

/// The scroll bars' look, the same on every system: thickness and the thumb's inset at 100 % (pixels), the wheel's
/// step over a bar (pixels a notch), and the colours (0xRRGGBB): the track a little lighter than the black around a
/// picture, the thumb as the title bar's dim text, lighter under the pointer and while dragged.
pub const SCROLL_BAR_THICKNESS: u32 = 12;
pub const SCROLL_BAR_INSET: u32 = 3;
pub const SCROLL_BAR_WHEEL_STEP: u32 = 120;
pub const SCROLL_BAR_TRACK: u32 = 0x0016_1B33;
pub const SCROLL_BAR_THUMB: u32 = 0x0070_789E;
pub const SCROLL_BAR_THUMB_HOVER: u32 = 0x00A9_B1D6;
pub const SCROLL_BAR_THUMB_DRAGGED: u32 = 0x00EE_F0FA;

/// A scroll bar's direction.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Axis {
    /// Along the bottom: the part shown moves left and right.
    Across,
    /// Along the right.
    Down,
}

/// One scroll bar, in the picture area's pixels (from its top left: the bars are beside the picture, inside it).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ScrollBar {
    pub axis: Axis,
    pub track: Span,
    pub thumb: Span,
    /// How far the part shown moves (picture pixels), and how much of the picture shows.
    pub range: u32,
    pub view: u32,
}

/// What a press on a bar's track does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BarPress {
    /// On the thumb, this far into it along the bar: dragged from there.
    Thumb(i32),
    /// Beside it: the part shown moved to here (most of a window further, towards the press).
    Page(u32),
}

impl ScrollBar {
    fn along(&self, x: i32, y: i32) -> i32 {
        match self.axis {
            Axis::Across => x,
            Axis::Down => y,
        }
    }

    /// Start and length of `span` along the bar.
    fn extent(&self, span: &Span) -> (i32, i32) {
        match self.axis {
            Axis::Across => (span.left as i32, span.width as i32),
            Axis::Down => (span.top as i32, span.height as i32),
        }
    }

    /// A press at `x`, `y` (on the track), the part shown at `scroll` along the bar.
    pub fn press(&self, x: i32, y: i32, scroll: u32) -> BarPress {
        let at = self.along(x, y);
        let (start, length) = self.extent(&self.thumb);
        if at >= start && at < start + length {
            BarPress::Thumb(at - start)
        } else {
            let page = i64::from((self.view - self.view / 10).max(1));
            let to = if at < start {
                i64::from(scroll) - page
            } else {
                i64::from(scroll) + page
            };
            BarPress::Page(to.clamp(0, i64::from(self.range)) as u32)
        }
    }

    /// The part shown with the thumb dragged to `x`, `y`, held `grab` pixels into it.
    pub fn drag(&self, x: i32, y: i32, grab: i32) -> u32 {
        let (track_start, track_length) = self.extent(&self.track);
        let room = track_length - self.extent(&self.thumb).1;
        if room <= 0 {
            return 0;
        }
        let start = (self.along(x, y) - grab - track_start).clamp(0, room);
        (f64::from(start) * f64::from(self.range) / f64::from(room)).round() as u32
    }
}

/// A picture area's scroll bars: the part left for the picture (`shown`, from the area's top left), each bar, and the
/// corner where both meet.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScrollBars {
    pub shown: (u32, u32),
    pub across: Option<ScrollBar>,
    pub down: Option<ScrollBar>,
    pub corner: Option<Span>,
}

impl ScrollBars {
    pub fn bar(&self, axis: Axis) -> Option<ScrollBar> {
        match axis {
            Axis::Across => self.across,
            Axis::Down => self.down,
        }
    }

    /// The bar under `x`, `y` (Some(None): their corner; None: neither).
    pub fn under(&self, x: i32, y: i32) -> Option<Option<Axis>> {
        let inside = |span: &Span| {
            x >= span.left as i32
                && x < span.right() as i32
                && y >= span.top as i32
                && y < span.bottom() as i32
        };
        if self.across.is_some_and(|bar| inside(&bar.track)) {
            Some(Some(Axis::Across))
        } else if self.down.is_some_and(|bar| inside(&bar.track)) {
            Some(Some(Axis::Down))
        } else if self.corner.is_some_and(|corner| inside(&corner)) {
            Some(None)
        } else {
            None
        }
    }

    /// `scroll` kept within the bars' ranges (0 where there is none).
    pub fn keep(&self, scroll: (u32, u32)) -> (u32, u32) {
        (
            scroll.0.min(self.across.map_or(0, |bar| bar.range)),
            scroll.1.min(self.down.map_or(0, |bar| bar.range)),
        )
    }

    /// The bars as rectangles to fill, in order (for a presenter that draws them with the picture): the tracks and
    /// their corner in the track's colour, then each thumb in its shade (dragged, under the pointer, or neither).
    pub fn paint(&self, hover: Option<Axis>, drag: Option<Axis>) -> Vec<(Span, u32)> {
        let mut fills: Vec<(Span, u32)> = [
            self.across.map(|bar| bar.track),
            self.down.map(|bar| bar.track),
            self.corner,
        ]
        .into_iter()
        .flatten()
        .map(|span| (span, SCROLL_BAR_TRACK))
        .collect();
        for bar in [self.across, self.down].into_iter().flatten() {
            let shade = if drag == Some(bar.axis) {
                SCROLL_BAR_THUMB_DRAGGED
            } else if hover == Some(bar.axis) {
                SCROLL_BAR_THUMB_HOVER
            } else {
                SCROLL_BAR_THUMB
            };
            fills.push((bar.thumb, shade));
        }
        fills
    }
}

/// The thumb on a track `track` pixels long for a view of `view` of `view + range` picture pixels, the part shown at
/// `scroll`: its start and length along the track, at least `minimum` long.
fn thumb_along(track: u32, view: u32, range: u32, scroll: u32, minimum: u32) -> (u32, u32) {
    let whole = f64::from(view) + f64::from(range);
    let length = ((f64::from(track) * f64::from(view) / whole.max(1.0)).round() as u32)
        .max(minimum)
        .min(track);
    let start = if range == 0 {
        0
    } else {
        (f64::from(track - length) * f64::from(scroll.min(range)) / f64::from(range)).round() as u32
    };
    (start, length)
}

/// The scroll bars of an `area` showing a picture of `picture` pixels as `scale` says, moved to `scroll`: only at its
/// own size and larger than the area, and where there is room for them; `thickness` pixels each, the thumb `inset`
/// narrower each side. Each bar takes room from the other way.
pub fn scroll_bars(
    area: (u32, u32),
    picture: (u32, u32),
    scale: PictureScale,
    scroll: (u32, u32),
    thickness: u32,
    inset: u32,
) -> ScrollBars {
    let t = thickness.max(1);
    let (width, height) = area;
    let mut across = false;
    let mut down = false;
    if scale == PictureScale::Actual
        && picture.0 > 0
        && picture.1 > 0
        && width > 4 * t
        && height > 4 * t
    {
        across = picture.0 > width;
        down = picture.1 > height;
        if across && !down {
            down = picture.1 > height - t;
        }
        if down && !across {
            across = picture.0 > width - t;
        }
    }
    let shown = (
        width - if down { t } else { 0 },
        height - if across { t } else { 0 },
    );
    let scroll = (
        scroll.0.min(picture.0.saturating_sub(shown.0)),
        scroll.1.min(picture.1.saturating_sub(shown.1)),
    );
    let bar = |axis: Axis| {
        let (track, view, size, scroll) = match axis {
            Axis::Across => (
                Span {
                    left: 0,
                    top: shown.1,
                    width: shown.0,
                    height: t,
                },
                shown.0,
                picture.0,
                scroll.0,
            ),
            Axis::Down => (
                Span {
                    left: shown.0,
                    top: 0,
                    width: t,
                    height: shown.1,
                },
                shown.1,
                picture.1,
                scroll.1,
            ),
        };
        let range = size.saturating_sub(view);
        let inset = inset.min(t.saturating_sub(1) / 2);
        let thumb = match axis {
            Axis::Across => {
                let (start, length) = thumb_along(track.width, view, range, scroll, 3 * t);
                Span {
                    left: track.left + start,
                    top: track.top + inset,
                    width: length,
                    height: t - 2 * inset,
                }
            }
            Axis::Down => {
                let (start, length) = thumb_along(track.height, view, range, scroll, 3 * t);
                Span {
                    left: track.left + inset,
                    top: track.top + start,
                    width: t - 2 * inset,
                    height: length,
                }
            }
        };
        ScrollBar {
            axis,
            track,
            thumb,
            range,
            view,
        }
    };
    ScrollBars {
        shown,
        across: across.then(|| bar(Axis::Across)),
        down: down.then(|| bar(Axis::Down)),
        corner: (across && down).then_some(Span {
            left: shown.0,
            top: shown.1,
            width: t,
            height: t,
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn watching_preserves_fit_and_maps_both_corners_of_a_scaled_crop() {
        let viewing = |percent, position| PictureScale::Watch {percent,position};
        let place_at = |mode| place((1920,1080),(960,600),mode,(0,0));
        assert_eq!(place_at(viewing(100,(0,0))),place_at(PictureScale::Fit));
        let p = place_at(viewing(400,(65535,0)));
        assert_eq!(p.source,Span{left:1440,top:0,width:480,height:300});
        assert_eq!(p.to_screen(959,0),(65535,0));
        for (x,y) in [(0,0),(0,599),(959,599),(700,350)] {
            let (fx,fy)=p.to_screen(x,y);
            assert_eq!(p.to_area(f64::from(fx)/65535.,f64::from(fy)/65535.),(x,y));
        }
    }

    #[test]
    fn fitted_as_before() {
        let placed = place((2560, 1440), (1280, 1000), PictureScale::Fit, (100, 100));
        assert_eq!(
            placed.dest,
            Span {
                left: 0,
                top: 140,
                width: 1280,
                height: 720
            }
        );
        assert_eq!(
            placed.source,
            Span {
                left: 0,
                top: 0,
                width: 2560,
                height: 1440
            }
        );
        // The corners of the picture are that screen's corners; the black bars the nearest edge.
        assert_eq!(placed.to_screen(0, 140), (0, 0));
        assert_eq!(placed.to_screen(1279, 859), (65535, 65535));
        assert_eq!(placed.to_screen(-50, 0), (0, 0));
        assert_eq!(placed.to_screen(640, 999), (32793, 65535));
        // As translate mapped it before (scale(value, start, end)).
        let old = |value: i64, start: i64, end: i64| {
            ((value - start) * 65535 / (end - start - 1)).clamp(0, 65535)
        };
        assert_eq!(i64::from(placed.to_screen(333, 500).0), old(333, 0, 1280));
        assert_eq!(i64::from(placed.to_screen(333, 500).1), old(500, 140, 860));
    }

    #[test]
    fn at_its_own_size_cropped_and_scrolled() {
        // 2240x1400 in 1100x800: cropped both ways, the crop from (500, 300).
        let placed = place((2240, 1400), (1100, 800), PictureScale::Actual, (500, 300));
        assert_eq!(
            placed.source,
            Span {
                left: 500,
                top: 300,
                width: 1100,
                height: 800
            }
        );
        assert_eq!(
            placed.dest,
            Span {
                left: 0,
                top: 0,
                width: 1100,
                height: 800
            }
        );
        // The area's top left is that screen's pixel (500, 300).
        let units = |pixel: u32, full: u32| (pixel * 65535 / (full - 1)) as u16;
        assert_eq!(placed.to_screen(0, 0), (units(500, 2240), units(300, 1400)));
        assert_eq!(placed.to_area(500.0 / 2239.0, 300.0 / 1399.0), (0, 0));
        // Scrolled past the end: kept at it.
        let end = place(
            (2240, 1400),
            (1100, 800),
            PictureScale::Actual,
            (5000, 5000),
        );
        assert_eq!((end.source.left, end.source.top), (1140, 600));
        assert_eq!(end.to_screen(1099, 799), (65535, 65535));
    }

    #[test]
    fn thumbs_show_how_much_is_shown_and_where() {
        // Half the picture shown on a 400 px track: a 200 px thumb, at the start, the middle and the end.
        assert_eq!(thumb_along(400, 1000, 1000, 0, 36), (0, 200));
        assert_eq!(thumb_along(400, 1000, 1000, 500, 36), (100, 200));
        assert_eq!(thumb_along(400, 1000, 1000, 1000, 36), (200, 200));
        // A small part of a large picture: the thumb at its shortest; never past the end.
        assert_eq!(thumb_along(400, 100, 9900, 9900, 36), (364, 36));
        assert_eq!(thumb_along(400, 100, 9900, 99_999, 36), (364, 36));
    }

    #[test]
    fn bars_only_where_the_picture_at_its_own_size_is_larger() {
        let t = 12;
        // Fitted, or small enough: none.
        assert_eq!(
            scroll_bars((1000, 800), (2240, 1400), PictureScale::Fit, (0, 0), t, 3).shown,
            (1000, 800)
        );
        let none = scroll_bars((1000, 800), (900, 700), PictureScale::Actual, (0, 0), t, 3);
        assert!(none.across.is_none() && none.down.is_none() && none.corner.is_none());
        // Larger both ways: both, the corner between them.
        let both = scroll_bars(
            (1000, 800),
            (2240, 1400),
            PictureScale::Actual,
            (0, 0),
            t,
            3,
        );
        assert_eq!(both.shown, (988, 788));
        let across = both.across.unwrap();
        assert_eq!(
            (
                across.track.top,
                across.track.width,
                across.range,
                across.view
            ),
            (788, 988, 1252, 988)
        );
        assert_eq!(both.down.unwrap().range, 1400 - 788);
        assert_eq!(
            both.corner,
            Some(Span {
                left: 988,
                top: 788,
                width: 12,
                height: 12
            })
        );
        assert_eq!(both.under(500, 795), Some(Some(Axis::Across)));
        assert_eq!(both.under(990, 400), Some(Some(Axis::Down)));
        assert_eq!(both.under(995, 795), Some(None));
        assert_eq!(both.under(500, 400), None);
        // Wider only, but the bar across leaves too little height: both.
        let wide = scroll_bars((1000, 800), (2240, 795), PictureScale::Actual, (0, 0), t, 3);
        assert!(wide.across.is_some() && wide.down.is_some());
        let wide = scroll_bars((1000, 800), (2240, 700), PictureScale::Actual, (0, 0), t, 3);
        assert!(wide.across.is_some() && wide.down.is_none());
        assert_eq!(wide.keep((5000, 5000)), (1240, 0));
    }

    #[test]
    fn a_thumb_dragged_and_the_track_clicked() {
        let bars = scroll_bars(
            (1000, 800),
            (2000, 700),
            PictureScale::Actual,
            (0, 0),
            12,
            3,
        );
        let bar = bars.across.unwrap();
        // Half shown: the thumb half the track, from its start.
        assert_eq!((bar.thumb.left, bar.thumb.width), (0, 500));
        assert_eq!(bar.press(100, 795, 0), BarPress::Thumb(100));
        // Dragged by half the room: half the range; past the end: the end.
        assert_eq!(bar.drag(350, 795, 100), 500);
        assert_eq!(bar.drag(5000, 795, 100), 1000);
        assert_eq!(bar.drag(-50, 795, 100), 0);
        // Beside the thumb: 900 pixels further (nine tenths of the 1000 shown), within the range.
        assert_eq!(bar.press(800, 795, 0), BarPress::Page(900));
        assert_eq!(bar.press(800, 795, 900), BarPress::Page(1000));
    }

    #[test]
    fn bars_painted_tracks_first_then_thumbs_in_their_shades() {
        // Fitted: nothing to paint.
        let none = scroll_bars((1000, 800), (2240, 1400), PictureScale::Fit, (0, 0), 12, 3);
        assert!(none.paint(None, None).is_empty());
        let both = scroll_bars(
            (1000, 800),
            (2240, 1400),
            PictureScale::Actual,
            (0, 0),
            12,
            3,
        );
        let (across, down) = (both.across.unwrap(), both.down.unwrap());
        // Two tracks and their corner, then the thumbs over them.
        assert_eq!(
            both.paint(None, None),
            vec![
                (across.track, SCROLL_BAR_TRACK),
                (down.track, SCROLL_BAR_TRACK),
                (both.corner.unwrap(), SCROLL_BAR_TRACK),
                (across.thumb, SCROLL_BAR_THUMB),
                (down.thumb, SCROLL_BAR_THUMB),
            ]
        );
        // The one under the pointer lighter; the one dragged lighter still, whatever is under the pointer.
        let painted = both.paint(Some(Axis::Down), Some(Axis::Across));
        assert_eq!(painted[3], (across.thumb, SCROLL_BAR_THUMB_DRAGGED));
        assert_eq!(painted[4], (down.thumb, SCROLL_BAR_THUMB_HOVER));
        let painted = both.paint(Some(Axis::Across), Some(Axis::Across));
        assert_eq!(painted[3].1, SCROLL_BAR_THUMB_DRAGGED);
        // One bar: its track and thumb only.
        let wide = scroll_bars(
            (1000, 800),
            (2240, 700),
            PictureScale::Actual,
            (0, 0),
            12,
            3,
        );
        assert_eq!(wide.paint(None, None).len(), 2);
    }

    #[test]
    fn at_its_own_size_centred_where_smaller() {
        // 1280x720 in 1600x1000: centred, nothing to scroll; wider only: cropped across, centred down.
        let placed = place((1280, 720), (1600, 1000), PictureScale::Actual, (40, 40));
        assert_eq!(scroll_range((1280, 720), (1600, 1000)), (0, 0));
        assert_eq!(
            placed.dest,
            Span {
                left: 160,
                top: 140,
                width: 1280,
                height: 720
            }
        );
        assert_eq!(placed.to_screen(160, 140), (0, 0));
        assert_eq!(placed.to_screen(1439, 859), (65535, 65535));
        let wide = place((2560, 720), (1600, 1000), PictureScale::Actual, (100, 40));
        assert_eq!(
            (wide.source.left, wide.source.width, wide.dest.left),
            (100, 1600, 0)
        );
        assert_eq!(
            (wide.source.top, wide.dest.top, wide.dest.height),
            (0, 140, 720)
        );
    }
}
