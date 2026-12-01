// The put-away rail's tab (entry/src/main/ets/model/RailTab.ets), tested with Node.js and the TypeScript compiler (the
// SDK's, in ets/build-tools/ets-loader/node_modules/typescript), as the Android app's RailTabTest.kt tests RailTab.kt
// (the same cases), from the repository:
//   mkdir -p /tmp/rail_tab && cp mobile/harmony/entry/src/main/ets/model/RailTab.ets /tmp/rail_tab/RailTab.ts &&
//   cp mobile/harmony/tests/rail_tab_test.ts /tmp/rail_tab/ && node <typescript>/lib/tsc.js --strict --target es2020
//   --module commonjs /tmp/rail_tab/rail_tab_test.ts && node /tmp/rail_tab/rail_tab_test.js
import { TabEdge, TabPlace, TabPoint, TabRoom } from './RailTab';

let failures = 0;

function check(ok: boolean, what: string): void {
  if (!ok) {
    console.log(`FAILED: ${what}`);
    failures++;
  }
}

function near(a: number, b: number, tolerance: number = 1e-3): boolean {
  return Math.abs(a - b) <= tolerance;
}

function at(x: number, y: number, actual: TabPoint, what: string): void {
  check(near(actual.x, x) && near(actual.y, y), `${what}: (${actual.x}, ${actual.y}), wanted (${x}, ${y})`);
}

function place(edge: TabEdge, along: number, actual: TabPlace | null, what: string): void {
  check(actual !== null && actual.edge === edge && near(actual.along, along, 1e-4),
    `${what}: ${actual === null ? 'null' : actual.saved()}, wanted ${edge} ${along}`);
}

/** A 1000 x 500 screen, a 40 px tab sitting 10 px past the inset edge, 5 px from its corners. */
function room(width: number = 1000, height: number = 500, left: number = 0, top: number = 0, right: number = 0,
  bottom: number = 0): TabRoom {
  return new TabRoom(width, height, left, top, right, bottom, 40, 10, 5);
}

// The default: the middle of the rail's own edge, the tab's centre 10 px inside its edge (20 px half, 10 past it).
place(TabEdge.Right, 0.5, TabPlace.standard(true), 'landscape default');
place(TabEdge.Bottom, 0.5, TabPlace.standard(false), 'portrait default');
at(1000 - 30 - 20 + 10, 250, room(1000, 500, 0, 0, 30).center(TabPlace.standard(true)), 'right middle');
at(500, 500 - 20 - 20 + 10, room(1000, 500, 0, 0, 0, 20).center(TabPlace.standard(false)), 'bottom middle');
at(990, (60 + 500) / 2, room(1000, 500, 0, 60).center(TabPlace.standard(true)), 'right middle below a cutout');

// Kept as text and read back.
for (const p of [new TabPlace(TabEdge.Left, 0), new TabPlace(TabEdge.Top, 0.25), new TabPlace(TabEdge.Bottom, 1),
  new TabPlace(TabEdge.Right, 0.123456)]) {
  place(p.edge, p.along, TabPlace.parse(p.saved()), `read back ${p.saved()}`);
}
check(TabPlace.standard(true).saved() === 'right 0.5', 'saved as "right 0.5"');
for (const bad of ['', 'right', 'middle 0.5', 'left x', 'left 0.5 1', 'left NaN', 'left Infinity', 'left ']) {
  check(TabPlace.parse(bad) === null, `"${bad}" is no place`);
}
place(TabEdge.Top, 1, TabPlace.parse('top 7'), 'past the end');
place(TabEdge.Top, 0, TabPlace.parse('top -2'), 'before the start');

// Let go near a side: to that side at the same height; near the top or the bottom: there, as far along.
place(TabEdge.Left, (200 - 25) / 450, room().snap(100, 200), 'near the left');
place(TabEdge.Right, (400 - 25) / 450, room().snap(930, 400), 'near the right');
place(TabEdge.Top, (700 - 25) / 950, room().snap(700, 60), 'near the top');
place(TabEdge.Bottom, (300 - 25) / 950, room().snap(300, 420), 'near the bottom');

// The nearest edge counts from where the tab sits there: a cutout 60 px deep on the left.
place(TabEdge.Left, (50 - 25) / 450, room(1000, 500, 60).snap(70, 50), 'beside a cutout');
place(TabEdge.Top, (90 - 85) / 890, room(1000, 500, 60).snap(90, 25), 'beside a cutout, further right');

// In a corner: within the edge's reach; ties go to the right, the bottom, the left, then the top.
place(TabEdge.Left, 0, room().snap(8, 14), 'past the top left corner');
place(TabEdge.Bottom, 1, room().snap(995, 499), 'past the bottom right corner');
check(room().snap(30, 30).edge === TabEdge.Left, 'a tie of the left and the top');
check(room().snap(970, 470).edge === TabEdge.Right, 'a tie of the right and the bottom');

// A moving tab stays between its places on the four edges.
at(10, 10, room().clamp(-100, -100), 'held past the top left');
at(990, 490, room().clamp(2000, 900), 'held past the bottom right');
at(300, 200, room().clamp(300, 200), 'held inside');
at(70, 990, room(1000, 1000, 60, 0, 50).clamp(0, 2000), 'held past the bottom left, a cutout on the left');

// A room too small for the tab: its middle.
at(20, 10, room(40, 30).center(new TabPlace(TabEdge.Top, 0)), 'small, the top');
at(10, 15, room(40, 30).center(new TabPlace(TabEdge.Left, 1)), 'small, the left');
place(TabEdge.Left, 0.5, room(40, 30).snap(0, 15), 'small, let go');

// Turned: the same share of the edge.
const turned = room(2400, 1080, 90).snap(2330, 900);
place(TabEdge.Right, (900 - 25) / 1030, turned, 'on its side');
at(1080 - 10, 90 + 25 + turned.along * 2200, room(1080, 2400, 0, 90, 0, 60).center(turned), 'turned upright');

// Every place leaves the tab whole along its edge, 30 of its 40 px inside across, and stays where it is let go.
let seed = 7;
function random(): number {
  seed = (seed * 1103515245 + 12345) % 2147483648;
  return seed / 2147483648;
}
for (let i = 0; i < 2000; i++) {
  const r = room(400 + random() * 2400, 400 + random() * 2400, random() * 120, random() * 120, random() * 120,
    random() * 120);
  const p = r.snap(random() * 3200 - 200, random() * 3200 - 200);
  const c = r.center(p);
  const what = `room ${r.width} x ${r.height}, ${p.saved()}`;
  check(p.along >= 0 && p.along <= 1, what);
  if (p.edge === TabEdge.Left || p.edge === TabEdge.Right) {
    check(c.y - 20 >= r.top + 5 - 1e-3 && c.y + 20 <= r.height - r.bottom - 5 + 1e-3, `${what}: along`);
    const inner = p.edge === TabEdge.Left ? c.x + 20 - r.left : r.width - r.right - (c.x - 20);
    check(near(inner, 30), `${what}: across`);
  } else {
    check(c.x - 20 >= r.left + 5 - 1e-3 && c.x + 20 <= r.width - r.right - 5 + 1e-3, `${what}: along`);
    const inner = p.edge === TabEdge.Top ? c.y + 20 - r.top : r.height - r.bottom - (c.y - 20);
    check(near(inner, 30), `${what}: across`);
  }
  const again = r.snap(c.x, c.y);
  check(again.edge === p.edge && near(again.along, p.along), `${what}: let go where it is`);
}

console.log(failures === 0 ? 'RAIL_TAB_PASS' : `RAIL_TAB_FAIL ${failures}`);
