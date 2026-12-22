//! Routing for clipped cables: straight through clips, rounded corners between them.

// straight through every clip channel, picking each channel's direction for the
// whole cable at once. between clips: straight runs with rounded corners (L, Z, U)
// or a small S-bend. jacks get a soft sagging curve. a jack behind its channel
// never makes the cable double back: it goes out the far side and U-turns round
// the clip's end, and slots of one clip share the turn centre so loops nest.

use std::collections::HashMap;

use egui::{Pos2, Vec2};

// ---- route types ----

/// Corner radius between clips, in base px (times rack scale).
pub const CORNER_R: f32 = 16.0;

/// U-turn radius round a clip's end (base px), for the slot right at that end.
pub const UTURN_R: f32 = 3.0 * CORNER_R;

/// (pos, channel dir with length = half the run, zero for jack/free point, distance to each clip end).
// clip ends are [towards bar, towards -bar], bar = (-d.y, d.x) normalised
pub type RoutePt = (Pos2, Vec2, [f32; 2]);

#[derive(Clone, Copy, Debug)]
enum Node {
    Jack(Pos2),
    // a point the cable passes through, e.g. held by the pointer
    Free(Pos2, Vec2),
    // centre, unit axis, half run, clip end distances
    Stop(Pos2, Vec2, f32, [f32; 2]),
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Seg {
    // through a clip channel, never bent
    Locked,
    // between clips, ends can be rounded into corners
    Free,
    SBend,
}

/// Screen polyline of one clipped cable: start jack, stops..., end jack.
pub fn route_path(route: &[RoutePt], scale: f32) -> Vec<Pos2> {
    route_paths(&[route], scale).pop().unwrap_or_default()
}

/// Polylines for several cables; ones sharing two clips run side by side as a bundle.
pub fn route_paths(routes: &[&[RoutePt]], scale: f32) -> Vec<Vec<Pos2>> {
    let r = CORNER_R * scale;
    let plans: Vec<Vec<Plan>> = routes.iter().map(|rt| plan(rt, r, scale)).collect();
    let mut bundles: HashMap<LinkKey, Bundle> = HashMap::new();
    for chains in &plans {
        for c in chains {
            for i in 1..c.stops.len() {
                let l = link_frame(c, i, scale);
                let b = bundles.entry(l.key).or_insert_with(|| Bundle::new(l.s, l.u, l.e, l.v));
                b.add(l.os, l.oe);
            }
        }
    }
    let centre: HashMap<LinkKey, Centre> = bundles.into_iter().map(|(k, b)| (k, b.centre(r))).collect();
    plans
        .iter()
        .map(|chains| {
            let mut out = Vec::new();
            for c in chains {
                let links: Vec<Link> = (1..c.stops.len())
                    .map(|i| {
                        let l = link_frame(c, i, scale);
                        match centre.get(&l.key) {
                            Some(cl) => cl.cable_link(l.os, l.oe, l.rev),
                            None => Link::SBend,
                        }
                    })
                    .collect();
                append(&mut out, draw_chain(c, &links, r, scale));
            }
            out
        })
        .collect()
}

// one stretch between two terminals (jacks / free points) and its clip stops
struct Plan {
    a: Node,
    b: Node,
    stops: Vec<(Pos2, Vec2, f32, [f32; 2])>,
    dirs: Vec<Vec2>,
}

fn plan(route: &[RoutePt], r: f32, scale: f32) -> Vec<Plan> {
    let n = route.len();
    if n < 2 {
        return Vec::new();
    }
    let nodes: Vec<Node> = (0..n)
        .map(|i| {
            let (p, d, ends) = route[i];
            if i == 0 || i == n - 1 {
                Node::Jack(p)
            } else if d.length() < 1e-3 {
                let t = (route[i + 1].0 - route[i - 1].0).normalized();
                Node::Free(p, if t.is_finite() { t } else { Vec2::X })
            } else {
                Node::Stop(p, d.normalized(), d.length(), ends)
            }
        })
        .collect();
    let mut out = Vec::new();
    let mut start = 0;
    for i in 1..n {
        if matches!(nodes[i], Node::Stop(..)) {
            continue;
        }
        let seg = &nodes[start..=i];
        let stops: Vec<(Pos2, Vec2, f32, [f32; 2])> = seg[1..seg.len() - 1]
            .iter()
            .filter_map(|n| match *n {
                Node::Stop(c, ax, h, e) => Some((c, ax, h, e)),
                _ => None,
            })
            .collect();
        let (a, b) = (seg[0], seg[seg.len() - 1]);
        let dirs = if stops.is_empty() {
            Vec::new()
        } else {
            choose_signs(pos(a), &stops, pos(b), r, scale).iter().zip(&stops).map(|(&sg, s)| s.1 * sg).collect()
        };
        out.push(Plan { a, b, stops, dirs });
        start = i;
    }
    out
}

// ---- bundles ----

fn left(d: Vec2) -> Vec2 {
    Vec2::new(-d.y, d.x)
}

// both link ends (clip middles, rounded) and headings, in canonical order so
// cables running either way land in the same bundle
type LinkKey = [i32; 8];

// link from stop i-1 to stop i in the bundle's canonical frame. os/oe are the
// cable's offsets left of the heading, rev = runs the canonical way backwards
struct LinkFrame {
    key: LinkKey,
    s: Pos2,
    u: Vec2,
    e: Pos2,
    v: Vec2,
    os: f32,
    oe: f32,
    rev: bool,
}

// `scale`: screen px per base px. Links are matched in base px, so the same ones
// bundle at every zoom
fn link_frame(c: &Plan, i: usize, scale: f32) -> LinkFrame {
    let (p, q) = (c.stops[i - 1], c.stops[i]);
    let (dp, dq) = (c.dirs[i - 1], c.dirs[i]);
    // centre line of the clip through all its slots
    let mid = |s: (Pos2, Vec2, f32, [f32; 2])| s.0 + left(s.1) * (s.3[0] - s.3[1]) * 0.5;
    let (xs, xe) = (p.0 + dp * p.2, q.0 - dq * q.2);
    let (bs, be) = (mid(p) + dp * p.2, mid(q) - dq * q.2);
    let k = |a: Pos2, u: Vec2, b: Pos2, v: Vec2| -> LinkKey {
        let i = |x: f32| (x / scale).round() as i32;
        let d = |x: f32| (x * 64.0).round() as i32;
        [i(a.x), i(a.y), d(u.x), d(u.y), i(b.x), i(b.y), d(v.x), d(v.y)]
    };
    let fwd = k(bs, dp, be, dq);
    let bwd = k(be, -dq, bs, -dp);
    let (key, s, u, e, v, x0, x1, rev) = if fwd <= bwd { (fwd, bs, dp, be, dq, xs, xe, false) } else { (bwd, be, -dq, bs, -dp, xe, xs, true) };
    LinkFrame { key, s, u, e, v, os: (x0 - s).dot(left(u)), oe: (x1 - e).dot(left(v)), rev }
}

struct Bundle {
    s: Pos2,
    u: Vec2,
    e: Pos2,
    v: Vec2,
    offs: Vec<(f32, f32)>,
}

impl Bundle {
    fn new(s: Pos2, u: Vec2, e: Pos2, v: Vec2) -> Self {
        Bundle { s, u, e, v, offs: Vec::new() }
    }

    fn add(&mut self, os: f32, oe: f32) {
        self.offs.push((os, oe));
    }

    // corners wide enough that the innermost cable still gets a full radius
    fn centre(&self, r: f32) -> Centre {
        let mid = |f: fn(&(f32, f32)) -> f32| {
            let lo = self.offs.iter().map(f).fold(f32::MAX, f32::min);
            let hi = self.offs.iter().map(f).fold(f32::MIN, f32::max);
            (lo + hi) * 0.5
        };
        let (cs, ce) = (mid(|o| o.0), mid(|o| o.1));
        let spread = self.offs.iter().map(|o| (o.0 - cs).abs().max((o.1 - ce).abs())).fold(0.0, f32::max);
        let rad = r + spread;
        let s = self.s + left(self.u) * cs;
        let e = self.e + left(self.v) * ce;
        Centre { s, e, cs, ce, rad, corners: connect(s, self.u, e, self.v, rad).corners }
    }
}

struct Centre {
    s: Pos2,
    e: Pos2,
    cs: f32,
    ce: f32,
    rad: f32,
    // None = S-bend, the clips are nearly in line
    corners: Option<Vec<Pos2>>,
}

enum Link {
    SBend,
    // empty = dead straight
    Corners(Vec<(Pos2, f32)>),
}

impl Centre {
    // one cable parallel to the middle line, corners concentric with it
    // (tighter on the inside of a turn, wider outside)
    fn cable_link(&self, os: f32, oe: f32, rev: bool) -> Link {
        let (os, oe) = (os - self.cs, oe - self.ce);
        let Some(corners) = &self.corners else { return Link::SBend };
        if corners.is_empty() {
            return if (os - oe).abs() < 0.5 { Link::Corners(Vec::new()) } else { Link::SBend };
        }
        let mut pts = vec![self.s];
        pts.extend(corners.iter().copied());
        pts.push(self.e);
        let m = pts.len() - 1; // segments
        let d: Vec<Vec2> = (0..m).map(|k| (pts[k + 1] - pts[k]).normalized()).collect();
        let off = |k: usize| if k == 0 { os } else if k == m - 1 { oe } else { (os + oe) * 0.5 };
        let mut out: Vec<(Pos2, f32)> = (1..m)
            .map(|k| {
                let (d0, d1) = (d[k - 1], d[k]);
                let a = pts[k - 1] + left(d0) * off(k - 1);
                let b = pts[k] + left(d1) * off(k);
                let cross = d0.x * d1.y - d0.y * d1.x;
                let at = if cross.abs() < 1e-4 {
                    pts[k] + left(d1) * off(k)
                } else {
                    // a + d0 * t on the line through b along d1
                    let t = ((b - a).x * d1.y - (b - a).y * d1.x) / cross;
                    a + d0 * t
                };
                let o = (off(k - 1) + off(k)) * 0.5;
                let rad = if cross > 0.0 { self.rad - o } else { self.rad + o };
                (at, rad.max(1.0))
            })
            .collect();
        if rev {
            out.reverse();
        }
        Link::Corners(out)
    }
}

fn append(out: &mut Vec<Pos2>, pts: Vec<Pos2>) {
    for p in pts {
        if out.last().is_none_or(|q| (*q - p).length_sq() > 0.01) {
            out.push(p);
        }
    }
}

// ---- drawing ----

fn draw_chain(c: &Plan, links: &[Link], r: f32, scale: f32) -> Vec<Pos2> {
    let (a, b, stops, dirs) = (c.a, c.b, &c.stops, &c.dirs);
    if stops.is_empty() {
        return terminal_cubic(a, None, b, None, scale, false);
    }
    let entry = |i: usize| stops[i].0 - dirs[i] * stops[i].2;
    let exit = |i: usize| stops[i].0 + dirs[i] * stops[i].2;

    // the orthogonal run from the first channel entry to the last exit
    let mut verts = vec![entry(0), exit(0)];
    let mut radii = vec![r, r];
    let mut segs = vec![Seg::Locked];
    for i in 1..stops.len() {
        match &links[i - 1] {
            Link::SBend => segs.push(Seg::SBend),
            Link::Corners(corners) => {
                for &(p, rad) in corners {
                    verts.push(p);
                    radii.push(rad);
                    segs.push(Seg::Free);
                }
                segs.push(Seg::Free);
            }
        }
        verts.extend([entry(i), exit(i)]);
        radii.extend([r, r]);
        segs.push(Seg::Locked);
    }
    clean(&mut verts, &mut segs, &mut radii);

    let k = stops.len() - 1;
    // a terminal not clearly ahead of its channel: carry on through and
    // U-turn round the clip's end instead of doubling back
    let behind = |t: Node, p: Pos2, d: Vec2| (pos(t) - p).dot(d) < r;
    let mut out = if behind(a, entry(0), -dirs[0]) {
        let mut u = uturn(entry(0), -dirs[0], stops[0].1, stops[0].3, a, r, scale);
        u.reverse();
        u
    } else {
        terminal_cubic(a, None, Node::Jack(entry(0)), Some(dirs[0]), scale, true)
    };
    append(&mut out, fillet(&verts, &segs, &radii));
    if behind(b, exit(k), dirs[k]) {
        append(&mut out, uturn(exit(k), dirs[k], stops[k].1, stops[k].3, b, r, scale));
    } else {
        append(&mut out, terminal_cubic(Node::Jack(exit(k)), Some(dirs[k]), b, None, scale, true));
    }
    out
}

// (side, radius, rough length) for the shorter way round the clip. measured
// from the clip's end, not the slot, so neighbouring slots agree and nest
fn uturn_side(p: Pos2, ax: Vec2, ends: [f32; 2], tp: Pos2, scale: f32) -> (Vec2, f32, f32) {
    let bar = Vec2::new(-ax.y, ax.x);
    [(bar, ends[0]), (-bar, ends[1])]
        .into_iter()
        .map(|(s, e)| {
            let r0 = UTURN_R * scale;
            (s, r0 + e, std::f32::consts::PI * r0 + (tp - (p + s * (e + 2.0 * r0))).length())
        })
        .min_by(|x, y| x.2.total_cmp(&y.2))
        .unwrap_or((bar, UTURN_R * scale, 0.0))
}

// straight on a corner radius, half circle round the clip's end, back
// alongside it, then a soft curve to the terminal behind
fn uturn(p: Pos2, dir: Vec2, ax: Vec2, ends: [f32; 2], t: Node, r: f32, scale: f32) -> Vec<Pos2> {
    let lead = r;
    let tp = pos(t);
    let along = (tp - p).dot(dir);
    // run back up until the terminal is a corner radius ahead, never past the turn
    let back = (lead - along - r).clamp(0.0, lead);
    let (side, rad, _) = uturn_side(p, ax, ends, tp, scale);
    let p1 = p + dir * lead;
    let centre = p1 + side * rad;
    let mut out = vec![p, p1];
    let steps = ((std::f32::consts::PI / 6f32.to_radians()).ceil() as usize).max(2);
    for k in 1..=steps {
        let th = std::f32::consts::PI * k as f32 / steps as f32;
        out.push(centre - side * rad * th.cos() + dir * rad * th.sin());
    }
    let q = p1 + side * 2.0 * rad;
    let q2 = q - dir * back;
    append(&mut out, vec![q2]);
    append(&mut out, terminal_cubic(Node::Jack(q2), Some(-dir), t, None, scale, false));
    out
}

fn pos(n: Node) -> Pos2 {
    match n {
        Node::Jack(p) | Node::Free(p, _) | Node::Stop(p, ..) => p,
    }
}

// soft curve. ta/tb are fixed channel tangents; otherwise a jack aims at the
// other end and sags, a free point keeps its own tangent. `snug`: straight out of
// a clip, a jack close ahead and well aside may be turned onto closely
fn terminal_cubic(a: Node, ta: Option<Vec2>, b: Node, tb: Option<Vec2>, scale: f32, snug: bool) -> Vec<Pos2> {
    let (pa, pb) = (pos(a), pos(b));
    let len = (pb - pa).length();
    if len < 0.5 {
        return vec![pa, pb];
    }
    let arm = (len * 0.5).max(12.0 * scale);
    let r = CORNER_R * scale;
    // channel handle grows with how far ahead the jack is, a bit with sideways.
    // capped when behind so it bends round close to the clip, not far out, and
    // when the jack is close ahead but well off to the side (a clip near it, as in
    // a gutter) so the curve turns onto the jack, not past it and back. That cap
    // is full up to 2.5 radii ahead and fades out by 4 (and in from half a radius
    // aside to one) rather than switching off: on the 16 px grid a jack often sits
    // right at the line, and a switch there flips the curve as the zoom changes
    let ch_arm = |t: Vec2, ahead: f32| {
        let side = ((pb - pa) - t * ahead).length();
        let a = (ahead.abs() * 0.6 + side * 0.2).clamp(2.5 * r, arm.max(2.5 * r));
        t * if ahead < 0.0 {
            a.min(3.5 * r)
        } else if snug {
            let w = ((4.0 * r - ahead) / (1.5 * r)).clamp(0.0, 1.0) * ((side - 0.5 * r) / (0.5 * r)).clamp(0.0, 1.0);
            a + (ahead.max(0.5 * r).min(a) - a) * w
        } else {
            a
        }
    };
    let jack_arm = (len * 0.35).max(12.0 * scale);
    let sag = Vec2::new(0.0, (3.0 * scale + len * 0.1).min(40.0 * scale));
    // fixed handles first, then the jack ends aim at them
    let fixed_a = match (ta, a) {
        (Some(t), _) => Some(pa + ch_arm(t, (pb - pa).dot(t))),
        (None, Node::Free(_, t)) => Some(pa + t * arm),
        _ => None,
    };
    let fixed_b = match (tb, b) {
        (Some(t), _) => Some(pb - ch_arm(t, (pb - pa).dot(t))),
        (None, Node::Free(_, t)) => Some(pb - t * arm),
        _ => None,
    };
    let c1 = fixed_a.unwrap_or_else(|| pa + (fixed_b.unwrap_or(pb) - pa).normalized() * jack_arm + sag);
    let c2 = fixed_b.unwrap_or_else(|| pb + (fixed_a.unwrap_or(pa) - pb).normalized() * jack_arm + sag);
    sample_cubic([pa, c1, c2, pb], 20)
}

fn sample_cubic([p0, p1, p2, p3]: [Pos2; 4], steps: usize) -> Vec<Pos2> {
    (0..=steps)
        .map(|i| {
            let t = i as f32 / steps as f32;
            let u = 1.0 - t;
            let w = [u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t];
            Pos2::new(
                w[0] * p0.x + w[1] * p1.x + w[2] * p2.x + w[3] * p3.x,
                w[0] * p0.y + w[1] * p1.y + w[2] * p2.y + w[3] * p3.y,
            )
        })
        .collect()
}

// ---- direction choice ----

// +1 / -1 along each stop's axis, minimising total turning (dp over the stops)
fn choose_signs(a: Pos2, stops: &[(Pos2, Vec2, f32, [f32; 2])], b: Pos2, r: f32, scale: f32) -> Vec<f32> {
    const S: [f32; 2] = [1.0, -1.0];
    let entry = |i: usize, s: usize| stops[i].0 - stops[i].1 * S[s] * stops[i].2;
    let exit = |i: usize, s: usize| stops[i].0 + stops[i].1 * S[s] * stops[i].2;
    // terminal behind the channel: costs the U-turn round the clip's end, less the
    // straight cable it replaces, and its half turn as much as two corners between
    // clips cost (see `route_cost`): left out, a loop round a clip came out as cheap
    // as passing it the other way with a corner or two more
    let behind = |i: usize, p: Pos2, t: Pos2, ahead: f32| {
        if ahead >= r {
            return 0.0;
        }
        // measured from the clip's middle so all its slots agree
        let (ax, e) = (stops[i].1, stops[i].3);
        let mid = p + Vec2::new(-ax.y, ax.x) * (e[0] - e[1]) * 0.5;
        uturn_side(p, ax, e, t, scale).2 + 2.0 * r - (t - mid).length() + std::f32::consts::PI * r * 3.0
    };
    let k = stops.len();
    let mut cost = vec![[0.0f32; 2]; k];
    let mut from = vec![[0usize; 2]; k];
    for s in 0..2 {
        cost[0][s] = behind(0, entry(0, s), a, (entry(0, s) - a).dot(stops[0].1 * S[s]));
    }
    for i in 1..k {
        for s in 0..2 {
            let (best, p) = (0..2)
                .map(|p| (cost[i - 1][p] + connect(exit(i - 1, p), stops[i - 1].1 * S[p], entry(i, s), stops[i].1 * S[s], r).cost, p))
                .min_by(|x, y| x.0.total_cmp(&y.0))
                .unwrap_or((0.0, 0));
            cost[i][s] = best;
            from[i][s] = p;
        }
    }
    let end = |s: usize| cost[k - 1][s] + behind(k - 1, exit(k - 1, s), b, (b - exit(k - 1, s)).dot(stops[k - 1].1 * S[s]));
    let mut s = if end(1) < end(0) { 1 } else { 0 };
    let mut signs = vec![0.0; k];
    for i in (0..k).rev() {
        signs[i] = S[s];
        s = from[i][s];
    }
    signs
}

// ---- connecting clips ----

// corners None = S-bend
struct Conn {
    corners: Option<Vec<Pos2>>,
    cost: f32,
}

// straight, S-bend for a small sideways offset, else cheapest orthogonal route
// Costs closer than this (in corner radii) are a tie, kept by the first shape tried:
// equal shapes differ only by rounding, which changes with the zoom, and the cable
// would flip between them as it zooms
const TIE: f32 = 0.02;

fn connect(p: Pos2, u: Vec2, q: Pos2, v: Vec2, r: f32) -> Conn {
    let d = q - p;
    let f = d.dot(u);
    let side = d - u * f;
    if u.dot(v) > 0.99 && f > 0.0 {
        let l = side.length();
        if l < 0.5 {
            return Conn { corners: Some(Vec::new()), cost: f };
        }
        if l < 2.0 * r && f >= 2.0 * l {
            return Conn { corners: None, cost: f + l * 2.0 };
        }
    }
    let mut best: Option<(f32, Vec<Pos2>)> = None;
    for sp in [r, 0.0] {
        for sq in [r, 0.0] {
            let p1 = p + u * sp;
            let q1 = q - v * sq;
            let (xs, ys) = ([p1.x, q1.x], [p1.y, q1.y]);
            let lo_hi = |a: [f32; 2]| (a[0].min(a[1]), a[0].max(a[1]));
            let (x0, x1) = lo_hi(xs);
            let (y0, y1) = lo_hi(ys);
            // a Z costs the same wherever its middle run goes: the halfway one comes
            // first, so it's the one kept (see `TIE`)
            let (mx, my) = ((x0 + x1) * 0.5, (y0 + y1) * 0.5);
            let mut pats: Vec<Vec<Pos2>> = vec![
                vec![Pos2::new(mx, p1.y), Pos2::new(mx, q1.y)],
                vec![Pos2::new(p1.x, my), Pos2::new(q1.x, my)],
                vec![Pos2::new(q1.x, p1.y)],
                vec![Pos2::new(p1.x, q1.y)],
            ];
            for mx in [x1 + 2.0 * r, x0 - 2.0 * r] {
                pats.push(vec![Pos2::new(mx, p1.y), Pos2::new(mx, q1.y)]);
            }
            for my in [y1 + 2.0 * r, y0 - 2.0 * r] {
                pats.push(vec![Pos2::new(p1.x, my), Pos2::new(q1.x, my)]);
            }
            for pat in pats {
                let mut verts = vec![p - u, p, p1];
                verts.extend(pat);
                verts.extend([q1, q, q + v]);
                let mut segs = vec![Seg::Free; verts.len() - 1];
                segs[0] = Seg::Locked;
                *segs.last_mut().unwrap() = Seg::Locked;
                let mut radii = vec![r; verts.len()];
                clean(&mut verts, &mut segs, &mut radii);
                // stops all but touching: nothing left between them to shape
                if verts.len() < 4 {
                    continue;
                }
                if let Some(c) = route_cost(&verts, &segs, r) {
                    if best.as_ref().is_none_or(|b| c < b.0 - TIE * r) {
                        best = Some((c, verts[2..verts.len() - 2].to_vec()));
                    }
                }
            }
        }
    }
    match best {
        Some((cost, corners)) => Conn { corners: Some(corners), cost },
        None => Conn { corners: Some(Vec::new()), cost: 1e6 },
    }
}

// drop zero-length stretches and merge straight-on vertices. radii kept in step
fn clean(verts: &mut Vec<Pos2>, segs: &mut Vec<Seg>, radii: &mut Vec<f32>) {
    let mut i = 0;
    while i < segs.len() {
        if segs[i] == Seg::Free && (verts[i + 1] - verts[i]).length_sq() < 0.01 && verts.len() > 2 {
            if i + 1 == verts.len() - 1 {
                verts.remove(i);
                radii.remove(i);
                segs.remove(i);
                // the previous stretch now ends at the last vertex
            } else {
                verts.remove(i + 1);
                radii.remove(i + 1);
                segs.remove(i);
            }
            continue;
        }
        i += 1;
    }
    let mut i = 1;
    while i + 1 < verts.len() {
        if segs[i - 1] == Seg::Free && segs[i] == Seg::Free {
            let a = (verts[i] - verts[i - 1]).normalized();
            let b = (verts[i + 1] - verts[i]).normalized();
            if a.dot(b) > 0.999 {
                verts.remove(i);
                radii.remove(i);
                segs.remove(i);
                continue;
            }
        }
        i += 1;
    }
}

// an S-bend uses its neighbours' heading
fn seg_dir(verts: &[Pos2], segs: &[Seg], i: usize) -> Vec2 {
    if segs[i] == Seg::SBend {
        let prev = if i > 0 { Some(verts[i] - verts[i - 1]) } else { None };
        if let Some(d) = prev.filter(|d| d.length_sq() > 0.0) {
            return d.normalized();
        }
    }
    (verts[i + 1] - verts[i]).normalized()
}

// (radius, tangent length, in dir, out dir), None if no turn
fn corner_at(verts: &[Pos2], segs: &[Seg], i: usize, r: f32) -> Option<(f32, f32, Vec2, Vec2)> {
    let din = seg_dir(verts, segs, i - 1);
    let dout = seg_dir(verts, segs, i);
    let phi = din.dot(dout).clamp(-1.0, 1.0).acos();
    if phi < 0.01 {
        return None;
    }
    let is_corner = |j: usize| -> bool {
        j > 0 && j + 1 < verts.len() && seg_dir(verts, segs, j - 1).dot(seg_dir(verts, segs, j)) < 0.9999
    };
    let avail = |seg: usize, other: usize| -> f32 {
        if segs[seg] != Seg::Free {
            return 0.0;
        }
        let len = (verts[seg + 1] - verts[seg]).length();
        if is_corner(other) { len * 0.5 } else { len }
    };
    let tl_max = avail(i - 1, i - 1).min(avail(i, i + 1));
    let tan = (phi * 0.5).tan();
    let rad = if tan > 1e3 { 0.0 } else { r.min(tl_max / tan) };
    Some((rad, rad * tan, din, dout))
}

// None if it doubles back on itself
fn route_cost(verts: &[Pos2], segs: &[Seg], r: f32) -> Option<f32> {
    let mut cost = 0.0;
    for i in 0..segs.len() {
        if segs[i] == Seg::Free {
            cost += (verts[i + 1] - verts[i]).length();
        }
    }
    for i in 1..verts.len() - 1 {
        if let Some((rad, _, din, dout)) = corner_at(verts, segs, i, r) {
            if din.dot(dout) < -0.01 {
                return None;
            }
            let phi = din.dot(dout).clamp(-1.0, 1.0).acos();
            cost += phi * r * 3.0 + (r - rad) * 6.0;
        }
    }
    Some(cost)
}

// ---- filleting ----

// round every corner, S-bends as cubics
fn fillet(verts: &[Pos2], segs: &[Seg], radii: &[f32]) -> Vec<Pos2> {
    let n = verts.len();
    let mut out = vec![verts[0]];
    for i in 0..segs.len() {
        // verts[i] is already emitted, maybe as a corner tangent point
        if segs[i] == Seg::SBend {
            let (a, b) = (verts[i], verts[i + 1]);
            let u = if i > 0 { (verts[i] - verts[i - 1]).normalized() } else { (b - a).normalized() };
            let h = (b - a).dot(u) * 0.5;
            let pts = sample_cubic([a, a + u * h, b - u * h, b], 20);
            out.extend(pts.into_iter().skip(1));
            continue;
        }
        let j = i + 1;
        if j == n - 1 {
            out.push(verts[j]);
            continue;
        }
        match corner_at(verts, segs, j, radii[j]) {
            Some((rad, tl, din, dout)) if rad > 0.25 => {
                let t1 = verts[j] - din * tl;
                out.push(t1);
                let phi = din.dot(dout).clamp(-1.0, 1.0).acos();
                let turn = if din.x * dout.y - din.y * dout.x >= 0.0 { 1.0 } else { -1.0 };
                let nrm = (dout - din * din.dot(dout)).normalized();
                let centre = t1 + nrm * rad;
                let r0 = t1 - centre;
                let steps = ((phi / 7f32.to_radians()).ceil() as usize).max(2);
                for k in 1..=steps {
                    let a = turn * phi * k as f32 / steps as f32;
                    let (s, c) = a.sin_cos();
                    out.push(centre + Vec2::new(r0.x * c - r0.y * s, r0.x * s + r0.y * c));
                }
            }
            _ => out.push(verts[j]),
        }
    }
    out.dedup_by(|a, b| (*a - *b).length_sq() < 0.01);
    out
}

// ---- tests ----

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_cable_passes_its_last_clip_towards_its_jack_rather_than_loop_back() {
        // from a real rack: in along a clip far off to the left, then a clip standing
        // upright under the A/B Selector, the CTRL plug straight above it. Down through
        // it and round a U-turn back up cost about as much as dipping under it and up
        // through it, the turn's bend uncounted; the loop won
        let route: Vec<RoutePt> = vec![
            (Pos2::new(-18.0, 966.0), Vec2::ZERO, [0.0; 2]),
            (Pos2::new(135.5, 332.0), Vec2::new(10.5, 0.0), [48.0, 12.0]),
            (Pos2::new(908.0, 359.5), Vec2::new(0.0, 10.5), [12.0, 12.0]),
            (Pos2::new(904.0, 4.0), Vec2::ZERO, [0.0; 2]),
        ];
        let path = route_path(&route, 1.0);
        // up through the clip: nothing of it below the clip's foot but the dip into it
        let low = path.iter().filter(|p| p.x > 700.0).map(|p| p.y).fold(f32::MIN, f32::max);
        assert!(low < 410.0, "loops down to y {low}");
        let at = |y: f32| path.iter().position(|p| p.x > 900.0 && (p.y - y).abs() < 3.0);
        assert!(at(370.0) < at(349.0), "passes the clip downwards");
    }

    fn dirs(pts: &[Pos2]) -> Vec<Vec2> {
        pts.windows(2).filter(|w| (w[1] - w[0]).length() > 1e-3).map(|w| (w[1] - w[0]).normalized()).collect()
    }

    fn max_turn_deg(pts: &[Pos2]) -> f32 {
        dirs(pts).windows(2).map(|w| w[0].dot(w[1]).clamp(-1.0, 1.0).acos().to_degrees()).fold(0.0, f32::max)
    }

    // degrees
    fn turning(pts: &[Pos2]) -> f32 {
        dirs(pts).windows(2).map(|w| w[0].dot(w[1]).clamp(-1.0, 1.0).acos().to_degrees()).sum()
    }

    const H: f32 = 10.5;

    #[test]
    fn stacked_clips_run_straight_through_without_reversal() {
        // two stacked horizontal clips, jack below, other jack up-right
        let route = vec![
            (Pos2::new(80.0, 400.0), Vec2::ZERO, [0.0; 2]),
            (Pos2::new(100.0, 300.0), Vec2::new(0.0, H), [0.0; 2]),
            (Pos2::new(100.0, 200.0), Vec2::new(0.0, H), [0.0; 2]),
            (Pos2::new(300.0, 80.0), Vec2::ZERO, [0.0; 2]),
        ];
        let pts = route_path(&route, 1.0);
        // one straight vertical line between the channels
        let run: Vec<Pos2> = pts.iter().copied().filter(|p| p.y <= 300.0 + H && p.y >= 200.0 - H).collect();
        assert!(run.iter().all(|p| (p.x - 100.0).abs() < 0.01), "{run:?}");
        // always heading up, never reversing
        let up = Vec2::new(0.0, -1.0);
        for w in run.windows(2) {
            assert!((w[1] - w[0]).dot(up) > 0.0);
        }
        for w in dirs(&pts).windows(2) {
            assert!(w[0].dot(w[1]) > 0.0, "direction reversal in {pts:?}");
        }
    }

    #[test]
    fn stacked_clips_seq_from_the_bottom_with_jack_below_never_hairpins() {
        // lower clip first, upper second, ends below the lower clip and far to the side
        let route = vec![
            (Pos2::new(60.0, 420.0), Vec2::ZERO, [0.0; 2]),
            (Pos2::new(100.0, 300.0), Vec2::new(0.0, H), [0.0; 2]),
            (Pos2::new(100.0, 220.0), Vec2::new(0.0, H), [0.0; 2]),
            (Pos2::new(400.0, 420.0), Vec2::ZERO, [0.0; 2]),
        ];
        let pts = route_path(&route, 1.0);
        for w in dirs(&pts).windows(2) {
            assert!(w[0].dot(w[1]) > 0.0, "direction reversal in {pts:?}");
        }
    }

    #[test]
    fn perpendicular_clips_make_one_rounded_corner() {
        let (p, u) = (Pos2::new(100.0, 200.0), Vec2::new(0.0, -1.0));
        let (q, v) = (Pos2::new(300.0, 80.0), Vec2::new(1.0, 0.0));
        let c = connect(p, u, q, v, CORNER_R);
        let corners = c.corners.unwrap();
        assert_eq!(corners.len(), 1, "{corners:?}");
        assert!((corners[0] - Pos2::new(100.0, 80.0)).length() < 0.01);
        // one 90 degree turn in small steps
        let verts = [p - u, p, corners[0], q, q + v];
        let segs = [Seg::Locked, Seg::Free, Seg::Free, Seg::Locked];
        let pts = fillet(&verts, &segs, &[CORNER_R; 5]);
        assert!((turning(&pts) - 90.0).abs() < 1.0, "{}", turning(&pts));
        assert!(max_turn_deg(&pts) < 8.0, "{}", max_turn_deg(&pts));
    }

    #[test]
    fn whole_route_is_smooth() {
        // jack -> two stacked clips -> a vertical clip to the right -> jack
        let route = vec![
            (Pos2::new(60.0, 420.0), Vec2::ZERO, [0.0; 2]),
            (Pos2::new(100.0, 300.0), Vec2::new(0.0, H), [0.0; 2]),
            (Pos2::new(100.0, 220.0), Vec2::new(0.0, H), [0.0; 2]),
            (Pos2::new(260.0, 120.0), Vec2::new(H, 0.0), [0.0; 2]),
            (Pos2::new(420.0, 300.0), Vec2::ZERO, [0.0; 2]),
        ];
        let pts = route_path(&route, 1.0);
        assert!(max_turn_deg(&pts) < 12.0, "max turn {}", max_turn_deg(&pts));
        for w in dirs(&pts).windows(2) {
            assert!(w[0].dot(w[1]) > 0.0);
        }
    }

    #[test]
    fn opposite_channels_far_apart_make_a_wide_u() {
        // up through one clip, down through the next: a U with full radius bends
        let c = connect(Pos2::new(100.0, 200.0), Vec2::new(0.0, -1.0), Pos2::new(200.0, 150.0), Vec2::new(0.0, 1.0), CORNER_R);
        let corners = c.corners.unwrap();
        assert_eq!(corners.len(), 2, "{corners:?}");
        assert!((corners[1].x - corners[0].x).abs() >= 2.0 * CORNER_R);
    }

    #[test]
    fn slightly_offset_channels_s_bend() {
        let c = connect(Pos2::new(100.0, 200.0), Vec2::new(0.0, -1.0), Pos2::new(106.0, 100.0), Vec2::new(0.0, -1.0), CORNER_R);
        assert!(c.corners.is_none());
    }

    // tightest turn: smallest circle through 3 consecutive points >= step px apart
    fn min_radius(pts: &[Pos2], step: f32) -> f32 {
        let mut q: Vec<Pos2> = vec![pts[0]];
        for p in pts {
            if (*p - *q.last().unwrap()).length() >= step {
                q.push(*p);
            }
        }
        q.windows(3)
            .map(|w| {
                let (a, b, c) = ((w[1] - w[0]).length(), (w[2] - w[1]).length(), (w[2] - w[0]).length());
                let cross = ((w[1] - w[0]).x * (w[2] - w[0]).y - (w[1] - w[0]).y * (w[2] - w[0]).x).abs();
                if cross < 1e-4 { f32::INFINITY } else { a * b * c / (2.0 * cross) }
            })
            .fold(f32::INFINITY, f32::min)
    }

    fn seg_cross(a: Pos2, b: Pos2, c: Pos2, d: Pos2) -> bool {
        let o = |p: Pos2, q: Pos2, r: Pos2| (q - p).x * (r - p).y - (q - p).y * (r - p).x;
        let (d1, d2, d3, d4) = (o(a, b, c), o(a, b, d), o(c, d, a), o(c, d, b));
        d1 * d2 < 0.0 && d3 * d4 < 0.0
    }

    fn paths_cross(p: &[Pos2], q: &[Pos2]) -> bool {
        p.windows(2).any(|s| q.windows(2).any(|t| seg_cross(s[0], s[1], t[0], t[1])))
    }

    // two cables from jacks above, down into neighbouring slots of a 5-slot clip below
    fn screenshot_pair(scale: f32) -> [Vec<Pos2>; 2] {
        // outer loop's cable ends at the outer jack. clip at (200, 300), 12 px slots, 6 px padding
        let slot = |i: f32| 200.0 * scale + (6.0 + 12.0 * (i + 0.5)) * scale;
        let ends = |i: f32| [(6.0 + 12.0 * (i + 0.5)) * scale, (72.0 - 6.0 - 12.0 * (i + 0.5)) * scale];
        let half = Vec2::new(0.0, H * scale);
        let cable = |i: f32, a: Pos2, b: Pos2| {
            route_path(&[(a, Vec2::ZERO, [0.0; 2]), (Pos2::new(slot(i), 300.0 * scale), half, ends(i)), (b, Vec2::ZERO, [0.0; 2])], scale)
        };
        let s = |x: f32, y: f32| Pos2::new(x * scale, y * scale);
        [cable(1.0, s(150.0, 120.0), s(350.0, 120.0)), cable(2.0, s(170.0, 120.0), s(330.0, 120.0))]
    }

    #[test]
    fn jacks_above_a_clip_below_loop_round_its_end_without_pinching() {
        for scale in [1.0, 1.5] {
            let pair = screenshot_pair(scale);
            for (i, pts) in pair.iter().enumerate() {
                // through its channel once, one way
                let sx = 200.0 * scale + (6.0 + 12.0 * (i as f32 + 1.5)) * scale;
                let in_ch: Vec<Pos2> = pts.iter().copied().filter(|p| (p.x - sx).abs() < 0.5 && (p.y - 300.0 * scale).abs() <= H * scale).collect();
                assert!(in_ch.len() >= 2, "{in_ch:?}");
                let d = (in_ch[1].y - in_ch[0].y).signum();
                assert!(in_ch.windows(2).all(|w| (w[1].y - w[0].y).signum() == d), "reverses in channel: {in_ch:?}");
                // no doubling back, no bend tighter than a corner
                for w in dirs(pts).windows(2) {
                    assert!(w[0].dot(w[1]) > 0.0, "direction reversal in {pts:?}");
                }
                let rmin = min_radius(pts, 2.0 * scale);
                assert!(rmin >= 0.9 * CORNER_R * scale, "cable {i} at scale {scale}: min radius {rmin}");
                // loop goes below the clip
                assert!(pts.iter().any(|p| p.y > 300.0 * scale + (H + CORNER_R) * scale * 0.99));
            }
            assert!(!paths_cross(&pair[0], &pair[1]), "the two cables cross");
        }
    }

    #[test]
    fn neighbouring_slots_turn_on_concentric_loops() {
        let pair = screenshot_pair(1.0);
        // lowest points one slot pitch apart, so same centre
        let low = |p: &[Pos2]| p.iter().map(|q| q.y).fold(f32::MIN, f32::max);
        assert!(((low(&pair[0]) - low(&pair[1])).abs() - 12.0).abs() < 1.0, "{} {}", low(&pair[0]), low(&pair[1]));
    }

    #[test]
    fn jack_just_past_the_channel_end_gets_a_lead_in_loop() {
        // jack a few px past the channel exit, off to the side
        let route = vec![
            (Pos2::new(100.0, 100.0), Vec2::ZERO, [0.0; 2]),
            (Pos2::new(100.0, 200.0), Vec2::new(0.0, H), [30.0, 30.0]),
            (Pos2::new(110.0, 205.0), Vec2::ZERO, [0.0; 2]),
        ];
        let pts = route_path(&route, 1.0);
        for w in dirs(&pts).windows(2) {
            assert!(w[0].dot(w[1]) > 0.0, "direction reversal in {pts:?}");
        }
        assert!(min_radius(&pts, 2.0) >= 0.9 * CORNER_R, "{}", min_radius(&pts, 2.0));
    }

    #[test]
    fn a_stop_starting_just_behind_the_last_one_does_not_panic() {
        // the next channel begins a hair before the previous one ends, in line
        for (u, back) in [(Vec2::X, -0.1), (-Vec2::X, 0.1)] {
            let p = Pos2::new(3.9, 167.8);
            let c = connect(p, u, p + Vec2::new(back, 0.0), u, 8.36);
            assert!(c.corners.is_some());
        }
    }

    #[test]
    fn jack_close_ahead_and_well_aside_turns_onto_it_without_overshoot() {
        // a gutter clip just short of a jack above it: the curve mustn't pass the jack and come back
        let route = vec![
            (Pos2::new(-200.0, 300.0), Vec2::ZERO, [0.0; 2]),
            (Pos2::new(100.0, 300.0), Vec2::new(H, 0.0), [10.0, 30.0]),
            (Pos2::new(100.0 + H + 1.25 * CORNER_R, 240.0), Vec2::ZERO, [0.0; 2]),
        ];
        let pts = route_path(&route, 1.0);
        let jx = route[2].0.x;
        assert!(pts.iter().all(|p| p.x <= jx + 1.0), "overshoots the jack: {pts:?}");
    }

    // jack a, (clip, slot)..., jack b
    fn clip_route(a: Pos2, stops: &[(&crate::decor::Clip, u8)], b: Pos2) -> Vec<RoutePt> {
        let mut r = vec![(a, Vec2::ZERO, [0.0; 2])];
        for (c, s) in stops {
            let p = c.slot_point(*s);
            r.push((Pos2::new(p[0], p[1]), c.pass_dir() * c.channel_half(), c.bar_ends(*s)));
        }
        r.push((b, Vec2::ZERO, [0.0; 2]));
        r
    }

    fn clip(x: i32, y: i32, slots: u8, vertical: bool) -> crate::decor::Clip {
        crate::decor::Clip { pos: [x, y], slots, vertical, held: Vec::new(), ..Default::default() }
    }

    // four cables: left jacks, down through a horizontal clip, round a vertical clip, right jacks
    fn bundle_scene() -> (Vec<crate::decor::Clip>, Vec<Vec<Pos2>>) {
        let c1 = clip(200, 300, 4, false);
        let c2 = clip(420, 140, 4, true);
        let routes: Vec<Vec<RoutePt>> = (0..4u8)
            .map(|i| {
                let a = Pos2::new(110.0 + 16.0 * i as f32, 460.0);
                let b = Pos2::new(640.0, 120.0 + 16.0 * i as f32);
                // c2 is vertical, slot 0 at the top, so neighbour order holds
                clip_route(a, &[(&c1, i), (&c2, i)], b)
            })
            .collect();
        let refs: Vec<&[RoutePt]> = routes.iter().map(Vec::as_slice).collect();
        (vec![c1, c2], route_paths(&refs, 1.0))
    }

    // set APRICOTT_ROUTING_SVG=dir to dump the scenes as svg
    fn dump_svg(name: &str, clips: &[crate::decor::Clip], paths: &[Vec<Pos2>]) {
        let Ok(dir) = std::env::var("APRICOTT_ROUTING_SVG") else { return };
        let mut s = String::from("<svg xmlns='http://www.w3.org/2000/svg' width='800' height='500' style='background:#222'>");
        for c in clips {
            let [w, h] = c.size();
            s += &format!("<rect x='{}' y='{}' width='{w}' height='{h}' fill='#555'/>", c.pos[0], c.pos[1]);
        }
        let cols = ["#e94", "#4be", "#9d4", "#d5c", "#ee4", "#e44"];
        for (i, p) in paths.iter().enumerate() {
            let d: Vec<String> = p.iter().map(|q| format!("{:.1},{:.1}", q.x, q.y)).collect();
            s += &format!("<polyline points='{}' fill='none' stroke='{}' stroke-width='5' stroke-opacity='0.85'/>", d.join(" "), cols[i % cols.len()]);
        }
        s += "</svg>";
        let _ = std::fs::write(format!("{dir}/{name}.svg"), s);
    }

    fn min_gap(p: &[Pos2], q: &[Pos2]) -> f32 {
        p.iter().flat_map(|a| q.iter().map(move |b| (*a - *b).length())).fold(f32::MAX, f32::min)
    }

    #[test]
    fn cables_sharing_clips_run_side_by_side() {
        let (clips, paths) = bundle_scene();
        dump_svg("bundle", &clips, &paths);
        for i in 0..paths.len() {
            for j in i + 1..paths.len() {
                assert!(!paths_cross(&paths[i], &paths[j]), "cables {i} and {j} cross");
            }
        }
        // neighbours stay about a slot pitch apart between the clips
        let between = |p: &[Pos2]| -> Vec<Pos2> { p.iter().copied().filter(|q| q.x > 260.0 && q.x < 410.0 && q.y < 300.0 && q.y > 140.0).collect() };
        for i in 0..paths.len() - 1 {
            let g = min_gap(&between(&paths[i]), &between(&paths[i + 1]));
            assert!(g > 0.7 * crate::decor::SLOT_PITCH, "cables {i},{} only {g} px apart between the clips", i + 1);
        }
    }

    #[test]
    fn a_bundle_is_the_same_whichever_way_each_cable_was_plugged() {
        // Z between two clips, cables 1 and 3 plugged the other way round
        let c1 = clip(200, 300, 4, false);
        let c2 = clip(440, 120, 4, false);
        let routes: Vec<Vec<RoutePt>> = (0..4u8)
            .map(|i| {
                let a = Pos2::new(180.0 + 16.0 * i as f32, 460.0);
                let b = Pos2::new(420.0 + 16.0 * i as f32, 20.0);
                let mut r = clip_route(a, &[(&c1, i), (&c2, i)], b);
                if i % 2 == 1 {
                    r.reverse();
                }
                r
            })
            .collect();
        let refs: Vec<&[RoutePt]> = routes.iter().map(Vec::as_slice).collect();
        let paths = route_paths(&refs, 1.0);
        dump_svg("bundle_z", &[c1, c2], &paths);
        for i in 0..paths.len() {
            for j in i + 1..paths.len() {
                assert!(!paths_cross(&paths[i], &paths[j]), "cables {i} and {j} cross");
            }
        }
        let between = |p: &[Pos2]| -> Vec<Pos2> { p.iter().copied().filter(|q| q.y > 150.0 && q.y < 290.0).collect() };
        for i in 0..paths.len() - 1 {
            let g = min_gap(&between(&paths[i]), &between(&paths[i + 1]));
            assert!(g > 0.7 * crate::decor::SLOT_PITCH, "cables {i},{} only {g} px apart", i + 1);
        }
    }
}
