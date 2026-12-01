/*
 * Where the put-away rail's magpie tab sits and where a drag of it ends (the Android app's RailTab.kt, the same
 * rules): an edge of the screen and a share of it, the nearest edge taken when it is let go.
 */

/** The screen's edge the put-away rail's tab sits on. */
export enum TabEdge { Left = 'left', Top = 'top', Right = 'right', Bottom = 'bottom' }

/** The left or the right side: the tab's place along it goes from top to bottom. */
function sideways(edge: TabEdge): boolean {
  return edge === TabEdge.Left || edge === TabEdge.Right;
}

function within(value: number, low: number, high: number): number {
  return Math.min(Math.max(value, low), high);
}

/** A point (vp). */
export class TabPoint {
  x: number = 0;
  y: number = 0;

  constructor(x: number, y: number) {
    this.x = x;
    this.y = y;
  }
}

/**
 * Where the tab sits: an edge and how far along it, 0..1 (left to right along the top and the bottom, top to bottom
 * along the sides). Kept for portrait and landscape each, as text ("right 0.5", as the Android app keeps it).
 */
export class TabPlace {
  edge: TabEdge = TabEdge.Right;
  along: number = 0.5;

  constructor(edge: TabEdge, along: number) {
    this.edge = edge;
    this.along = within(along, 0, 1);
  }

  saved(): string {
    return `${this.edge} ${this.along}`;
  }

  /** Where it sits until it is moved: the middle of the rail's own edge (the right in landscape, else the bottom). */
  static standard(landscape: boolean): TabPlace {
    return new TabPlace(landscape ? TabEdge.Right : TabEdge.Bottom, 0.5);
  }

  /** A kept place, or null when there is none or it cannot be read. */
  static parse(saved: string): TabPlace | null {
    const parts = saved.trim().split(' ');
    if (parts.length !== 2) {
      return null;
    }
    const edges: Array<TabEdge> = [TabEdge.Left, TabEdge.Top, TabEdge.Right, TabEdge.Bottom];
    const edge = edges.find((e: TabEdge) => e === parts[0]);
    const along = Number(parts[1]);
    if (edge === undefined || parts[1].length === 0 || !Number.isFinite(along)) {
      return null;
    }
    return new TabPlace(edge, along);
  }
}

/**
 * The room the tab moves in, in vp: the session's view (`width` x `height`) and the insets the tab keeps clear of
 * (`left`, `top`, `right`, `bottom`: the display's cutouts), the tab `size` across, how far it sits past that edge
 * (`out`, less than half its size, so most of it stays to be tapped), and how far it keeps from the corners along an
 * edge (`margin`: a screen's rounded corners). Any place on any edge leaves the whole visible part of the tab inside,
 * whatever the size and the insets are now (after the phone turned or the window changed size).
 */
export class TabRoom {
  width: number;
  height: number;
  left: number;
  top: number;
  right: number;
  bottom: number;
  size: number;
  out: number;
  margin: number;

  constructor(width: number, height: number, left: number, top: number, right: number, bottom: number, size: number,
    out: number, margin: number) {
    this.width = width;
    this.height = height;
    this.left = left;
    this.top = top;
    this.right = right;
    this.bottom = bottom;
    this.size = size;
    this.out = out;
    this.margin = margin;
  }

  /** The tab's centre across an edge: on the inset edge, moved `out` past it. */
  private across(edge: TabEdge): number {
    const half = this.size / 2;
    switch (edge) {
      case TabEdge.Left:
        return this.left + half - this.out;
      case TabEdge.Top:
        return this.top + half - this.out;
      case TabEdge.Right:
        return this.width - this.right - half + this.out;
      default:
        return this.height - this.bottom - half + this.out;
    }
  }

  /** The range of the tab's centre along an edge, [start, end] (its middle only when the room is too small). */
  private span(edge: TabEdge): Array<number> {
    const half = this.size / 2;
    const start = sideways(edge) ? this.top + half + this.margin : this.left + half + this.margin;
    const end = sideways(edge) ? this.height - this.bottom - half - this.margin :
      this.width - this.right - half - this.margin;
    return end >= start ? [start, end] : [(start + end) / 2, (start + end) / 2];
  }

  /** The tab's centre at `place`. */
  center(place: TabPlace): TabPoint {
    const span = this.span(place.edge);
    const along = span[0] + (span[1] - span[0]) * within(place.along, 0, 1);
    const across = this.across(place.edge);
    return sideways(place.edge) ? new TabPoint(across, along) : new TabPoint(along, across);
  }

  /** The tab's centre while a finger moves it: anywhere between where it would sit on each of the four edges. */
  clamp(x: number, y: number): TabPoint {
    const minX = this.across(TabEdge.Left);
    const maxX = this.across(TabEdge.Right);
    const minY = this.across(TabEdge.Top);
    const maxY = this.across(TabEdge.Bottom);
    return new TabPoint(maxX >= minX ? within(x, minX, maxX) : (minX + maxX) / 2,
      maxY >= minY ? within(y, minY, maxY) : (minY + maxY) / 2);
  }

  /**
   * Where the tab let go with its centre at (`x`, `y`) goes: the nearest place it can sit on any edge, so it keeps
   * its position along that edge and slides the least. Ties go to the right, the bottom, the left, then the top.
   */
  snap(x: number, y: number): TabPlace {
    let best = TabPlace.standard(true);
    let bestDistance = Number.MAX_VALUE;
    const edges: Array<TabEdge> = [TabEdge.Right, TabEdge.Bottom, TabEdge.Left, TabEdge.Top];
    for (const edge of edges) {
      const span = this.span(edge);
      const along = within(sideways(edge) ? y : x, span[0], span[1]);
      const across = this.across(edge);
      const distance = sideways(edge) ? Math.hypot(x - across, y - along) : Math.hypot(x - along, y - across);
      if (distance < bestDistance) {
        bestDistance = distance;
        const length = span[1] - span[0];
        best = new TabPlace(edge, length > 0 ? (along - span[0]) / length : 0.5);
      }
    }
    return best;
  }
}
