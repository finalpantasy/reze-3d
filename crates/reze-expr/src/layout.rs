//! Scalar projections of 2-D constructions for reactive scene parameters.
use super::{Parser, RezeError, RezeResult, Token};
use std::collections::{BTreeMap, BTreeSet, VecDeque};

pub(super) fn tangent_points(args: &[f64]) -> RezeResult<f64> {
    let &[ax, ay, a, bx, by, b, side, index] = args else {
        return Err(RezeError::expr(
            "expected tangent_points(ax,ay,ar,bx,by,br,side,index)",
        ));
    };
    if !(0.0..=3.0).contains(&index) || index.fract() != 0. {
        return Err(RezeError::expr(
            "tangent_points index must be 0 (ax), 1 (ay), 2 (bx) or 3 (by)",
        ));
    }
    Ok(external_tangent([ax, ay, a], [bx, by, b], side)?[index as usize])
}

/// Two circles [x, y, radius]. Return the two contact points flattened in order.
pub fn external_tangent(
    [ax, ay, a]: [f64; 3],
    [bx, by, b]: [f64; 3],
    side: f64,
) -> RezeResult<[f64; 4]> {
    let (dx, dy) = (bx - ax, by - ay);
    let distance = dx.hypot(dy);
    if a <= 0. || b <= 0. || side.abs() != 1. {
        return Err(RezeError::expr(
            "tangent_points requires positive radii and side +1 or -1",
        ));
    }
    if !distance.is_finite() || distance <= (a - b).abs() {
        return Err(RezeError::expr(
            "tangent_points requires two distinct external tangents",
        ));
    }
    // The unit normal projects the center separation onto the radius difference.
    let (u, v) = (dx / distance, dy / distance);
    let c = (a - b) / distance;
    let s = side * ((1. - c) * (1. + c)).sqrt();
    let (nx, ny) = (c * u - s * v, c * v + s * u);
    let points = [ax + a * nx, ay + a * ny, bx + b * nx, by + b * ny];
    if !points.iter().all(|n| n.is_finite()) {
        return Err(RezeError::expr("non-finite tangent points"));
    }
    Ok(points)
}

/// A row of equal bays, measured from its first outside edge.
pub struct Split {
    pub count: u64,
    pub width: f64,
    start: f64,
    gap: f64,
}
impl Split {
    /// Center of the zero-based bay. Callers check index < count.
    pub fn center(&self, index: u64) -> f64 {
        self.start + index as f64 * (self.width + self.gap) + self.width * 0.5
    }
}

pub fn split(length: f64, start: f64, target: f64, gap: f64, end: f64) -> RezeResult<Split> {
    let span = length - start - end;
    if start < 0. || end < 0. || gap < 0. || target <= 0. || span <= 0. {
        return Err(RezeError::expr(
            "split needs nonnegative margins and gap, positive target and space between margins",
        ));
    }
    // Only internal gaps are fixed. Redistribute the balance equally.
    let mut n = ((span + gap) / (target + gap)).round().max(1.);
    if !(span + gap).is_finite() || !(target + gap).is_finite() || n > (1_u64 << 52) as f64 {
        return Err(RezeError::expr("split dimensions exceed numeric range"));
    }
    // (n - 1) gaps must occupy strictly less than the span. At an exact
    // multiple, allow for rounding in unit conversion and margin subtraction.
    if gap > 0. {
        n = n.min((span / gap).ceil().max(1.));
        if n > 1. && span - (n - 1.) * gap <= 4. * f64::EPSILON * length {
            n -= 1.;
        }
    }
    let width = (span - (n - 1.) * gap) / n;
    if width <= 0. {
        return Err(RezeError::expr("split dimensions leave no usable width"));
    }

    Ok(Split {
        count: n as u64,
        width,
        start,
        gap,
    })
}

impl Parser<'_> {
    fn expect_layout(&mut self, token: Token) -> RezeResult<()> {
        if self.next() != Some(&token) {
            return Err(RezeError::expr(format!(
                "expected {token:?} in layout expression"
            )));
        }
        Ok(())
    }

    fn layout_name(&mut self) -> RezeResult<String> {
        match self.next() {
            Some(Token::Ident(name)) => Ok(name.clone()),
            _ => Err(RezeError::expr("expected a name in layout expression")),
        }
    }

    fn next_dimension(&mut self) -> RezeResult<f64> {
        self.expect_layout(Token::Comma)?;
        self.parse_expr()
    }

    pub(super) fn split_layout(&mut self) -> RezeResult<f64> {
        let length = self.parse_expr()?;
        let start = self.next_dimension()?;
        self.expect_layout(Token::Comma)?;
        if self.layout_name()? != "repeat" {
            return Err(RezeError::expr("expected repeat(~target, gap) in split"));
        }
        self.expect_layout(Token::LParen)?;
        self.expect_layout(Token::Tilde)?;
        let target = self.parse_expr()?;
        let gap = self.next_dimension()?;
        self.expect_layout(Token::RParen)?;
        let end = self.next_dimension()?;
        let layout = split(length, start, target, gap, end)?;
        let n = layout.count as f64;
        let width = layout.width;
        let value = if self.peek() == Some(&Token::Comma) {
            self.next();
            match self.layout_name()?.as_str() {
                "width" => width,
                "center" => {
                    let i = self.next_dimension()?;
                    if i < 0. || i >= n || i.fract() != 0. {
                        return Err(RezeError::expr(format!(
                            "split needs a whole index from 0 through {}",
                            n - 1.
                        )));
                    }
                    layout.center(i as u64)
                }
                _ => return Err(RezeError::expr("expected width or center,index in split")),
            }
        } else {
            n
        };
        self.expect_layout(Token::RParen)?;
        Ok(value)
    }

    pub(super) fn sketch(&mut self) -> RezeResult<f64> {
        let axis = match self.layout_name()?.as_str() {
            "x" => 0,
            "y" => 1,
            _ => return Err(RezeError::expr("sketch expects x or y, then a point name")),
        };
        self.expect_layout(Token::Comma)?;
        let point = self.layout_name()?;
        let mut sketch = Sketch::default();
        while self.peek() == Some(&Token::Comma) {
            self.next();
            let label = self.layout_name()?;
            self.expect_layout(Token::Colon)?;
            let op = self.layout_name()?;
            self.expect_layout(Token::LParen)?;
            let a = self.layout_name()?;
            let b = if op == "fix" {
                None
            } else {
                self.expect_layout(Token::Comma)?;
                Some(self.layout_name()?)
            };
            let mut dims = Vec::new();
            while self.peek() == Some(&Token::Comma) {
                dims.push(self.next_dimension()?);
            }
            sketch.add(&label, &op, &a, b.as_deref(), &dims)?;
            self.expect_layout(Token::RParen)?;
        }
        self.expect_layout(Token::RParen)?;
        let values = sketch.solve(&point)?;
        values[axis].ok_or_else(|| {
            RezeError::expr(format!(
                "underconstrained sketch: {} of '{point}' has no fixed reference",
                ["x", "y"][axis]
            ))
        })
    }
}

/// Named axis-aligned constraints shared by JSON expressions and .rz lists.
#[derive(Default)]
pub struct Sketch {
    graphs: [Relations; 2],
    labels: BTreeSet<String>,
}
impl Sketch {
    pub fn add(
        &mut self,
        label: &str,
        op: &str,
        a: &str,
        b: Option<&str>,
        dims: &[f64],
    ) -> RezeResult<()> {
        if label.trim().is_empty() || a.trim().is_empty() || b.is_some_and(|v| v.trim().is_empty())
        {
            return Err(RezeError::expr(
                "sketch requires named relations and points",
            ));
        }
        if !dims.iter().all(|v| v.is_finite()) {
            return Err(RezeError::expr("non-finite sketch offset"));
        }
        let (from, to, offsets) = match (op, b, dims) {
            ("fix", None, [x, y]) => ("", a, [Some(*x), Some(*y)]),
            ("offset", Some(b), [x, y]) => (a, b, [Some(*x), Some(*y)]),
            ("dx", Some(b), [x]) => (a, b, [Some(*x), None]),
            ("dy", Some(b), [y]) => (a, b, [None, Some(*y)]),
            ("horizontal", Some(b), []) => (a, b, [None, Some(0.)]),
            ("vertical", Some(b), []) => (a, b, [Some(0.), None]),
            ("coincident", Some(b), []) => (a, b, [Some(0.), Some(0.)]),
            _ => {
                return Err(RezeError::expr(format!(
                    "unsupported sketch relation or arguments for '{op}' in '{label}'"
                )))
            }
        };
        if !self.labels.insert(label.to_string()) {
            return Err(RezeError::expr(format!("duplicate sketch label '{label}'")));
        }
        for (graph, offset) in self.graphs.iter_mut().zip(offsets) {
            if let Some(delta) = offset {
                graph.link(from, to, delta, label);
            }
        }
        Ok(())
    }
    pub fn solve(&self, point: &str) -> RezeResult<[Option<f64>; 2]> {
        if point.trim().is_empty() {
            return Err(RezeError::expr("expected a sketch point name"));
        }
        Ok([self.graphs[0].solve(point)?, self.graphs[1].solve(point)?])
    }
}

#[derive(Default)]
struct Relations {
    // Empty name denotes the fixed origin and cannot be a user identifier.
    edges: BTreeMap<String, Vec<(String, f64, String)>>,
}

impl Relations {
    fn link(&mut self, a: &str, b: &str, delta: f64, label: &str) {
        self.edges
            .entry(a.into())
            .or_default()
            .push((b.into(), delta, label.into()));
        self.edges
            .entry(b.into())
            .or_default()
            .push((a.into(), -delta, label.into()));
    }

    fn solve(&self, point: &str) -> RezeResult<Option<f64>> {
        let mut values = BTreeMap::<&str, f64>::new();
        let mut parents = BTreeMap::<&str, (&str, &str)>::new();
        let mut result = None;
        // Walk every component to reject even contradictions unrelated to the output.
        for root in self.edges.keys().map(String::as_str) {
            if values.contains_key(root) {
                continue;
            }
            let mut queue = VecDeque::from([root]);
            values.insert(root, 0.);
            while let Some(a) = queue.pop_front() {
                let value = values[a];
                if root.is_empty() && a == point {
                    result = Some(value);
                }
                for (b, delta, label) in &self.edges[a] {
                    let predicted = value + delta;
                    if !predicted.is_finite() {
                        return Err(RezeError::expr(format!("sketch overflow at '{label}'")));
                    }
                    let b = b.as_str();
                    if let Some(&known) = values.get(b) {
                        if (predicted - known).abs() > 1e-9 {
                            // Symmetric difference removes the common prefix of both walks.
                            let mut cycle = BTreeSet::new();
                            for mut node in [a, b] {
                                while let Some(&(parent, edge)) = parents.get(node) {
                                    if !cycle.insert(edge) {
                                        cycle.remove(edge);
                                    }
                                    node = parent;
                                }
                            }
                            cycle.insert(label.as_str());
                            return Err(RezeError::expr(format!(
                                "conflicting sketch relations: {}",
                                cycle.into_iter().collect::<Vec<_>>().join(", ")
                            )));
                        }
                    } else {
                        values.insert(b, predicted);
                        parents.insert(b, (a, label.as_str()));
                        queue.push_back(b);
                    }
                }
            }
        }
        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use crate::{eval_expr_json, eval_expr_str, RezeResult};
    use serde_json::json;
    use std::collections::BTreeMap;

    fn evaluate(expr: &str) -> RezeResult<f64> {
        eval_expr_str(expr, &BTreeMap::from([("length".into(), json!(1.16))]))
    }

    #[test]
    fn open_belt_contacts_are_on_circles_and_perpendicular_within_a_micron() {
        for side in [-1, 1] {
            let [x, y, u, v] = [0, 1, 2, 3].map(|i| {
                evaluate(&format!(
                    "tangent_points(-10mm,20mm,40mm,110mm,70mm,15mm,{side},{i})"
                ))
                .unwrap()
            });
            let segment = (u - x).hypot(v - y);
            for (dx, dy, r) in [(x + 0.01, y - 0.02, 0.04), (u - 0.11, v - 0.07, 0.015)] {
                assert!((dx.hypot(dy) - r).abs() < 1e-6);
                assert!(((u - x) * dx + (v - y) * dy).abs() / segment < 1e-6);
                assert!((0.12 * dy - 0.05 * dx) * f64::from(side) > 0.);
            }
        }
        for invalid in [
            "0,0,3,1,0,1,1,0",
            "0,0,1,0,0,1,1,0",
            "0,0,1,5,0,2,0,1",
            "0,0,1,5,0,2,1,0.5",
        ] {
            assert!(evaluate(&format!("tangent_points({invalid})")).is_err());
        }
    }

    #[test]
    fn sketch_propagates_in_both_directions_and_reports_only_conflicting_labels() {
        let relations = "span:dx(B,A,-$length),base:fix(A,4cm,1cm),level:horizontal(A,B),step:offset(B,C,1cm,2cm)";
        assert!((evaluate(&format!("sketch(x,C,{relations})")).unwrap() - 1.21).abs() < 1e-12);
        assert!((evaluate(&format!("sketch(y,C,{relations})")).unwrap() - 0.03).abs() < 1e-12);
        let err = evaluate(&format!("sketch(x,C,{relations},wrong:vertical(B,C))")).unwrap_err();
        assert!(err.to_string().contains("step, wrong"), "{err}");
        assert!(!err.to_string().contains("base"));
        for invalid in [
            "sketch(x,B,a:fix(A,0,0),b:horizontal(A,B))",
            "sketch(y,A,a:fix(A,0,0),b:dy(B,C,1),c:horizontal(B,C))",
            "sketch(x,A,a:fix(A,0,0),a:fix(A,1,0))",
            "sketch(x,A,a:fix(A,0,0),b:angle(A,B,1))",
        ] {
            assert!(evaluate(invalid).is_err(), "{invalid}");
        }
    }

    #[test]
    fn split_reserves_room_for_positive_bays_before_counting_gaps() {
        let recipe = json!([
            "split($span,0m,repeat(~1cm,$gap),0m)",
            "split($span,0m,repeat(~1cm,$gap),0m,width)",
            "split($span,0m,repeat(~1cm,$gap),0m,center,0)"
        ]);
        for (span, gap, count, width) in [
            (0.10, 0.15, 1., 0.10),
            (0.10, 0.10, 1., 0.10),
            (0.20, 0.10, 2., 0.05),
            (0.21, 0.10, 3., 0.01 / 3.),
            (0.10, 0., 10., 0.01),
        ] {
            let params = BTreeMap::from([("span".into(), json!(span)), ("gap".into(), json!(gap))]);
            let row = eval_expr_json(&recipe, &params).unwrap();
            assert_eq!(row[0], count);
            assert!((row[1].as_f64().unwrap() - width).abs() < 1e-12);
            assert!((row[2].as_f64().unwrap() - width / 2.).abs() < 1e-12);
        }
    }

    #[test]
    fn shelf_and_facade_fit_after_a_parameter_change() {
        let recipe = json!({
            "count":"split($length,4cm,repeat(~20cm,2cm),4cm)",
            "width":"split($length,4cm,repeat(~20cm,2cm),4cm,width)",
            "second":"split($length,4cm,repeat(~20cm,2cm),4cm,center,1)"
        });
        for (length, count) in [(1.16, 5.), (2.30, 10.)] {
            let result =
                eval_expr_json(&recipe, &BTreeMap::from([("length".into(), json!(length))]))
                    .unwrap();
            let w = result["width"].as_f64().unwrap();
            assert_eq!(result["count"], count);
            assert!((0.08 + count * w + (count - 1.) * 0.02 - length).abs() < 1e-12);
            assert!((result["second"].as_f64().unwrap() - (0.06 + 1.5 * w)).abs() < 1e-12);
        }
        for invalid in [
            "1,0,repeat(~1,0),0,center,1",
            "1,0,repeat(~0,0),0",
            "1,1,repeat(~1,1),0",
            "1,0,repeat(1,0),0",
            "1,0,repeat(~1,-1),0",
        ] {
            assert!(evaluate(&format!("split({invalid})")).is_err());
        }
    }
}
