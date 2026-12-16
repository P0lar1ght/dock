//! 函数图像的表达式：照纸上的写法（`x^2 / 4`、`2 sin(x) + 1`、`exp(-x^2)`），解析成语法树再求值，
//! 不当代码执行。改写自 Drawcast 的 `src/shared/expr.ts`（MIT，Copyright (c) 2026 Jude Gao）。

#[derive(Clone, Debug)]
pub enum Expr {
    Num(f64),
    X,
    P,
    Neg(Box<Expr>),
    Bin(char, Box<Expr>, Box<Expr>),
    Call(Fun, Box<Expr>),
}

impl Expr {
    pub fn eval(&self, x: f64, p: f64) -> f64 {
        match self {
            Expr::Num(n) => *n,
            Expr::X => x,
            Expr::P => p,
            Expr::Neg(a) => -a.eval(x, p),
            Expr::Bin(op, a, b) => {
                let (a, b) = (a.eval(x, p), b.eval(x, p));
                match op {
                    '+' => a + b,
                    '-' => a - b,
                    '*' => a * b,
                    '/' => a / b,
                    _ => a.powf(b),
                }
            }
            Expr::Call(f, a) => f(a.eval(x, p)),
        }
    }

    pub fn uses_p(&self) -> bool {
        match self {
            Expr::P => true,
            Expr::Num(_) | Expr::X => false,
            Expr::Neg(a) | Expr::Call(_, a) => a.uses_p(),
            Expr::Bin(_, a, b) => a.uses_p() || b.uses_p(),
        }
    }
}

type Fun = fn(f64) -> f64;

const FUNCTIONS: &[(&str, Fun)] = &[
    ("sin", f64::sin),
    ("cos", f64::cos),
    ("tan", f64::tan),
    ("asin", f64::asin),
    ("acos", f64::acos),
    ("atan", f64::atan),
    ("sinh", f64::sinh),
    ("cosh", f64::cosh),
    ("tanh", f64::tanh),
    ("exp", f64::exp),
    ("ln", f64::ln),
    ("log", f64::log10),
    ("log2", f64::log2),
    ("sqrt", f64::sqrt),
    ("abs", f64::abs),
    ("floor", f64::floor),
    ("ceil", f64::ceil),
    ("round", f64::round),
    ("sign", f64::signum),
    ("sigmoid", sigmoid),
    ("relu", relu),
];

fn sigmoid(v: f64) -> f64 {
    1.0 / (1.0 + (-v).exp())
}

fn relu(v: f64) -> f64 {
    v.max(0.0)
}

fn tokenize(src: &str) -> Vec<String> {
    let chars: Vec<char> = src.chars().collect();
    let mut out = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i];
        if c.is_whitespace() {
            i += 1;
            continue;
        }
        if c.is_ascii_digit() || (c == '.' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
                i += 1;
            }
            // 指数：1e-3
            if i < chars.len() && (chars[i] == 'e' || chars[i] == 'E') {
                let mut j = i + 1;
                if j < chars.len() && (chars[j] == '+' || chars[j] == '-') {
                    j += 1;
                }
                if j < chars.len() && chars[j].is_ascii_digit() {
                    i = j;
                    while i < chars.len() && chars[i].is_ascii_digit() {
                        i += 1;
                    }
                }
            }
            out.push(chars[start..i].iter().collect());
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while i < chars.len() && (chars[i].is_ascii_alphanumeric() || chars[i] == '_') {
                i += 1;
            }
            out.push(chars[start..i].iter().collect());
            continue;
        }
        if c == '*' && chars.get(i + 1) == Some(&'*') {
            out.push("**".into());
            i += 2;
            continue;
        }
        out.push(c.to_string());
        i += 1;
    }
    out
}

struct Parser<'a> {
    src: &'a str,
    toks: Vec<String>,
    i: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&str> {
        self.toks.get(self.i).map(String::as_str)
    }

    fn fail<T>(&self, what: &str) -> Result<T, String> {
        let rest = if self.i < self.toks.len() {
            format!("（停在「{}」）", self.toks[self.i..].join(" "))
        } else {
            String::new()
        };
        Err(format!("{what}：「{}」{rest}", self.src))
    }

    fn take(&mut self, t: &str) -> bool {
        if self.peek() == Some(t) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    // sum := product (("+" | "-") product)*
    fn sum(&mut self) -> Result<Expr, String> {
        let mut left = self.product()?;
        while let Some(op) = self.peek().filter(|t| *t == "+" || *t == "-") {
            let op = op.chars().next().unwrap_or('+');
            self.i += 1;
            let right = self.product()?;
            left = Expr::Bin(op, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    // product := unary (("*" | "/" | 并排) unary)*：`2x`、`2 sin(x)` 就是乘
    fn product(&mut self) -> Result<Expr, String> {
        let mut left = self.unary()?;
        while let Some(op) = self.peek().map(str::to_string) {
            let explicit = op == "*" || op == "/";
            let starts_atom = op
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '(');
            if !explicit && !starts_atom {
                break;
            }
            if explicit {
                self.i += 1;
            } else if op
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_digit() || c == '.')
                && self.toks[self.i - 1]
                    .chars()
                    .next()
                    .is_some_and(|c| c.is_ascii_digit() || c == '.')
            {
                return self.fail("两个数字之间少了运算符");
            }
            let right = self.unary()?;
            let k = if op == "/" { '/' } else { '*' };
            left = Expr::Bin(k, Box::new(left), Box::new(right));
        }
        Ok(left)
    }

    // unary := "-" unary | power；所以 -x^2 是 -(x^2)
    fn unary(&mut self) -> Result<Expr, String> {
        if self.take("-") {
            return Ok(Expr::Neg(Box::new(self.unary()?)));
        }
        if self.take("+") {
            return self.unary();
        }
        self.power()
    }

    // power := atom (("^" | "**") unary)?，右结合
    fn power(&mut self) -> Result<Expr, String> {
        let base = self.atom()?;
        if self.take("^") || self.take("**") {
            let exp = self.unary()?;
            return Ok(Expr::Bin('^', Box::new(base), Box::new(exp)));
        }
        Ok(base)
    }

    fn atom(&mut self) -> Result<Expr, String> {
        let Some(t) = self.peek().map(str::to_string) else {
            return self.fail("公式没写完");
        };
        if self.take("(") {
            let inner = self.sum()?;
            if !self.take(")") {
                return self.fail("少了「)」");
            }
            return Ok(inner);
        }
        let first = t.chars().next().unwrap_or(' ');
        if first.is_ascii_digit() || first == '.' {
            self.i += 1;
            return match t.parse::<f64>() {
                Ok(n) if n.is_finite() => Ok(Expr::Num(n)),
                _ => self.fail(&format!("「{t}」不是有限的数字")),
            };
        }
        if first.is_ascii_alphabetic() || first == '_' {
            self.i += 1;
            let name = t.to_ascii_lowercase();
            match name.as_str() {
                "x" => return Ok(Expr::X),
                "p" => return Ok(Expr::P),
                "pi" => return Ok(Expr::Num(std::f64::consts::PI)),
                "e" => return Ok(Expr::Num(std::f64::consts::E)),
                _ => {}
            }
            let Some((_, f)) = FUNCTIONS.iter().find(|(n, _)| *n == name) else {
                let names: Vec<&str> = FUNCTIONS.iter().map(|(n, _)| *n).collect();
                return self.fail(&format!(
                    "「{t}」不是 x、p、常数（pi、e）或函数（{}）",
                    names.join(", ")
                ));
            };
            if !self.take("(") {
                return self.fail(&format!("「{t}」的参数要写在括号里，比如 {t}(x)"));
            }
            let arg = self.sum()?;
            if !self.take(")") {
                return self.fail("少了「)」");
            }
            return Ok(Expr::Call(*f, Box::new(arg)));
        }
        self.fail(&format!("没想到这里有「{t}」"))
    }
}

/// 解析 `src`；出错时说清楚错在哪。
pub fn parse(src: &str) -> Result<Expr, String> {
    let mut p = Parser {
        src,
        toks: tokenize(src),
        i: 0,
    };
    if p.toks.is_empty() {
        return Err("fn 不能为空".into());
    }
    let e = p.sum()?;
    if p.i < p.toks.len() {
        return p.fail("后面多了内容");
    }
    Ok(e)
}

/// 图像的框：`domain` 横跨 `x..x+w`，`range`（自下而上）纵跨 `y+h..y`。
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PlotBox {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

pub struct Plot {
    pub lo: f64,
    pub hi: f64,
    pub domain: (f64, f64),
    pub b: PlotBox,
}

impl Plot {
    pub fn to_canvas(&self, x: f64, y: f64) -> (f64, f64) {
        let span = if (self.hi - self.lo).abs() < 1e-12 {
            1.0
        } else {
            self.hi - self.lo
        };
        let dx = self.domain.1 - self.domain.0;
        (
            self.b.x + (x - self.domain.0) / dx * self.b.w,
            self.b.y + self.b.h - (y - self.lo) / span * self.b.h,
        )
    }
}

/// 按 `samples` 段采样；`range` 缺省取曲线自己的上下界。出了 `range` 或没定义的点不画，曲线因此断成几段。
pub fn segments(
    expr: &Expr,
    p: f64,
    b: PlotBox,
    domain: (f64, f64),
    range: Option<(f64, f64)>,
    samples: usize,
) -> (Plot, Vec<Vec<(f64, f64)>>) {
    let n = samples.max(2);
    let xs: Vec<f64> = (0..=n)
        .map(|k| domain.0 + (domain.1 - domain.0) * k as f64 / n as f64)
        .collect();
    let ys: Vec<f64> = xs.iter().map(|&x| expr.eval(x, p)).collect();
    let (lo, hi) = range.unwrap_or_else(|| {
        let finite = ys.iter().copied().filter(|v| v.is_finite());
        let lo = finite.clone().fold(f64::INFINITY, f64::min);
        let hi = finite.fold(f64::NEG_INFINITY, f64::max);
        if lo.is_finite() && hi.is_finite() {
            (lo, hi)
        } else {
            (0.0, 1.0)
        }
    });
    let plot = Plot { lo, hi, domain, b };
    let span = if (hi - lo).abs() < 1e-12 {
        1.0
    } else {
        hi - lo
    };
    // 两个采样点之间穿过上下界：二分找到交点，曲线贴着边界断开，不是在采样点处突然消失。
    let crossing = |k: usize, edge: f64| -> Option<(f64, f64)> {
        let (a, bv) = (ys[k - 1], ys[k]);
        if !a.is_finite()
            || !bv.is_finite()
            || !((a < edge && edge < bv) || (bv < edge && edge < a))
        {
            return None;
        }
        let (mut l, mut r) = (xs[k - 1], xs[k]);
        let tol = edge.abs().max(span) * 1e-9;
        for _ in 0..52 {
            let mid = l + (r - l) / 2.0;
            let v = expr.eval(mid, p);
            if !v.is_finite() {
                return None;
            }
            if (v - edge).abs() <= tol {
                return Some((mid, edge));
            }
            if (v < edge) == (a < bv) {
                l = mid;
            } else {
                r = mid;
            }
        }
        None
    };
    let mut pts: Vec<(f64, f64)> = Vec::with_capacity(xs.len() + 4);
    for (k, &x) in xs.iter().enumerate() {
        if range.is_some() && k > 0 {
            let mut edges: Vec<(f64, f64)> =
                [lo, hi].iter().filter_map(|&e| crossing(k, e)).collect();
            edges.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));
            pts.extend(edges);
        }
        pts.push((x, ys[k]));
    }
    let mut out = Vec::new();
    let mut cur: Vec<(f64, f64)> = Vec::new();
    for (x, y) in pts {
        let inside = y.is_finite() && y >= lo - span * 1e-9 && y <= hi + span * 1e-9;
        if inside {
            cur.push(plot.to_canvas(x, y));
        } else {
            if cur.len() > 1 {
                out.push(std::mem::take(&mut cur));
            }
            cur.clear();
        }
    }
    if cur.len() > 1 {
        out.push(cur);
    }
    (plot, out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ev(src: &str, x: f64) -> f64 {
        parse(src).unwrap().eval(x, 0.5)
    }

    #[test]
    fn parses_paper_notation() {
        assert_eq!(ev("x^2 / 4", 2.0), 1.0);
        assert!((ev("2 sin(x) + 1", 0.0) - 1.0).abs() < 1e-12);
        assert_eq!(ev("-x^2", 3.0), -9.0);
        assert_eq!(ev("2x", 3.0), 6.0);
        assert_eq!(ev("2^3^2", 0.0), 512.0);
        assert_eq!(ev("relu(x - 1)", 0.0), 0.0);
        assert!((ev("sigmoid(0)", 0.0) - 0.5).abs() < 1e-12);
        assert_eq!(ev("x + p", 1.0), 1.5);
        assert_eq!(ev("1e2 x", 2.0), 200.0);
        assert!(parse("sin(x)+p").unwrap().uses_p());
    }

    #[test]
    fn errors_say_what_is_wrong() {
        assert!(parse("foo(x)").unwrap_err().contains("foo"));
        assert!(parse("sin x").unwrap_err().contains("括号"));
        assert!(parse("(x + 1").unwrap_err().contains(")"));
        assert!(parse("2 3").unwrap_err().contains("运算符"));
        assert!(parse("").is_err());
    }

    #[test]
    fn range_cuts_the_curve_into_segments() {
        let e = parse("tan(x)").unwrap();
        let b = PlotBox {
            x: 0.0,
            y: 0.0,
            w: 600.0,
            h: 300.0,
        };
        let (_, segs) = segments(&e, 0.0, b, (-3.0, 3.0), Some((-2.0, 2.0)), 96);
        assert!(segs.len() >= 2, "tan 在 ±π/2 处断开：{}", segs.len());
        for s in &segs {
            for &(_, y) in s {
                assert!((-0.01..=300.01).contains(&y), "点要落在框里：{y}");
            }
        }
        let (_, one) = segments(&parse("x").unwrap(), 0.0, b, (0.0, 1.0), None, 10);
        assert_eq!(one.len(), 1);
        assert_eq!(one[0].first().copied(), Some((0.0, 300.0)));
        assert_eq!(one[0].last().copied(), Some((600.0, 0.0)));
    }
}
