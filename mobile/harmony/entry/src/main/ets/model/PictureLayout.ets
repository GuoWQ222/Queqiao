/** A rectangle: left, top, width, height (in vp). */
export class Box {
  left: number = 0;
  top: number = 0;
  width: number = 0;
  height: number = 0;

  static of(left: number, top: number, width: number, height: number): Box {
    const a = new Box();
    a.left = left;
    a.top = top;
    a.width = width;
    a.height = height;
    return a;
  }
}

/**
 * Where the PC's picture goes in the session view (the Android app's PictureLayout.kt): fitted whole (its aspect kept,
 * centred), then zoomed about its centre and moved with two fingers. The XComponent the decoder draws on is placed
 * there ([shown]), and a touch is mapped back through the same rectangle ([toRemote]), so the point under the finger
 * is the point the PC gets.
 */
export class PictureLayout {
  viewWidth: number = 0;
  viewHeight: number = 0;
  /** The picture's size from the decoder, 0 until the first frame (then a 16:9 picture is assumed). */
  pictureWidth: number = 0;
  pictureHeight: number = 0;
  /** 1 = fitted. */
  zoom: number = 1;
  /** The zoomed picture's offset from its centred place. */
  panX: number = 0;
  panY: number = 0;

  /** The fitted picture at zoom 1. */
  fitted(): Box {
    const pw = this.pictureWidth > 0 ? this.pictureWidth : 16;
    const ph = this.pictureHeight > 0 ? this.pictureHeight : 9;
    const scale = Math.min(this.viewWidth / pw, this.viewHeight / ph);
    const w = pw * scale;
    const h = ph * scale;
    return Box.of((this.viewWidth - w) / 2, (this.viewHeight - h) / 2, w, h);
  }

  /** Where the picture is now (zoomed and moved); parts may lie outside the view. */
  shown(): Box {
    const f = this.fitted();
    const w = f.width * this.zoom;
    const h = f.height * this.zoom;
    return Box.of(f.left - (w - f.width) / 2 + this.panX, f.top - (h - f.height) / 2 + this.panY, w, h);
  }

  /** Keeps the zoomed picture over the view: no empty band where the picture could cover it. */
  clampPan(): void {
    const f = this.fitted();
    const w = f.width * this.zoom;
    const h = f.height * this.zoom;
    const limitX = Math.max(0, (w - this.viewWidth) / 2);
    const limitY = Math.max(0, (h - this.viewHeight) / 2);
    this.panX = Math.min(limitX, Math.max(-limitX, this.panX));
    this.panY = Math.min(limitY, Math.max(-limitY, this.panY));
    if (w <= this.viewWidth) {
      this.panX = 0;
    }
    if (h <= this.viewHeight) {
      this.panY = 0;
    }
  }

  /**
   * The point of the picture at the view's centre, 0..1 each way: with `zoom`, where the picture is, in a form that
   * holds for another view or picture size (the zoom kept for the next session with that PC; a new picture size).
   */
  centre(): Array<number> {
    const s = this.shown();
    if (s.width <= 0 || s.height <= 0) {
      return [0.5, 0.5];
    }
    return [Math.min(1, Math.max(0, (this.viewWidth / 2 - s.left) / s.width)),
      Math.min(1, Math.max(0, (this.viewHeight / 2 - s.top) / s.height))];
  }

  /** Zoomed to `zoom` (1..5) with the picture's point `cx`, `cy` (0..1) at the view's centre, then kept in view. */
  zoomAt(zoom: number, cx: number, cy: number): void {
    this.zoom = Math.min(5, Math.max(1, zoom));
    const f = this.fitted();
    // Centred, the picture's middle is at the view's: moving it by (0.5 - c) of its size brings c there.
    this.panX = f.width * this.zoom * (0.5 - Math.min(1, Math.max(0, cx)));
    this.panY = f.height * this.zoom * (0.5 - Math.min(1, Math.max(0, cy)));
    this.clampPan();
  }

  /** A view point on the remote screen, 0..1 each way (a point beside the picture goes to its nearest edge). */
  toRemote(x: number, y: number): Array<number> {
    const s = this.shown();
    if (s.width <= 0 || s.height <= 0) {
      return [0.5, 0.5];
    }
    return [Math.min(1, Math.max(0, (x - s.left) / s.width)), Math.min(1, Math.max(0, (y - s.top) / s.height))];
  }
}
