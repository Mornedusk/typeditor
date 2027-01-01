use super::{Bounds, Curve, CurveItem, Hash, Hasher, Numeric, Point, Transform, hash128, linear};

type Vertex = (f64, f64);

#[derive(Default)]
pub(super) struct ClipStack {
    active: Vec<Mask>,
    polygon: Vec<Vertex>,
    next: Vec<Vertex>,
}

impl ClipStack {
    pub(super) fn truncate(&mut self, depth: usize) {
        self.active.truncate(depth);
    }

    pub(super) fn push(&mut self, curve: &Curve, transform: Transform) -> Option<usize> {
        let mask = if let Some(mask) = ConvexMask::from_curve(curve, transform) {
            Mask::Convex(mask)
        } else {
            Mask::Complex(ComplexMask::from_curve(curve, transform)?)
        };
        self.active.push(mask);
        Some(self.active.len())
    }

    pub(super) fn clip(
        &mut self,
        bounds: Bounds,
        original: Bounds,
    ) -> Option<(Bounds, Option<u128>)> {
        if self.active.is_empty() {
            return Some((bounds, None));
        }
        self.polygon.clear();
        self.polygon.extend([
            (bounds.left, bounds.top),
            (bounds.right, bounds.top),
            (bounds.right, bounds.bottom),
            (bounds.left, bounds.bottom),
        ]);
        let mut cut = false;
        let mut complex_key = 0;
        for mask in &self.active {
            let Mask::Convex(mask) = mask else {
                continue;
            };
            for (i, &start) in mask.vertices.iter().enumerate() {
                let end = mask.vertices[(i + 1) % mask.vertices.len()];
                let distance = |point| cross(start, end, point) * mask.orientation;
                self.next.clear();
                let mut previous = *self.polygon.last()?;
                let mut before = distance(previous);
                for &point in &self.polygon {
                    let after = distance(point);
                    if (before < 0.) != (after < 0.) {
                        let t = before / (before - after);
                        self.next.push((
                            previous.0 + (point.0 - previous.0) * t,
                            previous.1 + (point.1 - previous.1) * t,
                        ));
                    }
                    if after >= 0. {
                        self.next.push(point);
                    } else {
                        cut = true;
                    }
                    previous = point;
                    before = after;
                }
                std::mem::swap(&mut self.polygon, &mut self.next);
            }
        }
        let &(x, y) = self.polygon.first()?;
        let (mut left, mut top, mut right, mut bottom) = (x, y, x, y);
        let mut area = 0.;
        for (i, &(px, py)) in self.polygon.iter().enumerate() {
            if !px.is_finite() || !py.is_finite() {
                return None;
            }
            left = left.min(px);
            top = top.min(py);
            right = right.max(px);
            bottom = bottom.max(py);
            if i >= 2 {
                area += cross((x, y), self.polygon[i - 1], (px, py));
            }
        }
        if area == 0. || !area.is_finite() {
            return None;
        }
        let clipped = Bounds::new(left, top, right, bottom)?;
        for mask in &self.active {
            let Mask::Complex(mask) = mask else {
                continue;
            };
            if let Some(key) = mask.visible(clipped, original)? {
                complex_key = hash128(&(complex_key, key));
            }
        }
        if !cut {
            return Some((bounds, (complex_key != 0).then_some(complex_key)));
        }
        struct RelativePolygon<'a>(&'a [Vertex], Bounds);

        impl Hash for RelativePolygon<'_> {
            fn hash<H: Hasher>(&self, state: &mut H) {
                self.0.len().hash(state);
                for &(x, y) in self.0 {
                    ((x - self.1.left).to_bits(), (y - self.1.top).to_bits()).hash(state);
                }
            }
        }

        Some((
            clipped,
            Some(hash128(&(
                complex_key,
                RelativePolygon(&self.polygon, original),
            ))),
        ))
    }
}

enum Mask {
    Convex(ConvexMask),
    Complex(ComplexMask),
}

struct ComplexMask {
    key: u128,
    origin: Vertex,
    edges: Vec<Edge>,
}

enum Edge {
    Line(Vertex, Vertex),
    Cubic([Vertex; 4]),
}

impl ComplexMask {
    fn from_curve(curve: &Curve, transform: Transform) -> Option<Self> {
        let origin = vertex(Point::zero(), transform)?;
        let mut edges = Vec::with_capacity(curve.0.len());
        let (mut start, mut pen) = (origin, origin);
        for item in &curve.0 {
            match *item {
                CurveItem::Move(point) => {
                    if pen != start {
                        edges.push(Edge::Line(pen, start));
                    }
                    start = vertex(point, transform)?;
                    pen = start;
                }
                CurveItem::Line(point) => {
                    let point = vertex(point, transform)?;
                    edges.push(Edge::Line(pen, point));
                    pen = point;
                }
                CurveItem::Cubic(a, b, end) => {
                    let end = vertex(end, transform)?;
                    edges.push(Edge::Cubic([
                        pen,
                        vertex(a, transform)?,
                        vertex(b, transform)?,
                        end,
                    ]));
                    pen = end;
                }
                CurveItem::Close => {
                    if pen != start {
                        edges.push(Edge::Line(pen, start));
                    }
                    pen = start;
                }
            }
        }
        if pen != start {
            edges.push(Edge::Line(pen, start));
        }
        Some(Self {
            key: hash128(&(curve, linear(transform))),
            origin,
            edges,
        })
    }

    fn visible(&self, bounds: Bounds, original: Bounds) -> Option<Option<u128>> {
        let center = (
            bounds.left + bounds.width() / 2.,
            bounds.top + bounds.height() / 2.,
        );
        let mut winding = 0isize;
        for edge in &self.edges {
            let crossing = match *edge {
                Edge::Line(a, b) => {
                    let extent = (b.1 - a.1).abs() * bounds.width() / 2.
                        + (b.0 - a.0).abs() * bounds.height() / 2.;
                    (edge_bounds(&[a, b]).intersection(bounds).is_none()
                        || cross(a, b, center).abs() > extent)
                        .then(|| winding_at(a, b, center))
                }
                Edge::Cubic(points) => cubic_winding(points, bounds, center, f64::MANTISSA_DIGITS),
            };
            let Some(crossing) = crossing else {
                // The boundary may cut this rectangle. Preserve a conservative
                // mark and incorporate the clip's position relative to its ink.
                return Some(Some(hash128(&(
                    self.key,
                    (self.origin.0 - original.left).to_bits(),
                    (self.origin.1 - original.top).to_bits(),
                ))));
            };
            winding += crossing;
        }
        (winding != 0).then_some(None)
    }
}

fn cubic_winding(
    points: [Vertex; 4],
    bounds: Bounds,
    center: Vertex,
    remaining: u32,
) -> Option<isize> {
    let [a, b, c, d] = points;
    if edge_bounds(&points).intersection(bounds).is_none() {
        // The chord and cubic stay in the control hull. They have the same
        // contribution to winding at points outside that hull.
        return Some(winding_at(a, d, center));
    }
    let middle = |(x1, y1): Vertex, (x2, y2): Vertex| (x1.midpoint(x2), y1.midpoint(y2));
    let (ab, bc, cd) = (middle(a, b), middle(b, c), middle(c, d));
    let (abc, bcd) = (middle(ab, bc), middle(bc, cd));
    let midpoint = middle(abc, bcd);
    if remaining == 0
        || [a, midpoint, d]
            .into_iter()
            .any(|point| bounds.contains(point))
    {
        return None;
    }
    Some(
        cubic_winding([a, ab, abc, midpoint], bounds, center, remaining - 1)?
            + cubic_winding([midpoint, bcd, cd, d], bounds, center, remaining - 1)?,
    )
}

fn edge_bounds(points: &[Vertex]) -> Bounds {
    let (x, y) = points[0];
    let mut bounds = Bounds {
        left: x,
        top: y,
        right: x,
        bottom: y,
    };
    for &(x, y) in &points[1..] {
        bounds.left = bounds.left.min(x);
        bounds.top = bounds.top.min(y);
        bounds.right = bounds.right.max(x);
        bounds.bottom = bounds.bottom.max(y);
    }
    bounds
}

fn winding_at(a: Vertex, b: Vertex, center: Vertex) -> isize {
    match (a.1 <= center.1, b.1 <= center.1) {
        (true, false) if cross(a, b, center) > 0. => 1,
        (false, true) if cross(a, b, center) < 0. => -1,
        _ => 0,
    }
}

struct ConvexMask {
    vertices: Vec<Vertex>,
    orientation: f64,
}

impl ConvexMask {
    fn from_curve(curve: &Curve, transform: Transform) -> Option<Self> {
        let [CurveItem::Move(first), lines @ .., CurveItem::Close] = &curve.0[..] else {
            return None;
        };
        let mut vertices = Vec::with_capacity(lines.len() + 1);
        vertices.push(vertex(*first, transform)?);
        for line in lines {
            let CurveItem::Line(point) = *line else {
                return None;
            };
            vertices.push(vertex(point, transform)?);
        }
        vertices.dedup();
        if vertices.first() == vertices.last() {
            vertices.pop();
        }
        if vertices.len() < 3 {
            return None;
        }
        // A convex boundary turns consistently and its edge headings make one
        // revolution. Counting half-plane crossings rejects star polygons.
        let mut side = 0.;
        let (mut up, mut down) = (0, 0);
        let upper = |x: f64, y: f64| y > 0. || (y == 0. && x >= 0.);
        for (i, &a) in vertices.iter().enumerate() {
            let b = vertices[(i + 1) % vertices.len()];
            let c = vertices[(i + 2) % vertices.len()];
            let turn = cross(a, b, c);
            if !turn.is_finite() || (side * turn < 0.) {
                return None;
            }
            if turn != 0. {
                side = turn.signum();
            }
            match (upper(b.0 - a.0, b.1 - a.1), upper(c.0 - b.0, c.1 - b.1)) {
                (true, false) => down += 1,
                (false, true) => up += 1,
                _ => {}
            }
        }
        (side != 0. && up == 1 && down == 1).then_some(Self {
            vertices,
            orientation: side,
        })
    }
}

fn vertex(point: Point, transform: Transform) -> Option<Vertex> {
    let point = point.transform(transform);
    point
        .is_finite()
        .then(|| (point.x.to_pt(), point.y.to_pt()))
}

fn cross(start: Vertex, end: Vertex, point: Vertex) -> f64 {
    (end.0 - start.0) * (point.1 - start.1) - (end.1 - start.1) * (point.0 - start.0)
}
