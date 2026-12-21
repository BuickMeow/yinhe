//! 数值表达式解析器：批量编辑输入框与右键数值框共用。
//!
//! 两种输入形态：
//! - 原有链式简写（从左到右，兼容旧习惯）：
//!   `100` 赋值、`+2` 加、`-2` 减、`x2`/`*2`/`×2` 乘、`/2`/`÷2` 除、
//!   `20%` 乘 0.2、`x3/7` 链式；
//! - `=` 开头的数学优先级公式（支持 `v` 表示编辑前的值）：
//!   `=2+3*4`、`=|v-64|`、`=sqrt(v)`、`=√(v)`、`=v^(1/3)`、`=(v+1)*150%`。
//!
//! 注意：
//! - 中文输入法句号「。」折算为小数点；
//! - `=` 公式直接算出新值；`-2` 仍是相对减法，`=-2` 才是赋值 -2；
//! - 除零、非法字符、无实数结果或非有限值一律视为无效（调用方保留原值）。

/// 数值运算操作，按输入顺序链式应用。
#[derive(Clone, Debug, PartialEq)]
pub enum NumOp {
    /// 赋值（忽略当前值）。
    Set(f64),
    /// 加（负数即减）。
    Add(f64),
    /// 乘。
    Mul(f64),
    /// 除。
    Div(f64),
    /// `=` 开头的数学优先级公式：以编辑前值为 `v` 直接计算新值。
    Formula(Box<Expr>),
}

/// 公式表达式树（`NumOp::Formula` 使用）。
#[doc(hidden)]
#[derive(Clone, Debug, PartialEq)]
pub enum Expr {
    Num(f64),
    Var,
    Neg(Box<Expr>),
    Add(Box<Expr>, Box<Expr>),
    Sub(Box<Expr>, Box<Expr>),
    Mul(Box<Expr>, Box<Expr>),
    Div(Box<Expr>, Box<Expr>),
    Pow(Box<Expr>, Box<Expr>),
    Percent(Box<Expr>),
    Abs(Box<Expr>),
    Sqrt(Box<Expr>),
}

impl Expr {
    fn has_var(&self) -> bool {
        match self {
            Expr::Num(_) => false,
            Expr::Var => true,
            Expr::Neg(a) | Expr::Percent(a) | Expr::Abs(a) | Expr::Sqrt(a) => a.has_var(),
            Expr::Add(a, b)
            | Expr::Sub(a, b)
            | Expr::Mul(a, b)
            | Expr::Div(a, b)
            | Expr::Pow(a, b) => a.has_var() || b.has_var(),
        }
    }

    fn eval(&self, v: f64) -> Option<f64> {
        let value = match self {
            Expr::Num(n) => *n,
            Expr::Var => v,
            Expr::Neg(a) => -a.eval(v)?,
            Expr::Add(a, b) => a.eval(v)? + b.eval(v)?,
            Expr::Sub(a, b) => a.eval(v)? - b.eval(v)?,
            Expr::Mul(a, b) => a.eval(v)? * b.eval(v)?,
            Expr::Div(a, b) => {
                let d = b.eval(v)?;
                if d == 0.0 {
                    return None;
                }
                a.eval(v)? / d
            }
            Expr::Pow(a, b) => a.eval(v)?.powf(b.eval(v)?),
            Expr::Percent(a) => a.eval(v)? * 0.01,
            Expr::Abs(a) => a.eval(v)?.abs(),
            Expr::Sqrt(a) => {
                let x = a.eval(v)?;
                if x < 0.0 {
                    return None;
                }
                x.sqrt()
            }
        };
        value.is_finite().then_some(value)
    }
}

impl NumOp {
    /// 应用单个操作。
    pub fn apply(&self, v: f64) -> f64 {
        match self {
            NumOp::Set(n) => *n,
            NumOp::Add(n) => v + n,
            NumOp::Mul(n) => v * n,
            NumOp::Div(n) => v / n,
            NumOp::Formula(expr) => expr.eval(v).unwrap_or(v),
        }
    }
}

/// 把 ops 链式应用到 `v` 上；任何无效结果都保留编辑前的原值。
pub fn apply_ops(ops: &[NumOp], v: f64) -> f64 {
    let mut acc = v;
    for op in ops {
        let next = op.apply(acc);
        if !next.is_finite() {
            return v;
        }
        acc = next;
    }
    acc
}

/// 链式应用后四舍五入到整数。
pub fn apply_ops_round(ops: &[NumOp], v: f64) -> f64 {
    apply_ops(ops, v).round()
}

/// 解析表达式字符串。
///
/// 返回 `None` 表示表达式无效（空串、缺数字、除 0、`%` 位置非法等）。
pub fn parse_num_expr(input: &str) -> Option<Vec<NumOp>> {
    // 中文输入法句号「。」折算为小数点，与 numeric_input 一致。
    let s: String = input.trim().replace('。', ".");
    if s.is_empty() {
        return None;
    }
    if let Some(formula) = s.strip_prefix('=') {
        let expr = parse_formula(formula)?;
        return Some(vec![NumOp::Formula(Box::new(expr))]);
    }
    parse_chain(&s)
}

/// 原有从左到右的链式简写解析（保持旧输入语义不变）。
fn parse_chain(s: &str) -> Option<Vec<NumOp>> {
    let chars: Vec<char> = s.chars().collect();
    let mut ops: Vec<NumOp> = Vec::new();
    let mut i = 0;
    let mut first = true;
    while i < chars.len() {
        // ── 读运算符（可选） ──
        // 用 Option<u8> 区分「无运算符」与「运算符种类」：
        // 0 = 加，1 = 减，2 = 乘，3 = 除。
        let op_kind: Option<u8> = match chars[i] {
            '+' => Some(0),
            '-' => Some(1),
            'x' | 'X' | '*' | '×' => Some(2),
            '/' | '÷' => Some(3),
            _ => None,
        };
        if op_kind.is_some() {
            i += 1;
        }

        // ── 读数字 ──
        let start = i;
        while i < chars.len() && (chars[i].is_ascii_digit() || chars[i] == '.') {
            i += 1;
        }
        if start == i {
            return None; // 运算符后缺数字
        }
        let num: f64 = chars[start..i].iter().collect::<String>().parse().ok()?;

        // ── 读 % 后缀 ──
        let is_pct = i < chars.len() && chars[i] == '%';
        if is_pct {
            i += 1;
        }

        let op = match op_kind {
            Some(0) => {
                if is_pct {
                    return None;
                }
                NumOp::Add(num)
            }
            Some(1) => {
                if is_pct {
                    return None;
                }
                NumOp::Add(-num)
            }
            Some(2) => NumOp::Mul(if is_pct { num / 100.0 } else { num }),
            Some(3) => {
                if is_pct || num == 0.0 {
                    return None; // 除 0 无效
                }
                NumOp::Div(num)
            }
            Some(_) => unreachable!(), // 运算符种类只有 0..=3
            None => {
                if first {
                    // 首 token：数字 = 赋值；带 % = 乘法因子
                    if is_pct {
                        NumOp::Mul(num / 100.0)
                    } else {
                        NumOp::Set(num)
                    }
                } else {
                    return None; // 后续 token 必须以运算符开头
                }
            }
        };
        ops.push(op);
        first = false;
    }
    Some(ops)
}

/// 数学优先级公式解析器（`=` 后部分，允许空白与 `v`）。
struct FormulaParser {
    chars: Vec<char>,
    pos: usize,
}

fn parse_formula(input: &str) -> Option<Expr> {
    let mut p = FormulaParser {
        chars: input.chars().collect(),
        pos: 0,
    };
    let expr = p.parse_expr()?;
    p.skip_ws();
    if p.pos != p.chars.len() {
        return None;
    }
    // 不含变量的公式在解析期就拒绝退化结果（如 =1/0、=sqrt(-1)）。
    if !expr.has_var() {
        expr.eval(0.0)?;
    }
    Some(expr)
}

impl FormulaParser {
    fn skip_ws(&mut self) {
        while self.chars.get(self.pos).is_some_and(|c| c.is_whitespace()) {
            self.pos += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.skip_ws();
        self.chars.get(self.pos).copied()
    }

    fn eat(&mut self, expected: char) -> bool {
        if self.peek() == Some(expected) {
            self.pos += 1;
            true
        } else {
            false
        }
    }

    fn parse_expr(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_term()?;
        loop {
            match self.peek() {
                Some('+') => {
                    self.pos += 1;
                    let rhs = self.parse_term()?;
                    lhs = Expr::Add(Box::new(lhs), Box::new(rhs));
                }
                Some('-') => {
                    self.pos += 1;
                    let rhs = self.parse_term()?;
                    lhs = Expr::Sub(Box::new(lhs), Box::new(rhs));
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_term(&mut self) -> Option<Expr> {
        let mut lhs = self.parse_unary()?;
        loop {
            match self.peek() {
                Some('*' | '×' | 'x' | 'X' | '/') => {
                    let op = self.peek()?;
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    lhs = if op == '/' {
                        Expr::Div(Box::new(lhs), Box::new(rhs))
                    } else {
                        Expr::Mul(Box::new(lhs), Box::new(rhs))
                    };
                }
                Some('÷') => {
                    self.pos += 1;
                    let rhs = self.parse_unary()?;
                    lhs = Expr::Div(Box::new(lhs), Box::new(rhs));
                }
                _ => break,
            }
        }
        Some(lhs)
    }

    fn parse_unary(&mut self) -> Option<Expr> {
        match self.peek() {
            Some('+') => {
                self.pos += 1;
                self.parse_unary()
            }
            Some('-') => {
                self.pos += 1;
                Some(Expr::Neg(Box::new(self.parse_unary()?)))
            }
            _ => self.parse_power(),
        }
    }

    fn parse_power(&mut self) -> Option<Expr> {
        let base = self.parse_postfix()?;
        if self.eat('^') {
            let exp = self.parse_unary()?;
            Some(Expr::Pow(Box::new(base), Box::new(exp)))
        } else {
            Some(base)
        }
    }

    fn parse_postfix(&mut self) -> Option<Expr> {
        let mut expr = self.parse_primary()?;
        while self.eat('%') {
            expr = Expr::Percent(Box::new(expr));
        }
        Some(expr)
    }

    fn parse_primary(&mut self) -> Option<Expr> {
        match self.peek()? {
            '(' => {
                self.pos += 1;
                let inner = self.parse_expr()?;
                if !self.eat(')') {
                    return None;
                }
                Some(inner)
            }
            '|' => {
                self.pos += 1;
                let inner = self.parse_expr()?;
                if !self.eat('|') {
                    return None;
                }
                Some(Expr::Abs(Box::new(inner)))
            }
            'v' => {
                self.pos += 1;
                Some(Expr::Var)
            }
            '√' => {
                self.pos += 1;
                let arg = self.parse_primary()?;
                Some(Expr::Sqrt(Box::new(arg)))
            }
            c if c.is_ascii_digit() || c == '.' => self.parse_number(),
            c if c.is_ascii_alphabetic() => {
                let start = self.pos;
                while self
                    .chars
                    .get(self.pos)
                    .is_some_and(|ch| ch.is_ascii_alphabetic())
                {
                    self.pos += 1;
                }
                let name: String = self.chars[start..self.pos].iter().collect();
                let lower = name.to_ascii_lowercase();
                let arg = if self.eat('(') {
                    let inner = self.parse_expr()?;
                    if !self.eat(')') {
                        return None;
                    }
                    inner
                } else {
                    self.parse_primary()?
                };
                match lower.as_str() {
                    "sqrt" => Some(Expr::Sqrt(Box::new(arg))),
                    "abs" => Some(Expr::Abs(Box::new(arg))),
                    _ => None,
                }
            }
            _ => None,
        }
    }

    fn parse_number(&mut self) -> Option<Expr> {
        let start = self.pos;
        let mut seen_digit = false;
        let mut seen_dot = false;
        while let Some(&c) = self.chars.get(self.pos) {
            if c.is_ascii_digit() {
                seen_digit = true;
            } else if c == '.' && !seen_dot {
                seen_dot = true;
            } else {
                break;
            }
            self.pos += 1;
        }
        if !seen_digit {
            return None;
        }
        let s: String = self.chars[start..self.pos].iter().collect();
        let n: f64 = s.parse().ok()?;
        n.is_finite().then_some(Expr::Num(n))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn eval(input: &str, v: f64) -> f64 {
        let ops = parse_num_expr(input).expect("应解析成功");
        apply_ops(&ops, v)
    }

    #[test]
    fn parse_assign() {
        assert_eq!(parse_num_expr("100"), Some(vec![NumOp::Set(100.0)]));
        assert_eq!(parse_num_expr("0"), Some(vec![NumOp::Set(0.0)]));
        assert_eq!(parse_num_expr("-0"), Some(vec![NumOp::Add(-0.0)])); // 减号开头是加减法
    }

    #[test]
    fn parse_add_sub() {
        assert_eq!(parse_num_expr("+2"), Some(vec![NumOp::Add(2.0)]));
        assert_eq!(parse_num_expr("-2"), Some(vec![NumOp::Add(-2.0)]));
        assert_eq!(
            parse_num_expr("+5-2"),
            Some(vec![NumOp::Add(5.0), NumOp::Add(-2.0)])
        );
    }

    #[test]
    fn parse_mul_div() {
        assert_eq!(parse_num_expr("x2"), Some(vec![NumOp::Mul(2.0)]));
        assert_eq!(parse_num_expr("*2"), Some(vec![NumOp::Mul(2.0)]));
        assert_eq!(parse_num_expr("×2"), Some(vec![NumOp::Mul(2.0)]));
        assert_eq!(parse_num_expr("/2"), Some(vec![NumOp::Div(2.0)]));
        assert_eq!(parse_num_expr("÷2"), Some(vec![NumOp::Div(2.0)]));
        assert_eq!(
            parse_num_expr("x3/7"),
            Some(vec![NumOp::Mul(3.0), NumOp::Div(7.0)])
        );
    }

    #[test]
    fn parse_percent() {
        assert_eq!(parse_num_expr("20%"), Some(vec![NumOp::Mul(0.2)]));
        assert_eq!(parse_num_expr("x.2"), Some(vec![NumOp::Mul(0.2)]));
        assert_eq!(parse_num_expr("x50%"), Some(vec![NumOp::Mul(0.5)]));
    }

    #[test]
    fn parse_assign_then_chain() {
        assert_eq!(
            parse_num_expr("3x2"),
            Some(vec![NumOp::Set(3.0), NumOp::Mul(2.0)])
        );
        assert_eq!(
            parse_num_expr("100+10"),
            Some(vec![NumOp::Set(100.0), NumOp::Add(10.0)])
        );
    }

    #[test]
    fn parse_cn_decimal_point() {
        assert_eq!(parse_num_expr("x3。5"), Some(vec![NumOp::Mul(3.5)]));
        assert_eq!(parse_num_expr("1。5"), Some(vec![NumOp::Set(1.5)]));
        assert!((eval("*1。5", 10.0) - 15.0).abs() < 1e-9);
        assert!((eval("=1。5+1", 0.0) - 2.5).abs() < 1e-9);
    }

    #[test]
    fn parse_invalid() {
        assert_eq!(parse_num_expr(""), None);
        assert_eq!(parse_num_expr("  "), None);
        assert_eq!(parse_num_expr("+"), None);
        assert_eq!(parse_num_expr("x"), None);
        assert_eq!(parse_num_expr("/0"), None);
        assert_eq!(parse_num_expr("+20%"), None);
        assert_eq!(parse_num_expr("-20%"), None);
        assert_eq!(parse_num_expr("3 2"), None);
        assert_eq!(parse_num_expr("abc"), None);
        assert_eq!(parse_num_expr("2x"), None); // 数字后缺数字
        assert_eq!(parse_num_expr("="), None);
        assert_eq!(parse_num_expr("=1/0"), None);
        assert_eq!(parse_num_expr("=sqrt(-1)"), None);
        assert_eq!(parse_num_expr("=v+"), None);
        assert_eq!(parse_num_expr("=1 2"), None);
        assert_eq!(parse_num_expr("=foo(v)"), None);
    }

    #[test]
    fn apply_chain() {
        let ops = parse_num_expr("x3/7").unwrap();
        assert!((apply_ops(&ops, 14.0) - 6.0).abs() < 1e-9);
        let ops = parse_num_expr("+2x3").unwrap();
        assert!((apply_ops(&ops, 1.0) - 9.0).abs() < 1e-9);
    }

    #[test]
    fn formula_precedence_and_assign() {
        assert!((eval("=2+3*4", 0.0) - 14.0).abs() < 1e-9);
        assert!((eval("=-2", 10.0) - -2.0).abs() < 1e-9, "=-2 是赋值 -2");
        assert!((eval("-2", 10.0) - 8.0).abs() < 1e-9, "-2 仍是相对减 2");
        assert!((eval("=2*3+4*5", 0.0) - 26.0).abs() < 1e-9);
        assert!((eval("=(2+3)*4", 0.0) - 20.0).abs() < 1e-9);
    }

    #[test]
    fn formula_operations() {
        assert!((eval("=v-2", 10.0) - 8.0).abs() < 1e-9);
        assert!((eval("=|v-64|", 30.0) - 34.0).abs() < 1e-9);
        assert!((eval("=sqrt(v)", 81.0) - 9.0).abs() < 1e-9);
        assert!((eval("=√(v)", 81.0) - 9.0).abs() < 1e-9);
        assert!((eval("=v^(1/3)", 27.0) - 3.0).abs() < 1e-6);
        assert!((eval("=v^2", 5.0) - 25.0).abs() < 1e-9);
        assert!((eval("=2^3^2", 0.0) - 512.0).abs() < 1e-9);
        assert!((eval("=150%", 0.0) - 1.5).abs() < 1e-9);
        assert!((eval("=v*150%", 10.0) - 15.0).abs() < 1e-9);
        assert!((eval("=abs(v-64)", 30.0) - 34.0).abs() < 1e-9);
        assert!((eval("= 2 + 3 * 4 ", 0.0) - 14.0).abs() < 1e-9);
    }

    #[test]
    fn invalid_runtime_keeps_original() {
        // 依赖 v 的除零/无实数结果在求值期才暴露：必须保留原值。
        let ops = parse_num_expr("=1/(v-v)").unwrap();
        assert_eq!(apply_ops(&ops, 42.0), 42.0);
        let ops = parse_num_expr("=sqrt(v)").unwrap();
        assert_eq!(apply_ops(&ops, -4.0), -4.0);
        let ops = parse_num_expr("=v^10000").unwrap();
        assert_eq!(apply_ops(&ops, 10.0), 10.0, "非有限结果保留原值");
        let ops = parse_num_expr("=v^(1/2)").unwrap();
        assert_eq!(apply_ops(&ops, -4.0), -4.0, "负数开偶次根无实数结果");
    }
}
